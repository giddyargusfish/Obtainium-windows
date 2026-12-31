//! Minimum release age is a selection preference, not installer verification.
//! Unknown publication time remains distinct from meeting the preference.
use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use std::{sync::Arc, time::SystemTime};

pub const DAY_CHOICES: &[u8] = &[0, 1, 2, 3, 5, 7, 14, 30];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinimumAge(u8);

impl MinimumAge {
    /// An explicit zero overrides the global preference; None inherits it.
    pub fn resolve(global_days: u8, app_days: Option<u8>) -> Result<Self, String> {
        if !DAY_CHOICES.contains(&global_days)
            || app_days.is_some_and(|days| !DAY_CHOICES.contains(&days))
        {
            return Err("Minimum update age must be 0, 1, 2, 3, 5, 7, 14, or 30 days.".into());
        }
        Ok(Self(app_days.unwrap_or(global_days)))
    }

    pub fn at(self, published: Option<&str>, now: SystemTime) -> AgeStatus {
        if self.0 == 0 {
            return AgeStatus::Off;
        }
        let Some(published) = published.and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        else {
            return AgeStatus::PublicationTimeUnknown;
        };
        let Some(review_after) = published.checked_add_signed(TimeDelta::days(i64::from(self.0)))
        else {
            return AgeStatus::PublicationTimeUnknown;
        };
        if DateTime::<Utc>::from(now) < review_after {
            AgeStatus::Deferred { review_after }
        } else {
            AgeStatus::MeetsMinimum
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeStatus {
    Off,
    PublicationTimeUnknown,
    MeetsMinimum,
    Deferred { review_after: DateTime<FixedOffset> },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    /// Unchecked metadata; the normal release licensing and installer checks
    /// still apply. Unknown timestamps do not grant any age assurance.
    Available {
        release: crate::Release,
        age: AgeStatus,
        age_displaced: bool,
    },
    /// No package, notes, or actionable URL may escape via a deferred result.
    Deferred {
        tag: String,
        review_after: DateTime<FixedOffset>,
    },
}

/// A fixture check is bound to the exact source, tracked state, and resolved
/// minimum. It is not transferable between apps or after settings change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    source: crate::Tracked,
    minimum: MinimumAge,
}

impl Context {
    pub fn new(source: &crate::Tracked, minimum: MinimumAge) -> Self {
        Self {
            source: source.clone(),
            minimum,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReviewOnly {
    AgeFallback,
    SkippedTag,
    TrackingOnly,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CheckState {
    Pending,
    Unavailable,
    Deferred {
        tag: String,
        review_after: DateTime<FixedOffset>,
    },
    MetadataOnly {
        tag: String,
        age: AgeStatus,
        reason: ReviewOnly,
    },
    /// This is input for the normal source checks, not a recommendation,
    /// an update notification, or permission to stage a package.
    NeedsNormalChecks {
        release: crate::Release,
        age: AgeStatus,
    },
}

#[derive(Debug)]
pub struct Request {
    ticket: Arc<()>,
    context: Context,
}

#[derive(Debug)]
pub struct Response {
    request: Request,
    state: CheckState,
    observed_at: SystemTime,
}

impl Request {
    /// The caller supplies only the metadata fetched for this exact request.
    /// Taking self turns one request into at most one result.
    pub fn decode(self, metadata: Result<&[u8], String>, now: SystemTime) -> Response {
        let app = &self.context.source;
        let state = metadata.and_then(|bytes| {
            crate::decode_github_list_with_age(
                &app.repo,
                bytes,
                &app.options,
                self.context.minimum,
                now,
            )
        });
        let state = match state {
            Ok(Selection::Deferred { tag, review_after }) => {
                CheckState::Deferred { tag, review_after }
            }
            Ok(Selection::Available {
                release,
                age,
                age_displaced,
            }) => {
                let reason = if app.track_only {
                    Some(ReviewOnly::TrackingOnly)
                } else if app.skipped_tag.as_deref() == Some(&release.tag) {
                    Some(ReviewOnly::SkippedTag)
                } else if age_displaced {
                    // A different historical tag is not evidence of an update
                    // or permission to show the older package as recommended.
                    Some(ReviewOnly::AgeFallback)
                } else {
                    None
                };
                match reason {
                    Some(reason) => CheckState::MetadataOnly {
                        tag: release.tag,
                        age,
                        reason,
                    },
                    None => CheckState::NeedsNormalChecks { release, age },
                }
            }
            Err(_) => CheckState::Unavailable,
        };
        Response {
            request: self,
            state,
            observed_at: now,
        }
    }
}

/// Session cache for an exact source slot. Beginning a check immediately
/// clears old actionable data; a stale or mismatched result cannot put it back.
#[derive(Default)]
pub struct Slot(Option<SlotEntry>);

struct SlotEntry {
    ticket: Arc<()>,
    context: Context,
    state: CheckState,
    observed_at: Option<SystemTime>,
}

impl Slot {
    pub fn begin(&mut self, context: Context) -> Request {
        let ticket = Arc::new(());
        self.0 = Some(SlotEntry {
            ticket: Arc::clone(&ticket),
            context: context.clone(),
            state: CheckState::Pending,
            observed_at: None,
        });
        Request { ticket, context }
    }

    /// Call on source removal or whenever a previously observed profile or
    /// preference changes, even if no replacement check is started.
    pub fn invalidate(&mut self) {
        self.0 = None;
    }

    pub fn finish(&mut self, response: Response) -> bool {
        let Some(entry) = self.0.as_mut() else {
            return false;
        };
        if !Arc::ptr_eq(&response.request.ticket, &entry.ticket)
            || response.request.context != entry.context
            || entry.state != CheckState::Pending
        {
            return false;
        }
        entry.state = response.state;
        entry.observed_at = Some(response.observed_at);
        true
    }

    /// Return only input for normal package checks. A clock that is earlier
    /// than the accepted observation invalidates that cache entry; clock
    /// recovery cannot restore it. A deferred entry never promotes itself.
    pub fn package_metadata_at(
        &mut self,
        current: &Context,
        now: SystemTime,
    ) -> Option<&crate::Release> {
        let entry = self.0.as_ref()?;
        if &entry.context != current {
            return None;
        }
        if now < entry.observed_at? {
            self.invalidate();
            return None;
        }
        match &self.0.as_ref()?.state {
            CheckState::NeedsNormalChecks { release, .. } => Some(release),
            _ => None,
        }
    }

    pub fn for_current(&self, current: &Context) -> Option<&CheckState> {
        self.0
            .as_ref()
            .and_then(|entry| (&entry.context == current).then_some(&entry.state))
    }
}

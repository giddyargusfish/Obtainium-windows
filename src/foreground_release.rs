//! Foreground presentation preserves hold states without exposing package
//! metadata. The injected age path stays separate from the ordinary checker.
use crate::{
    Tracked,
    age_preferences::{Preferences, Resolution, Stamp},
    release_age::{AgeStatus, ReviewOnly},
    source_policy::{AgeChecked, CheckedRelease},
};
use std::{cell::Cell, sync::Arc, time::SystemTime};

pub struct ForegroundRelease {
    state: Accepted,
}

enum Accepted {
    Ordinary {
        result: Box<CheckedRelease>,
        expired: Cell<bool>,
    },
    Age(Box<AgeResult>),
}

struct AgeResult {
    stamp: Stamp,
    outcome: AgeChecked,
}

pub enum View<'a> {
    Ready(&'a CheckedRelease, AgeStatus),
    Held {
        title: String,
        message: &'static str,
    },
}

impl ForegroundRelease {
    pub fn ordinary(result: CheckedRelease) -> Self {
        Self {
            state: Accepted::Ordinary {
                result: Box::new(result),
                expired: Cell::new(false),
            },
        }
    }

    pub fn from_age(
        app: &Tracked,
        profile: Arc<Preferences>,
        observed_at: SystemTime,
        outcome: AgeChecked,
    ) -> Result<Self, String> {
        Ok(Self {
            state: Accepted::Age(Box::new(AgeResult {
                stamp: Stamp::new(app, profile, observed_at)?,
                outcome,
            })),
        })
    }

    fn valid_ordinary(app: &Tracked, profile: Option<&Arc<Preferences>>) -> bool {
        profile.is_none_or(|prefs| matches!(prefs.resolve(app), Ok(Resolution::Off)))
    }

    fn age_valid(&self, app: &Tracked, prefs: Option<&Arc<Preferences>>, now: SystemTime) -> bool {
        match &self.state {
            Accepted::Ordinary { expired, .. } => {
                if !Self::valid_ordinary(app, prefs) {
                    expired.set(true);
                }
                !expired.get()
            }
            Accepted::Age(result) => result.stamp.current(app, prefs, now),
        }
    }

    pub fn checked(
        &self,
        app: &Tracked,
        profile: Option<&Arc<Preferences>>,
        now: SystemTime,
    ) -> Option<(&CheckedRelease, AgeStatus)> {
        if !self.age_valid(app, profile, now) {
            return None;
        }
        match &self.state {
            Accepted::Ordinary { result, .. } => Some((result, AgeStatus::Off)),
            Accepted::Age(result) if !app.options.track_tags && !app.track_only => {
                match &result.outcome {
                    AgeChecked::Checked { checked, age }
                        if checked.license.is_some()
                            && matches!(
                                (result.stamp.resolution(), age),
                                (Resolution::Off, AgeStatus::Off)
                                    | (
                                        Resolution::GitHubRelease(_),
                                        AgeStatus::MeetsMinimum | AgeStatus::PublicationTimeUnknown
                                    )
                            ) =>
                    {
                        Some((checked, *age))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn view(
        &self,
        app: &Tracked,
        profile: Option<&Arc<Preferences>>,
        now: SystemTime,
    ) -> View<'_> {
        if let Some((checked, age)) = self.checked(app, profile, now) {
            return View::Ready(checked, age);
        }
        if !self.age_valid(app, profile, now) {
            return View::Held {
                title: app.repo.key(),
                message: "This check is no longer current. Check the source again. Package actions are off.",
            };
        }
        let Accepted::Age(result) = &self.state else {
            return View::Held {
                title: app.repo.key(),
                message: "Check the source again.",
            };
        };
        let (title, message) = match &result.outcome {
            AgeChecked::Deferred { tag, review_after } => (
                format!(
                    "Waiting: {tag}   Review after {}",
                    review_after.format("%Y-%m-%d %H:%M %:z")
                ),
                "This release has not reached the minimum age. Check again after the time shown.",
            ),
            AgeChecked::MetadataOnly { tag, reason } => (
                format!("Metadata only: {tag}"),
                match reason {
                    ReviewOnly::AgeFallback => {
                        "The age preference held the ordinary release. This historical alternative is not an update suggestion."
                    }
                    ReviewOnly::SkippedTag => {
                        "You skipped this release. Package actions are off for this age result."
                    }
                    ReviewOnly::TrackingOnly => "Track only: package actions are off.",
                },
            ),
            AgeChecked::LicenseUnverified { tag, .. } => (
                format!("Metadata only: {tag}"),
                "License evidence was not verified at this release tag. Package actions are off.",
            ),
            AgeChecked::AgeUnsupported => (
                app.repo.key(),
                "This source does not yet support the configured minimum age. Package actions are off.",
            ),
            _ => (
                app.repo.key(),
                "No current release evidence. Package actions are off.",
            ),
        };
        View::Held { title, message }
    }
}

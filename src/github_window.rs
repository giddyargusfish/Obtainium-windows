//! Offline provider-wide admission policy. The eventual worker must keep one
//! Window and one clock origin for all GitHub metadata reads sharing its quota;
//! production paths do not use this seam.
pub mod durable;
use crate::{
    Forge, Tracked,
    age_preferences::{Preferences, Resolution},
    github_metadata::{
        CheckFailure, Failure, Request, Response, Wait, check_with_input, reported_wait,
    },
    periodic::runner::Probe,
    release_age::AgeStatus,
    source_policy::AgeChecked,
};
use std::{
    io::Read,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub unix_seconds: u64,
    /// A single live monotonic origin for every batch using this window.
    pub elapsed: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Cooldown { remaining: u64 },
    NeedsReview,
    ClockChanged,
    AuthorityChanged,
    Unsupported,
    StorageUnverified,
}

#[derive(Debug, Clone, Copy)]
enum Limit {
    Until(Clock),
    NeedsReview,
}

#[derive(Debug, Default)]
pub struct Window {
    last: Option<Clock>,
    limit: Option<Limit>,
    clock_changed: bool,
    storage: Option<durable::Storage>,
}

impl Window {
    pub fn begin_batch(&mut self) -> Batch<'_> {
        Batch {
            window: self,
            stopped: None,
        }
    }

    fn observe(&mut self, at: Clock) -> Result<(), Hold> {
        if self.clock_changed
            || self.last.is_some_and(|prev| {
                at.unix_seconds < prev.unix_seconds || at.elapsed < prev.elapsed
            })
            || UNIX_EPOCH
                .checked_add(Duration::from_secs(at.unix_seconds))
                .is_none()
        {
            self.clock_changed = true;
            return Err(Hold::ClockChanged);
        }
        self.last = Some(at);
        Ok(())
    }

    fn ready(&mut self, at: Clock) -> Result<(), Hold> {
        self.observe(at)?;
        match self.limit {
            Some(Limit::NeedsReview) => Err(Hold::NeedsReview),
            Some(Limit::Until(due)) => {
                let wall = due.unix_seconds.saturating_sub(at.unix_seconds);
                let elapsed = due.elapsed.saturating_sub(at.elapsed);
                let remaining = wall.max(
                    elapsed
                        .as_secs()
                        .saturating_add(u64::from(elapsed.subsec_nanos() != 0)),
                );
                if remaining > 0 {
                    Err(Hold::Cooldown { remaining })
                } else {
                    self.limit = None;
                    Ok(())
                }
            }
            None => Ok(()),
        }
    }

    fn record_wait(&mut self, at: Clock, wait: Wait) -> Hold {
        let limit = match wait {
            Wait::AtLeast(seconds) => {
                let seconds = seconds.max(1);
                at.unix_seconds
                    .checked_add(seconds)
                    .zip(at.elapsed.checked_add(Duration::from_secs(seconds)))
                    .and_then(|(unix_seconds, elapsed)| {
                        UNIX_EPOCH.checked_add(Duration::from_secs(unix_seconds))?;
                        Some(Limit::Until(Clock {
                            unix_seconds,
                            elapsed,
                        }))
                    })
                    .unwrap_or(Limit::NeedsReview)
            }
            Wait::ManualReview => Limit::NeedsReview,
        };
        self.limit = Some(limit);
        match limit {
            Limit::NeedsReview => Hold::NeedsReview,
            Limit::Until(due) => Hold::Cooldown {
                remaining: due.unix_seconds - at.unix_seconds,
            },
        }
    }
}

/// Reload current local authority and the exact tracked row at each sample.
/// Disabled consent, source removal/exclusion, or replacing the policy Arc
/// stops this whole batch, including retries after the last network result.
pub struct Authority {
    pub clock: Clock,
    pub allows_metadata: bool,
    pub tracked: Option<Tracked>,
    pub policy: Option<Arc<Preferences>>,
}

pub struct Batch<'a> {
    window: &'a mut Window,
    stopped: Option<Hold>,
}

#[derive(Debug)]
pub enum CheckError {
    Held(Hold),
    Check(CheckFailure),
}

impl Batch<'_> {
    fn revalidate(
        &mut self,
        app: &Tracked,
        policy: &Arc<Preferences>,
        state: &Authority,
        background: bool,
    ) -> Result<(), Hold> {
        let clock = self.window.observe(state.clock);
        let result = clock.and_then(|()| {
            if !state.allows_metadata
                || (background && app.exclude_from_background)
                || state.tracked.as_ref() != Some(app)
                || !state
                    .policy
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, policy))
            {
                Err(Hold::AuthorityChanged)
            } else {
                Ok(())
            }
        });
        if let Err(why) = result {
            self.stopped = Some(why);
        }
        result
    }

    /// Runs one source in the offline/injected batch. A quota stop latches
    /// even when it arrived on a successful last response. No earlier result
    /// can confer authority on later requests or a substituted exact source.
    pub fn check<R: Read>(
        &mut self,
        app: &Tracked,
        policy: &Arc<Preferences>,
        authority: impl FnMut(&Tracked) -> Authority,
        send: impl FnMut(&Request) -> Result<Response<R>, Failure>,
    ) -> Result<AgeChecked, CheckError> {
        self.check_bound(app, policy, true, authority, send)
    }

    /// Same request and journal authority, but a foreground request is not
    /// governed by the source's background-only exclusion setting.
    pub fn check_foreground<R: Read>(
        &mut self,
        app: &Tracked,
        policy: &Arc<Preferences>,
        authority: impl FnMut(&Tracked) -> Authority,
        send: impl FnMut(&Request) -> Result<Response<R>, Failure>,
    ) -> Result<AgeChecked, CheckError> {
        self.check_bound(app, policy, false, authority, send)
    }

    fn check_bound<R: Read>(
        &mut self,
        app: &Tracked,
        policy: &Arc<Preferences>,
        background: bool,
        mut authority: impl FnMut(&Tracked) -> Authority,
        mut send: impl FnMut(&Request) -> Result<Response<R>, Failure>,
    ) -> Result<AgeChecked, CheckError> {
        if let Some(why) = self.stopped {
            return Err(CheckError::Held(why));
        }
        if app.repo.forge() != Forge::GitHub
            || app.options.track_tags
            || matches!(policy.resolve(app), Ok(Resolution::Unsupported(_)) | Err(_))
        {
            return Err(CheckError::Held(Hold::Unsupported));
        }
        let first = authority(app);
        self.revalidate(app, policy, &first, background)
            .map_err(CheckError::Held)?;
        if let Err(why) = self.window.ready(first.clock) {
            self.stopped = Some(why);
            return Err(CheckError::Held(why));
        }
        let now = UNIX_EPOCH
            .checked_add(Duration::from_secs(first.clock.unix_seconds))
            .ok_or(CheckError::Held(Hold::ClockChanged))?;
        let mut invalid = None;
        let result = check_with_input(app, policy, now, |request| {
            let mut before = authority(app);
            if let Err(why) = self.revalidate(app, policy, &before, background) {
                invalid = Some(why);
                return Err(Failure::CheckHeld);
            }
            if let Some(storage) = self.window.storage.as_mut() {
                if storage.arm(before.clock).is_err() {
                    self.stopped = Some(Hold::StorageUnverified);
                    invalid = self.stopped;
                    return Err(Failure::CheckHeld);
                }
                // The first durable write can take time. Check again before
                // sending, not only before writing the in-flight marker.
                before = authority(app);
                if let Err(why) = self.revalidate(app, policy, &before, background) {
                    invalid = Some(why);
                    return Err(Failure::CheckHeld);
                }
            }
            let sent = send(request);
            let after = authority(app);
            let current = self.revalidate(app, policy, &after, background);
            if let Ok(response) = &sent {
                // Anchor the wait at response observation, not request start.
                // Compute absolute reset delay from the earlier request
                // sample so in-flight time cannot shorten the wait.
                if let Some(wait) = reported_wait(
                    response.status,
                    &response.headers,
                    Some(before.clock.unix_seconds),
                ) {
                    let why = self.window.record_wait(after.clock, wait);
                    self.stopped = Some(why);
                }
            } else if let Err(Failure::RateLimited(wait)) = &sent {
                self.stopped = Some(self.window.record_wait(after.clock, wait.clone()));
            }
            if let Err(why) = current {
                invalid = Some(why);
                return Err(Failure::CheckHeld);
            }
            sent
        });
        if let Some(why) = invalid {
            return Err(CheckError::Held(why));
        }
        self.revalidate(app, policy, &authority(app), background)
            .map_err(CheckError::Held)?;
        match result {
            Err(CheckFailure::Transport(Failure::RateLimited(_))) => {
                Err(CheckError::Held(self.stopped.unwrap_or(Hold::NeedsReview)))
            }
            _ => result.map_err(CheckError::Check),
        }
    }
}

/// Prospective journal worker adapter. A held source does not advance its
/// cursor. A quota hold is not an OS schedule or automatic retry permission.
/// Other gates still apply; the optional journal can retain a hold locally.
pub fn periodic_probe(result: Result<AgeChecked, CheckError>) -> Probe {
    match result {
        Ok(AgeChecked::Checked {
            checked,
            age: AgeStatus::MeetsMinimum | AgeStatus::Off,
        }) if checked.license.is_some() => Probe::Tag(checked.tag.clone()),
        Err(CheckError::Held(Hold::Cooldown { remaining })) => Probe::Temporary {
            retry_after_seconds: Some(remaining),
        },
        Err(CheckError::Held(Hold::Unsupported)) => {
            Probe::SourceError("This GitHub metadata path cannot check tag-only sources.".into())
        }
        Err(CheckError::Held(_)) => Probe::Temporary {
            retry_after_seconds: None,
        },
        _ => Probe::SourceError("No verified changed-tag evidence from this GitHub check.".into()),
    }
}

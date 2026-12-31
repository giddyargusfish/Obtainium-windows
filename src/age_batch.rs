//! Offline adapters for age-aware check reports and prospective periodic
//! alerts. No saved report is accepted as proof of an age-aware check.
use crate::{
    Tracked,
    age_preferences::{Preferences, Resolution, Stamp},
    background::{self, Snapshot, Summary},
    forges::valid_tag,
    periodic::{self, AlertGroup, Receipts, runner::Probe},
    release_age::{AgeStatus, ReviewOnly},
    source_policy::{AgeChecked, GitHubMetadata, github_checked_with_input},
};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Unsupported,
    TooYoung,
    Historical,
    Skipped,
    TrackingOnly,
    UnverifiedLicense,
    UnknownPublication,
    Unavailable,
}

impl Hold {
    fn detail(self) -> &'static str {
        match self {
            Self::Unsupported => "This source cannot apply its configured minimum age.",
            Self::TooYoung => {
                "The release has not reached its minimum age. A new check is required."
            }
            Self::Historical => {
                "Only a historical alternative is available. It is not an update suggestion."
            }
            Self::Skipped => "The selected release is skipped.",
            Self::TrackingOnly => "Track-only age metadata is not an update suggestion.",
            Self::UnverifiedLicense => "The exact release license could not be verified.",
            Self::UnknownPublication => {
                "Publication time is unknown. The minimum age was not verified."
            }
            Self::Unavailable => "No current release evidence for the configured minimum age.",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    stamp: Stamp,
    hold: Option<Hold>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Batch {
    snapshot: Snapshot,
    entries: HashMap<String, Entry>,
    alert_policy: Cell<Option<periodic::Preferences>>,
}

pub(crate) struct Collector {
    policy: Arc<Preferences>,
    entries: HashMap<String, Entry>,
}

impl Collector {
    pub(crate) fn new(policy: Arc<Preferences>) -> Self {
        Self {
            policy,
            entries: HashMap::new(),
        }
    }

    pub(crate) fn probe(
        &mut self,
        app: &Tracked,
        at: u64,
        ordinary: impl FnOnce(&Tracked) -> Probe,
        mut github: impl FnMut(GitHubMetadata) -> Result<Vec<u8>, String>,
    ) -> Probe {
        let Some(now) = UNIX_EPOCH.checked_add(Duration::from_secs(at)) else {
            return Probe::SourceError(Hold::Unavailable.detail().into());
        };
        let Ok(stamp) = Stamp::new(app, Arc::clone(&self.policy), now) else {
            return Probe::SourceError(Hold::Unavailable.detail().into());
        };
        let (probe, hold) = match stamp.resolution() {
            Resolution::Off => (ordinary(app), None),
            Resolution::Unsupported(_) => held(Hold::Unsupported),
            Resolution::GitHubRelease(_) => {
                match github_checked_with_input(app, &self.policy, now, &mut github) {
                    Ok(AgeChecked::Checked {
                        checked,
                        age: AgeStatus::MeetsMinimum,
                    }) if checked.license.is_some() && valid_tag(&checked.tag) => {
                        (Probe::Tag(checked.tag.clone()), None)
                    }
                    Ok(AgeChecked::Checked {
                        age: AgeStatus::PublicationTimeUnknown,
                        ..
                    }) => held(Hold::UnknownPublication),
                    Ok(AgeChecked::Deferred { .. }) => held(Hold::TooYoung),
                    Ok(AgeChecked::MetadataOnly { reason, .. }) => held(match reason {
                        ReviewOnly::AgeFallback => Hold::Historical,
                        ReviewOnly::SkippedTag => Hold::Skipped,
                        ReviewOnly::TrackingOnly => Hold::TrackingOnly,
                    }),
                    Ok(AgeChecked::LicenseUnverified { .. }) => held(Hold::UnverifiedLicense),
                    _ => held(Hold::Unavailable),
                }
            }
        };
        self.entries.insert(app.repo.key(), Entry { stamp, hold });
        probe
    }

    pub(crate) fn finish(
        self,
        snapshot: Snapshot,
        alert_policy: Option<periodic::Preferences>,
    ) -> Batch {
        Batch {
            snapshot,
            entries: self.entries,
            alert_policy: Cell::new(alert_policy),
        }
    }
}

fn held(hold: Hold) -> (Probe, Option<Hold>) {
    (Probe::SourceError(hold.detail().into()), Some(hold))
}

/// Fixture seam for an explicitly requested check. It does not create or
/// overwrite background.json. All metadata input is injected by the caller.
pub fn manual_with_input(
    rows: &[Tracked],
    policy: Arc<Preferences>,
    at: u64,
    continue_checking: impl FnMut() -> bool,
    mut ordinary: impl FnMut(&Tracked) -> Result<String, String>,
    mut github: impl FnMut(&Tracked, GitHubMetadata) -> Result<Vec<u8>, String>,
) -> Batch {
    let mut collector = Collector::new(policy);
    let mut snapshot = background::scan_until(
        rows,
        |app| match collector.probe(
            app,
            at,
            |app| ordinary(app).map_or_else(Probe::SourceError, Probe::Tag),
            |request| github(app, request),
        ) {
            Probe::Tag(tag) => Ok(tag),
            Probe::SourceError(error) => Err(error),
            Probe::Temporary { .. } => Err("A new check is required.".into()),
        },
        continue_checking,
    );
    snapshot.checked_at = at;
    collector.finish(snapshot, None)
}

#[derive(Debug, PartialEq, Eq)]
pub struct BatchSummary {
    pub checks: Summary,
    pub held: usize,
}

impl Batch {
    // These views take the entire current tracked list, including excluded
    // rows, so removal and exclusion are both observed invalidations.
    fn projection(
        &self,
        rows: &[Tracked],
        policy: Option<&Arc<Preferences>>,
        now: u64,
    ) -> (Snapshot, usize) {
        let mut projection = self.snapshot.clone();
        let time = UNIX_EPOCH.checked_add(Duration::from_secs(now));
        let mut active = HashMap::new();
        let mut keys = HashSet::new();
        if now < self.snapshot.checked_at
            || time.is_none()
            || !rows
                .iter()
                .all(|row| active.insert(row.repo.key(), row).is_none())
            || !projection.results.iter().all(|r| keys.insert(r.repo.key()))
        {
            for entry in self.entries.values() {
                entry.stamp.expire();
            }
            let omitted = projection.results.len();
            projection.results.clear();
            return (projection, omitted);
        }
        projection.results.retain(|r| {
            let key = r.repo.key();
            let Some(entry) = self.entries.get(&key) else {
                return false;
            };
            let Some(app) = active.get(&key) else {
                entry.stamp.expire();
                return false;
            };
            time.is_some_and(|now| entry.stamp.current(app, policy, now))
        });
        let omitted = self.snapshot.results.len() - projection.results.len();
        (projection, omitted)
    }

    fn separate_holds(&self, snapshot: &mut Snapshot) -> Vec<(String, Hold)> {
        let mut holds = Vec::new();
        snapshot.results.retain(|r| {
            let key = r.repo.key();
            if let Some(hold) = self.entries.get(&key).and_then(|entry| entry.hold) {
                holds.push((key, hold));
                false
            } else {
                true
            }
        });
        holds
    }

    pub fn summary(
        &self,
        rows: &[Tracked],
        policy: Option<&Arc<Preferences>>,
        now: u64,
    ) -> BatchSummary {
        let (mut snapshot, omitted) = self.projection(rows, policy, now);
        let held = self.separate_holds(&mut snapshot).len();
        let mut checks = background::summary(&snapshot, rows);
        checks.obsolete += omitted;
        BatchSummary { checks, held }
    }

    pub fn report(&self, rows: &[Tracked], policy: Option<&Arc<Preferences>>, now: u64) -> String {
        let (mut snapshot, omitted) = self.projection(rows, policy, now);
        let holds = self.separate_holds(&mut snapshot);
        let mut report = background::report(&snapshot, rows, now).replacen(
            "Last saved check",
            "Session check",
            1,
        );
        if !holds.is_empty() {
            report.push_str(&format!("\nHeld by release-age policy: {}\n", holds.len()));
            for (key, hold) in holds {
                report.push_str(&format!("\n{key}\nHeld: {}\n", hold.detail()));
            }
        }
        if omitted != 0 {
            report.push_str(&format!("\n{omitted} result(s) held because the policy, source, or check time is no longer current. Check again.\n"));
        }
        report
    }

    pub fn hold_for(
        &self,
        app: &Tracked,
        policy: Option<&Arc<Preferences>>,
        now: u64,
    ) -> Option<Hold> {
        // Confirm only this exact row separately; do not project a partial list
        // and thereby expire the unrelated entries in the same batch.
        let entry = self.entries.get(&app.repo.key())?;
        let time = UNIX_EPOCH.checked_add(Duration::from_secs(now));
        if now < self.snapshot.checked_at || time.is_none() {
            entry.stamp.expire();
            return None;
        }
        entry
            .stamp
            .current(app, policy, time?)
            .then_some(entry.hold)
            .flatten()
    }

    pub fn alerts(
        &self,
        prefs: periodic::Preferences,
        rows: &[Tracked],
        policy: Option<&Arc<Preferences>>,
        now: u64,
        receipts: &Receipts,
    ) -> Vec<AlertGroup> {
        if self.alert_policy.get() != Some(prefs) {
            self.alert_policy.set(None);
            return Vec::new();
        }
        let (snapshot, _) = self.projection(rows, policy, now);
        periodic::alerts(prefs, &snapshot, now, rows, receipts)
    }
}

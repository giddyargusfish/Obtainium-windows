//! Offline policy for a prospective periodic metadata worker. No OS hooks,
//! network requests, package actions, or notifications here.
use crate::{Tracked, background::Snapshot, release_options::ReleaseOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub mod guards;
pub mod journal;
pub mod runner;
pub mod task;
pub mod worker;

const MIN_INTERVAL: u64 = 15 * 60;
const MAX_BATCH: usize = crate::background::MAX_APPS;
const MAX_ALERT_AGE: u64 = 15 * 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    /// None means that periodic checking is not authorized.
    pub interval_minutes: Option<u32>,
    pub unmetered_only: bool,
    pub plugged_in_only: bool,
    pub notify: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    OfflineOrUnknown,
    MeteredOrUnknownCost,
    Unmetered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conditions {
    pub network: Network,
    pub plugged_in: Option<bool>,
    pub check_in_progress: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Disabled,
    InvalidCadence,
    Busy,
    NotDueUntil(u64),
    ClockChanged,
    InterruptedBatch,
    Offline,
    NeedUnmetered,
    NeedPower,
    Run,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchOutcome {
    Complete,
    MoreRows,
    TemporarilyFailed {
        consecutive: u8,
        retry_after_seconds: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastBatch {
    pub finished_at: u64,
    pub outcome: BatchOutcome,
}

pub fn decide(
    prefs: Preferences,
    conditions: Conditions,
    now: u64,
    last: Option<LastBatch>,
) -> Decision {
    let Some(minutes) = prefs.interval_minutes else {
        return Decision::Disabled;
    };
    let interval = u64::from(minutes) * 60;
    if interval < MIN_INTERVAL {
        return Decision::InvalidCadence;
    }
    if conditions.check_in_progress {
        return Decision::Busy;
    }
    if let Some(last) = last {
        if last.finished_at > now {
            return Decision::ClockChanged;
        }
        let delay = match last.outcome {
            BatchOutcome::Complete => interval,
            BatchOutcome::MoreRows => MIN_INTERVAL,
            BatchOutcome::TemporarilyFailed {
                consecutive,
                retry_after_seconds,
            } => {
                let backoff = MIN_INTERVAL << consecutive.saturating_sub(1).min(4);
                interval.min(backoff).max(retry_after_seconds.unwrap_or(0))
            }
        };
        let due = last.finished_at.saturating_add(delay);
        if now < due {
            return Decision::NotDueUntil(due);
        }
    }
    if conditions.network == Network::OfflineOrUnknown {
        return Decision::Offline;
    }
    if prefs.unmetered_only && conditions.network != Network::Unmetered {
        return Decision::NeedUnmetered;
    }
    if prefs.plugged_in_only && conditions.plugged_in != Some(true) {
        return Decision::NeedPower;
    }
    Decision::Run
}

#[derive(Debug)]
pub struct Batch<'a> {
    pub sources: Vec<&'a Tracked>,
    pub remaining_after_batch: usize,
}

/// Advance `after` only to the last source actually tried. An exclusive key
/// boundary handles removal of the previous cursor and reorders. Reset the
/// cursor when the sweep is complete; don't recheck its head during the tail.
pub fn rotation<'a>(rows: &'a [Tracked], after: Option<&str>) -> Batch<'a> {
    let eligible: BTreeMap<_, _> = rows
        .iter()
        .filter(|row| !row.exclude_from_background)
        .map(|row| (row.repo.key(), row))
        .collect();
    let start = eligible
        .keys()
        .take_while(|key| after.is_some_and(|a| key.as_str() <= a))
        .count();
    Batch {
        sources: eligible
            .values()
            .skip(start)
            .take(MAX_BATCH)
            .copied()
            .collect(),
        remaining_after_batch: (eligible.len() - start).saturating_sub(MAX_BATCH),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AlertKey {
    tag: String,
    baseline: String,
    options: ReleaseOptions,
    track_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Receipts(HashMap<String, AlertKey>);

#[derive(Debug, PartialEq, Eq)]
pub struct AlertGroup {
    pub track_only: bool,
    alerts: Vec<(String, AlertKey)>,
}

impl AlertGroup {
    pub fn count(&self) -> usize {
        self.alerts.len()
    }

    /// Re-check consent and the current tracked list before delivery. The OS
    /// payload should contain only the count/group and open app review. Apply
    /// this receipt only after the OS reports that it accepted that group.
    pub fn acknowledge(self, receipts: &mut Receipts) {
        receipts.0.extend(self.alerts);
    }
}

impl Receipts {
    pub fn prune(&mut self, rows: &[Tracked]) {
        let active: HashMap<_, _> = rows.iter().map(|row| (row.repo.key(), row)).collect();
        self.0.retain(|key, receipt| {
            active.get(key).is_some_and(|row| {
                !row.exclude_from_background
                    && row.recorded_tag.as_deref() == Some(&receipt.baseline)
                    && row.options == receipt.options
                    && row.track_only == receipt.track_only
            })
        });
    }
}

/// A caller supplies a completed automatic batch from this worker, not a
/// pre-existing or manually generated report. No names are required in an OS
/// notification. A tag change suggests review only, not a verified upgrade.
pub fn alerts(
    prefs: Preferences,
    snapshot: &Snapshot,
    now: u64,
    rows: &[Tracked],
    receipts: &Receipts,
) -> Vec<AlertGroup> {
    if snapshot.results.len() > MAX_BATCH
        || !prefs.notify
        || prefs
            .interval_minutes
            .is_none_or(|minutes| u64::from(minutes) * 60 < MIN_INTERVAL)
        || !now
            .checked_sub(snapshot.checked_at)
            .is_some_and(|age| age <= MAX_ALERT_AGE)
    {
        return Vec::new();
    }
    let active: HashMap<_, _> = rows.iter().map(|row| (row.repo.key(), row)).collect();
    let mut unique = HashMap::new();
    for check in &snapshot.results {
        if unique.insert(check.repo.key(), check).is_some() {
            return Vec::new();
        }
    }
    let mut groups: [Vec<_>; 2] = Default::default();
    for (source, check) in unique {
        let Some(row) = active.get(&source) else {
            continue;
        };
        let (Some(tag), Some(baseline)) = (&check.tag, &row.recorded_tag) else {
            continue;
        };
        if row.exclude_from_background
            || check.error.is_some()
            || check.release_options.as_ref() != Some(&row.options)
            || tag == baseline
            || !crate::forges::valid_tag(tag)
            || !crate::forges::valid_tag(baseline)
            || row.skipped_tag.as_ref() == Some(tag)
        {
            continue;
        }
        let alert = AlertKey {
            tag: tag.clone(),
            baseline: baseline.clone(),
            options: row.options.clone(),
            track_only: row.track_only,
        };
        if receipts.0.get(&source) != Some(&alert) {
            groups[usize::from(row.track_only)].push((source, alert));
        }
    }
    groups
        .into_iter()
        .enumerate()
        .filter_map(|(index, mut alerts)| {
            alerts.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            (!alerts.is_empty()).then_some(AlertGroup {
                track_only: index != 0,
                alerts,
            })
        })
        .collect()
}

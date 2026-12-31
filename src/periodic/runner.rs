//! Automatic batch control flow, exercised with injected fixtures only. No
//! production entry point, network adapter, notifications, or registration.
use super::{BatchOutcome, Conditions, Decision, Preferences, decide, journal::Journal, rotation};
use crate::{
    Repo, Tracked,
    age_batch::{Batch, Collector},
    age_preferences::Preferences as AgePreferences,
    background::{BUDGET, Snapshot, checked_record},
    source_policy::GitHubMetadata,
};
use std::{collections::HashSet, path::Path, sync::Arc, time::Duration};

/// The eventual caller must sample latest consent and local OS conditions,
/// independent of the journal. `monotonic` is relative to a single origin.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub prefs: Preferences,
    pub conditions: Conditions,
    pub unix_seconds: u64,
    pub monotonic: Duration,
}

#[derive(Debug)]
pub enum Probe {
    Tag(String),
    /// Definitive result for this batch (e.g. project no longer exists).
    SourceError(String),
    /// Typed, trusted classification from a future adapter, never inferred
    /// by scanning an error body or status description. Retry this source.
    Temporary {
        retry_after_seconds: Option<u64>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Blocked(Decision),
    NoEligibleRows,
    Finished {
        outcome: BatchOutcome,
        snapshot: Snapshot,
    },
}

/// Caller must hold the same single-writer session lock as manual checks,
/// reload the exact local app list before calling, and recheck source-level
/// authority in the injected probe if the list can change during the batch.
/// Each probe must be bounded and metadata-only. `context` is checked again
/// before every probe, including the first after the durable start write.
/// A returned snapshot is in memory only; do not treat it as a new manual
/// report or auto-send a notification. A failed finish is not a new snapshot.
pub fn run(
    root: &Path,
    rows: &[Tracked],
    context: impl FnMut() -> Context,
    mut probe: impl FnMut(&Tracked) -> Probe,
) -> Result<Status, String> {
    run_bound(root, rows, context, |app, _at| probe(app)).map(|(status, _)| status)
}

#[derive(Debug, PartialEq, Eq)]
pub enum AgeStatus {
    Blocked(Decision),
    NoEligibleRows,
    Finished { outcome: BatchOutcome, batch: Batch },
}

/// Offline age-aware collector. It projects only the current in-memory batch
/// after successful journal finish; it does not deliver any alert.
pub fn run_with_age_input(
    root: &Path,
    rows: &[Tracked],
    age: Arc<AgePreferences>,
    context: impl FnMut() -> Context,
    mut ordinary: impl FnMut(&Tracked) -> Probe,
    mut github: impl FnMut(&Tracked, GitHubMetadata) -> Result<Vec<u8>, String>,
) -> Result<AgeStatus, String> {
    let mut collector = Collector::new(age);
    let (result, alertable) = run_bound(root, rows, context, |app, at| {
        collector.probe(app, at, &mut ordinary, |request| github(app, request))
    })?;
    Ok(match result {
        Status::Blocked(reason) => AgeStatus::Blocked(reason),
        Status::NoEligibleRows => AgeStatus::NoEligibleRows,
        Status::Finished { outcome, snapshot } => AgeStatus::Finished {
            outcome,
            batch: collector.finish(snapshot, alertable),
        },
    })
}

fn run_bound(
    root: &Path,
    rows: &[Tracked],
    mut context: impl FnMut() -> Context,
    mut probe: impl FnMut(&Tracked, u64) -> Probe,
) -> Result<(Status, Option<Preferences>), String> {
    let first = context();
    let guard = decide(first.prefs, first.conditions, first.unix_seconds, None);
    if guard != Decision::Run {
        return Ok((Status::Blocked(guard), None));
    }
    let mut journal = Journal::read(root)?.unwrap_or_default();
    let due = journal.plan(first.prefs, first.conditions, first.unix_seconds);
    if due != Decision::Run {
        return Ok((Status::Blocked(due), None));
    }
    let mut keys = HashSet::new();
    if !rows.iter().all(|row| {
        let key = row.repo.key();
        Repo::parse(&key).ok().as_ref() == Some(&row.repo)
            && row.options.validate().is_ok()
            && keys.insert(key)
    }) {
        return Err("Automatic check list contains invalid or duplicate sources.".into());
    }
    let batch = rotation(rows, journal.after());
    if batch.sources.is_empty() && journal.after().is_none() {
        return Ok((Status::NoEligibleRows, None));
    }
    if let Err(decision) = journal.begin(first.prefs, first.conditions, first.unix_seconds) {
        return Ok((Status::Blocked(decision), None));
    }
    journal.write(root)?;
    let available = batch.sources.len();
    let mut completed = 0;
    let mut results = Vec::with_capacity(available);
    let mut cursor = None;
    let mut retry = None;
    let mut last_sample = first;
    let mut guard_changed = false;
    for app in batch.sources {
        let next = context();
        if next.unix_seconds < last_sample.unix_seconds || next.monotonic < last_sample.monotonic {
            return Err("Automatic check timing changed. Its progress remains interrupted.".into());
        }
        last_sample = next;
        if next.prefs != first.prefs
            || decide(next.prefs, next.conditions, next.unix_seconds, None) != Decision::Run
        {
            guard_changed = true;
            break;
        }
        if next.monotonic.saturating_sub(first.monotonic) >= BUDGET {
            break;
        }
        let response = match probe(app, next.unix_seconds) {
            Probe::Tag(tag) => Ok(tag),
            Probe::SourceError(message) => Err(message),
            Probe::Temporary {
                retry_after_seconds,
            } => {
                retry = Some(retry_after_seconds);
                results.push(checked_record(
                    app,
                    Err("The automatic check was deferred and will retry this source.".into()),
                ));
                break;
            }
        };
        results.push(checked_record(app, response));
        completed += 1;
        cursor = Some(&app.repo);
    }
    let outcome = if let Some(retry_after_seconds) = retry {
        BatchOutcome::TemporarilyFailed {
            consecutive: journal.next_failure_count(),
            retry_after_seconds,
        }
    } else if completed < available || batch.remaining_after_batch != 0 {
        if cursor.is_some() {
            BatchOutcome::MoreRows
        } else {
            // The start was persisted, but a guard or budget changed before
            // the first probe. Keep the previous cursor and wait to retry.
            BatchOutcome::TemporarilyFailed {
                consecutive: journal.next_failure_count(),
                retry_after_seconds: None,
            }
        }
    } else {
        BatchOutcome::Complete
    };
    let finished = context();
    if finished.unix_seconds < last_sample.unix_seconds
        || finished.monotonic < last_sample.monotonic
    {
        return Err("Automatic check timing changed. Its progress remains interrupted.".into());
    }
    journal.finish(finished.unix_seconds, outcome, cursor)?;
    journal.write(root)?;
    let alertable = !guard_changed
        && first.prefs.notify
        && finished.prefs == first.prefs
        && decide(
            finished.prefs,
            finished.conditions,
            finished.unix_seconds,
            None,
        ) == Decision::Run;
    Ok((
        Status::Finished {
            outcome,
            snapshot: Snapshot {
                checked_at: finished.unix_seconds,
                omitted_for_limit: batch.remaining_after_batch,
                omitted_for_time: available.saturating_sub(results.len()),
                results,
            },
        },
        alertable.then_some(first.prefs),
    ))
}

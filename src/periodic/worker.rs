//! The scheduled check: saved consent, then the journal and guards around one
//! bounded metadata batch. The caller must hold the shared check lock and
//! supplies the Windows readings and the publisher probe. Nothing here
//! registers a task, notifies, downloads or opens anything.
//!
//! GitHub release sources go through the shared cooldown window, so a rate
//! limit pauses the batch and is remembered across runs. `probe` reports the
//! limits of tag-only GitHub sources and other publishers; those waits are kept
//! only in the schedule's progress file.
//!
//! No screen writes the consent file yet, so on an ordinary install a scheduled
//! check is off.
use super::{
    Conditions, Decision, Preferences, decide,
    runner::{Context, Probe, Status, run},
};
use crate::{
    Forge, Tracked, age_preferences,
    github_metadata::{Failure, Request, Response},
    github_window::{Authority, Clock, durable::DurableWindow, periodic_probe},
    load,
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, fs::File, io::Read, path::Path, sync::Arc, time::Duration};

const CONSENT: &str = "periodic-preferences.json";
/// Kept apart from the manual report. Nothing reads it back yet.
pub const RESULT: &str = "scheduled-check.json";
const SCHEMA: u8 = 1;
const MAX_BYTES: u64 = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    schema: u8,
    interval_minutes: Option<u32>,
    unmetered_only: bool,
    plugged_in_only: bool,
    notify: bool,
}

/// A missing file means off. One that cannot be understood is an error.
pub fn read_consent(root: &Path) -> Result<Preferences, String> {
    let file = match File::open(root.join(CONSENT)) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(err) => return Err(format!("Could not open the background settings: {err}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Could not read the background settings: {err}"))?;
    let disk: Disk = serde_json::from_slice(&bytes)
        .ok()
        .filter(|disk: &Disk| bytes.len() as u64 <= MAX_BYTES && disk.schema == SCHEMA)
        .ok_or("The background settings are not recognized.")?;
    Ok(Preferences {
        interval_minutes: disk.interval_minutes,
        unmetered_only: disk.unmetered_only,
        plugged_in_only: disk.plugged_in_only,
        notify: disk.notify,
    })
}

pub fn write_consent(root: &Path, preferences: Preferences) -> Result<(), String> {
    let data = serde_json::to_vec(&Disk {
        schema: SCHEMA,
        interval_minutes: preferences.interval_minutes,
        unmetered_only: preferences.unmetered_only,
        plugged_in_only: preferences.plugged_in_only,
        notify: preferences.notify,
    })
    .map_err(|err| format!("Could not encode the background settings: {err}"))?;
    crate::replace_config(&root.join(CONSENT), &data)
        .map_err(|err| format!("Could not save the background settings: {err}"))
}

/// What Windows reports now, with a clock that only moves forward.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub conditions: Conditions,
    pub unix_seconds: u64,
    pub monotonic: Duration,
}

/// The saved row, only while it is exactly the one this batch started with.
fn current(root: &Path, app: &Tracked) -> Option<Tracked> {
    let rows = load(&root.join("apps.json")).ok()?;
    rows.into_iter().find(|row| row == app)
}

/// Run one scheduled batch if it is wanted, due and allowed. A finished batch
/// is saved to `RESULT`. `probe` reads tags for everything except GitHub
/// releases, which are planned here and sent through `send`.
pub fn run_scheduled<R: Read>(
    root: &Path,
    mut sample: impl FnMut() -> Sample,
    mut probe: impl FnMut(&Tracked) -> Probe,
    mut send: impl FnMut(&Request) -> Result<Response<R>, Failure>,
) -> Result<Status, String> {
    if read_consent(root)?.interval_minutes.is_none() {
        return Ok(Status::Blocked(Decision::Disabled));
    }
    let rows = load(&root.join("apps.json"))?;
    let ages = Arc::new(age_preferences::Profile::read(root)?.preferences);
    let first = sample();
    let clock = |now: &Sample| Clock {
        unix_seconds: now.unix_seconds,
        elapsed: now.monotonic,
    };
    let paused = |why| format!("The saved GitHub cooldown needs attention: {why:?}");
    let mut window = DurableWindow::read(root, clock(&first)).map_err(paused)?;
    let sample = RefCell::new(sample);
    // Turning checks off, or damaging the file, stops the batch.
    let context = || {
        let now = (sample.borrow_mut())();
        Context {
            prefs: read_consent(root).unwrap_or_default(),
            conditions: now.conditions,
            unix_seconds: now.unix_seconds,
            monotonic: now.monotonic,
        }
    };
    let authority = |app: &Tracked| {
        let now = (sample.borrow_mut())();
        let prefs = read_consent(root).unwrap_or_default();
        let allowed = decide(prefs, now.conditions, now.unix_seconds, None) == Decision::Run;
        let unchanged = age_preferences::Profile::read(root).is_ok_and(|p| p.preferences == *ages);
        Authority {
            clock: clock(&now),
            allows_metadata: allowed,
            tracked: current(root, app),
            policy: unchanged.then(|| ages.clone()),
        }
    };
    let status = window
        .run(true, |batch| {
            run(root, &rows, context, |app| {
                if current(root, app).is_none() {
                    return Probe::SourceError("This source changed during the check.".into());
                }
                let release = app.repo.forge() == Forge::GitHub && !app.options.track_tags;
                match ages.resolve(app) {
                    Ok(age_preferences::Resolution::Off) if !release => {}
                    Ok(age_preferences::Resolution::Unsupported(_)) | Err(_) => {
                        return Probe::SourceError(
                            "The minimum release age can't be applied to this source.".into(),
                        );
                    }
                    _ => return periodic_probe(batch.check(app, &ages, authority, &mut send)),
                }
                probe(app)
            })
        })
        .map_err(paused)?
        .ok_or("The scheduled check did not run.")??;
    if let Status::Finished { snapshot, .. } = &status {
        let payload = serde_json::to_vec(snapshot)
            .map_err(|_| "Couldn't serialize the scheduled results.")?;
        crate::replace_config(&root.join(RESULT), &payload)
            .map_err(|_| "Couldn't save the scheduled results.")?;
    }
    // Last, so that a damaged history never costs the check results.
    crate::file_history::record(root)?;
    Ok(status)
}

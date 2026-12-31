//! Headless checking is deliberately separate from installation. It does not
//! mutate tracked apps, installed versions, credentials or scheduled tasks.
use crate::{Repo, Tracked, load, release_options::ReleaseOptions, source_policy::latest_checked};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_CACHE: u64 = 1024 * 1024;
pub(crate) const MAX_APPS: usize = 200;
pub(crate) const BUDGET: Duration = Duration::from_secs(240);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub repo: Repo,
    pub tag: Option<String>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_options: Option<ReleaseOptions>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub checked_at: u64,
    pub results: Vec<Check>,
    pub omitted_for_limit: usize,
    #[serde(default)]
    pub omitted_for_time: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub changed_review: usize,
    pub changed_track_only: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub no_baseline: usize,
    pub errors: usize,
    pub obsolete: usize,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Copy)]
enum Outcome {
    Changed,
    TrackOnlyChanged,
    Unchanged,
    Skipped,
    NoBaseline,
    Error,
    Obsolete,
}

fn outcome(result: &Check, app: Option<&&Tracked>) -> Outcome {
    let Some(app) = app else {
        return Outcome::Obsolete;
    };
    if app.exclude_from_background || result.release_options.as_ref() != Some(&app.options) {
        return Outcome::Obsolete;
    }
    let Some(candidate) = result.tag.as_deref() else {
        return Outcome::Error;
    };
    if app.skipped_tag.as_deref() == Some(candidate) {
        Outcome::Skipped
    } else if let Some(baseline) = app.recorded_tag.as_deref() {
        if baseline == candidate {
            Outcome::Unchanged
        } else if app.track_only {
            Outcome::TrackOnlyChanged
        } else {
            Outcome::Changed
        }
    } else {
        Outcome::NoBaseline
    }
}

pub fn summary(snapshot: &Snapshot, tracked: &[Tracked]) -> Summary {
    let items: HashMap<_, _> = tracked.iter().map(|item| (item.repo.key(), item)).collect();
    let mut report = Summary::default();
    for result in &snapshot.results {
        match outcome(result, items.get(&result.repo.key())) {
            Outcome::Changed => report.changed_review += 1,
            Outcome::TrackOnlyChanged => report.changed_track_only += 1,
            Outcome::Unchanged => report.unchanged += 1,
            Outcome::Skipped => report.skipped += 1,
            Outcome::NoBaseline => report.no_baseline += 1,
            Outcome::Error => report.errors += 1,
            Outcome::Obsolete => report.obsolete += 1,
        }
    }
    report
}

pub fn differences(snapshot: &Snapshot, tracked: &[Tracked]) -> usize {
    let summary = summary(snapshot, tracked);
    summary.changed_review + summary.changed_track_only
}

pub fn report(snapshot: &Snapshot, tracked: &[Tracked], current_time: u64) -> String {
    let age = current_time.checked_sub(snapshot.checked_at);
    let when = match age {
        None => "recorded after the current clock time".into(),
        Some(0..=59) => "less than a minute ago".into(),
        Some(seconds @ 60..=3599) => format!("{} min ago", seconds / 60),
        Some(seconds @ 3600..=86399) => format!("{} h ago", seconds / 3600),
        Some(seconds) => format!("{} day(s) ago", seconds / 86400),
    };
    let stats = summary(snapshot, tracked);
    let items: HashMap<_, _> = tracked.iter().map(|item| (item.repo.key(), item)).collect();
    let mut text = format!(
        "Last saved check: {when}\n\nChanged tags to review: {}\nChanged track-only tags: {}\nSame recorded tag: {}\nSkipped tag: {}\nNo recorded comparison tag: {}\nCheck errors: {}\nNo longer applicable: {}\nNot checked (list or time limit): {}\n\nA changed publisher tag does not prove a Windows install, compatibility, or a newer installed version.\n",
        stats.changed_review,
        stats.changed_track_only,
        stats.unchanged,
        stats.skipped,
        stats.no_baseline,
        stats.errors,
        stats.obsolete,
        snapshot
            .omitted_for_limit
            .saturating_add(snapshot.omitted_for_time)
    );
    for result in &snapshot.results {
        let key = result.repo.key();
        let kind = outcome(result, items.get(&key));
        let entry = match kind {
            Outcome::Changed => {
                format!("Changed tag: {}", result.tag.as_deref().unwrap_or_default())
            }
            Outcome::TrackOnlyChanged => format!(
                "Track-only changed tag: {}",
                result.tag.as_deref().unwrap_or_default()
            ),
            Outcome::Unchanged => "Same recorded tag".into(),
            Outcome::Skipped => "Skipped tag".into(),
            Outcome::NoBaseline => format!(
                "Release {} (no recorded tag for comparison)",
                result.tag.as_deref().unwrap_or_default()
            ),
            Outcome::Error => format!(
                "Could not check: {}",
                result.error.as_deref().unwrap_or("No further details")
            ),
            Outcome::Obsolete => {
                "Not used: settings changed, source removed or excluded, or an older result format"
                    .into()
            }
        };
        text.push_str(&format!("\n{key}\n{entry}\n"));
    }
    text
}

pub fn scan(
    tracked: &[Tracked],
    get_tag: impl FnMut(&Tracked) -> Result<String, String>,
) -> Snapshot {
    let start = Instant::now();
    scan_until(tracked, get_tag, || start.elapsed() < BUDGET)
}

pub fn scan_until(
    tracked: &[Tracked],
    mut get_tag: impl FnMut(&Tracked) -> Result<String, String>,
    mut continue_checking: impl FnMut() -> bool,
) -> Snapshot {
    let eligible = tracked.iter().filter(|item| !item.exclude_from_background);
    let total = eligible.clone().count();
    let results: Vec<_> = eligible
        .take(MAX_APPS)
        .take_while(|_| continue_checking())
        .map(|app| checked_record(app, get_tag(app)))
        .collect();
    Snapshot {
        checked_at: now(),
        omitted_for_time: total.min(MAX_APPS).saturating_sub(results.len()),
        omitted_for_limit: total.saturating_sub(MAX_APPS),
        results,
    }
}

pub(crate) fn checked_record(app: &Tracked, response: Result<String, String>) -> Check {
    let (tag, error) = match response {
        Ok(tag) if crate::forges::valid_tag(&tag) => (Some(tag), None),
        Ok(_) => (
            None,
            Some("The publisher returned an invalid release tag.".into()),
        ),
        Err(message) => (
            None,
            Some(
                crate::forges::clean_notes(&message)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(300)
                    .collect(),
            ),
        ),
    };
    Check {
        repo: app.repo.clone(),
        tag,
        error,
        release_options: Some(app.options.clone()),
    }
}

pub fn read_snapshot(root: &Path) -> Option<Snapshot> {
    let file = File::open(root.join("background.json")).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_CACHE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_CACHE {
        return None;
    }
    let snapshot: Snapshot = serde_json::from_slice(&bytes).ok()?;
    let mut keys = HashSet::new();
    (snapshot.results.len() <= MAX_APPS
        && snapshot.results.iter().all(|item| {
            Repo::parse(&item.repo.key()).ok().as_ref() == Some(&item.repo)
                && keys.insert(item.repo.key())
                && item.tag.is_some() != item.error.is_some()
                && item.tag.as_deref().is_none_or(crate::forges::valid_tag)
                && item
                    .release_options
                    .as_ref()
                    .is_none_or(|options| options.validate().is_ok())
                && item.error.as_ref().is_none_or(|e| {
                    e.chars().count() <= 300
                        && crate::forges::clean_notes(e) == *e
                        && !e.chars().any(char::is_control)
                })
        }))
    .then_some(snapshot)
}

pub fn run_headless(root: &Path) -> Result<Snapshot, String> {
    let rows = load(&root.join("apps.json"))?;
    let snapshot = scan(&rows, |app| {
        let checked = latest_checked(&app.repo, &app.options)?;
        if checked.license.is_none() {
            return Err("No recognized upstream FOSS license evidence for this release.".into());
        }
        Ok(checked.tag.clone())
    });
    if !root.is_dir() {
        // No tracked list exists. Don't create config in a newly invoked account.
        return Ok(snapshot);
    }
    let payload =
        serde_json::to_vec(&snapshot).map_err(|_| "Couldn't serialize the check results.")?;
    if payload.len() as u64 > MAX_CACHE {
        return Err("Background results exceed the storage limit.".into());
    }
    crate::replace_config(&root.join("background.json"), &payload)
        .map_err(|_| "Couldn't save the background results.")?;
    // Last, so that a damaged history never costs the check results.
    crate::file_history::record(root)?;
    Ok(snapshot)
}

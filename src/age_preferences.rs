//! Local release-age preferences. A bad file is not the same as a missing one.
//! Neither reading preferences nor resolving a policy performs a check.
use crate::{Forge, Repo, Tracked, release_age::MinimumAge};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

const NAME: &str = "release-age.json";
const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 256 * 1024;
const MAX_OVERRIDES: usize = 1_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preferences {
    default_days: u8,
    overrides: BTreeMap<String, u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Normal source behavior; this policy neither requires nor grants action.
    Off,
    /// The exact source is supported by the current fixture-only decoder.
    GitHubRelease(MinimumAge),
    /// An active minimum cannot be applied by the current source adapter.
    Unsupported(MinimumAge),
}

impl Preferences {
    pub fn default_days(&self) -> u8 {
        self.default_days
    }

    pub fn override_days(&self, repo: &Repo) -> Option<u8> {
        self.overrides.get(&repo.key()).copied()
    }

    pub fn set_default(&mut self, days: u8) -> Result<(), String> {
        MinimumAge::resolve(days, None)?;
        self.default_days = days;
        Ok(())
    }

    /// None restores inheritance; Some(0) explicitly disables the age delay
    /// for this source. Lookup is by canonical source, never by display name.
    pub fn set_override(&mut self, repo: &Repo, days: Option<u8>) -> Result<(), String> {
        let key = repo.key();
        if Repo::parse(&key).ok().as_ref() != Some(repo) {
            return Err("Choose an exact supported source for the age preference.".into());
        }
        MinimumAge::resolve(self.default_days, days)?;
        if let Some(value) = days {
            if !self.overrides.contains_key(&key) && self.overrides.len() == MAX_OVERRIDES {
                return Err("Too many release-age overrides.".into());
            }
            self.overrides.insert(key, value);
        } else {
            self.overrides.remove(&key);
        }
        Ok(())
    }

    pub fn resolve(&self, app: &Tracked) -> Result<Resolution, String> {
        let days = self.override_days(&app.repo).unwrap_or(self.default_days);
        let minimum = MinimumAge::resolve(days, None)?;
        Ok(if days == 0 {
            Resolution::Off
        } else if app.repo.forge() == Forge::GitHub && !app.options.track_tags {
            Resolution::GitHubRelease(minimum)
        } else {
            Resolution::Unsupported(minimum)
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    schema: u32,
    default_days: u8,
    overrides: Vec<Override>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Override {
    source: String,
    days: u8,
}

fn decode(bytes: &[u8]) -> Result<Preferences, String> {
    let payload: Payload = serde_json::from_slice(bytes)
        .map_err(|_| "Release-age preferences are not recognized.".to_owned())?;
    if payload.schema != SCHEMA {
        return Err("Release-age preferences were saved with an unsupported schema.".into());
    }
    if payload.overrides.len() > MAX_OVERRIDES {
        return Err("Too many release-age overrides.".into());
    }
    let mut prefs = Preferences::default();
    prefs.set_default(payload.default_days)?;
    for record in payload.overrides {
        let repo = Repo::parse(&record.source)?;
        if repo.key() != record.source || prefs.overrides.contains_key(&record.source) {
            return Err(
                "Release-age preferences contain a noncanonical or duplicate source.".into(),
            );
        }
        prefs.set_override(&repo, Some(record.days))?;
    }
    Ok(prefs)
}

/// A snapshot is tied to one profile and the exact file bytes it read.
/// This is an edit conflict check, not a cross-process lock.
pub struct Profile {
    folder: std::path::PathBuf,
    original: Option<Vec<u8>>,
    pub preferences: Preferences,
}

fn read_bytes(folder: &Path) -> Result<Option<Vec<u8>>, String> {
    let path = folder.join(NAME);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err("Release-age preferences are not an ordinary file.".into());
        }
        Ok(_) => (),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Could not locate release-age preferences: {err}")),
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("Could not read release-age preferences: {err}"))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Release-age preferences are too large.".into());
    }
    Ok(Some(bytes))
}

impl Profile {
    pub fn read(folder: &Path) -> Result<Self, String> {
        let original = read_bytes(folder)?;
        let preferences = original
            .as_deref()
            .map(decode)
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            folder: folder.to_path_buf(),
            original,
            preferences,
        })
    }

    /// The caller must hold the profile's normal single-writer guard. This
    /// refuses changed bytes and never replaces a file that could not be opened
    /// and understood. A failed write leaves check state for the caller to hold.
    pub fn save(&mut self) -> Result<(), String> {
        if read_bytes(&self.folder)? != self.original {
            return Err("Release-age preferences changed. Reopen them before saving.".into());
        }
        let prior = self
            .original
            .as_deref()
            .map(decode)
            .transpose()?
            .unwrap_or_default();
        if prior == self.preferences {
            return Ok(());
        }
        let prefs = &self.preferences;
        let payload = Payload {
            schema: SCHEMA,
            default_days: prefs.default_days,
            overrides: prefs
                .overrides
                .iter()
                .map(|(source, days)| Override {
                    source: source.clone(),
                    days: *days,
                })
                .collect(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|err| format!("Could not encode release-age preferences: {err}"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Release-age preferences are too large.".into());
        }
        crate::replace_config(&self.folder.join(NAME), &bytes)
            .map_err(|err| format!("Could not save release-age preferences: {err}"))?;
        self.original = Some(bytes);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    GlobalDays(u8),
    SourceDays { source: Repo, days: Option<u8> },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Impact {
    pub github_release_sources: usize,
    pub unsupported_sources: Vec<String>,
}

/// A local preference preview tied to the checked profile bytes and the
/// sources used to calculate the warning. Previewing does not write or check.
pub struct Preview {
    profile: Profile,
    scope: BTreeMap<String, (Repo, bool)>,
    edit: Edit,
    changed: bool,
    impact: Impact,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Apply {
    Canceled,
    Unchanged,
    Updated(std::sync::Arc<Preferences>),
}

fn app_scope(apps: &[Tracked]) -> Result<BTreeMap<String, (Repo, bool)>, String> {
    let mut scope = BTreeMap::new();
    for app in apps {
        let key = app.repo.key();
        if scope
            .insert(key, (app.repo.clone(), app.options.track_tags))
            .is_some()
        {
            return Err("The app list has a duplicate source. Reopen the list before changing the age preference.".into());
        }
    }
    Ok(scope)
}

impl Preview {
    pub fn prepare(folder: &Path, apps: &[Tracked], edit: Edit) -> Result<Self, String> {
        let scope = app_scope(apps)?;
        let mut profile = Profile::read(folder)?;
        let prior = profile.preferences.clone();
        match &edit {
            Edit::GlobalDays(days) => profile.preferences.set_default(*days)?,
            Edit::SourceDays { source, days } => {
                if !scope
                    .get(&source.key())
                    .is_some_and(|(active, _)| active == source)
                {
                    return Err(
                        "The exact source is no longer tracked. Refresh the app list first.".into(),
                    );
                }
                profile.preferences.set_override(source, *days)?;
            }
        }
        let mut impact = Impact {
            github_release_sources: 0,
            unsupported_sources: vec![],
        };
        for app in apps {
            match profile.preferences.resolve(app)? {
                Resolution::Off => (),
                Resolution::GitHubRelease(_) => impact.github_release_sources += 1,
                Resolution::Unsupported(_) => impact.unsupported_sources.push(app.repo.key()),
            }
        }
        impact.unsupported_sources.sort_unstable();
        let changed = prior != profile.preferences;
        Ok(Self {
            profile,
            scope,
            edit,
            impact,
            changed,
        })
    }

    pub fn is_for_folder(&self, folder: &Path) -> bool {
        self.profile.folder == folder
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn impact(&self) -> &Impact {
        &self.impact
    }

    pub fn summary(&self) -> String {
        fn delay(days: u8) -> String {
            match days {
                0 => "Off".into(),
                1 => "1 day".into(),
                n => format!("{n} days"),
            }
        }
        let target = match &self.edit {
            Edit::GlobalDays(days) => format!("Default minimum update age: {}", delay(*days)),
            Edit::SourceDays { source, days } => format!(
                "Minimum update age for {}: {}",
                source.key(),
                days.map(delay).unwrap_or_else(|| "Use default".into())
            ),
        };
        let unsupported = &self.impact.unsupported_sources;
        if unsupported.is_empty() {
            format!(
                "{target}\r\n\r\nAffects {} GitHub release source(s). Saving will clear previous checks. It will not start a check or change any installer or Windows settings.",
                self.impact.github_release_sources
            )
        } else {
            let sample: Vec<_> = unsupported.iter().take(3).cloned().collect();
            let more = if unsupported.len() > sample.len() {
                ", and others"
            } else {
                ""
            };
            format!(
                "{target}\r\n\r\nAffects {} GitHub release source(s). {} source(s) cannot apply a nonzero delay yet: {}{more}. Their package actions stay off while the delay applies. Saving will clear previous checks. It will not start a check or change any installer or Windows settings.",
                self.impact.github_release_sources,
                unsupported.len(),
                sample.join(", ")
            )
        }
    }

    /// Confirm and save under the existing profile's single-writer guard. Do
    /// not adopt the policy or invalidate any existing results on cancellation.
    pub fn apply(mut self, apps: &[Tracked], approved: bool) -> Result<Apply, String> {
        if !approved {
            return Ok(Apply::Canceled);
        }
        if self.scope != app_scope(apps)? {
            return Err(
                "Tracked sources or tag settings changed. Review the age preference again.".into(),
            );
        }
        self.profile.save()?;
        if self.changed {
            Ok(Apply::Updated(std::sync::Arc::new(
                self.profile.preferences,
            )))
        } else {
            Ok(Apply::Unchanged)
        }
    }
}

/// In-memory result binding. A reread or edit must replace the Arc, even
/// if the resulting values look the same. Do not persist or reconstruct
/// this receipt from a saved tag. An observed invalidation is terminal.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    profile: std::sync::Arc<Preferences>,
    source: Tracked,
    resolution: Resolution,
    last_observed: std::cell::Cell<std::time::SystemTime>,
    expired: std::cell::Cell<bool>,
}

impl Stamp {
    pub(crate) fn new(
        app: &Tracked,
        profile: std::sync::Arc<Preferences>,
        observed_at: std::time::SystemTime,
    ) -> Result<Self, String> {
        Ok(Self {
            resolution: profile.resolve(app)?,
            profile,
            source: app.clone(),
            last_observed: std::cell::Cell::new(observed_at),
            expired: std::cell::Cell::new(false),
        })
    }

    pub(crate) fn resolution(&self) -> Resolution {
        self.resolution
    }

    pub(crate) fn current(
        &self,
        app: &Tracked,
        prefs: Option<&std::sync::Arc<Preferences>>,
        now: std::time::SystemTime,
    ) -> bool {
        if self.expired.get()
            || &self.source != app
            || !prefs.is_some_and(|p| std::sync::Arc::ptr_eq(p, &self.profile))
            || now < self.last_observed.get()
        {
            self.expired.set(true);
            return false;
        }
        self.last_observed.set(now);
        true
    }

    pub(crate) fn expire(&self) {
        self.expired.set(true);
    }
}

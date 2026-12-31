//! Notices a release file that was replaced after it was first seen: the same
//! source, tag and file name, but a different SHA-256 or size. The first
//! sighting is kept until the user accepts the change, so a warning cannot
//! wear off on the next check.
//!
//! This only covers files the checks actually saw. It says a file changed, not
//! why: a publisher rebuilding under the same tag looks the same as a swap.
use crate::{Release, Repo};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path, sync::Mutex};

const STORE: &str = "release-files.json";
const SCHEMA: u8 = 1;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PER_SOURCE: usize = 200;
const MAX_PENDING: usize = 512;

/// What a file looked like. A size of 0 means the publisher gave none.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Print {
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

impl Print {
    fn differs(self, other: Self) -> bool {
        let sizes = self.size != 0 && other.size != 0 && self.size != other.size;
        let digests = matches!((self.sha256, other.sha256), (Some(a), Some(b)) if a != b);
        sizes || digests
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub tag: String,
    pub name: String,
    pub first: Print,
    /// The latest differing sighting, until accepted.
    pub changed: Option<Print>,
}

#[derive(Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct History {
    schema: u8,
    sources: BTreeMap<String, Vec<Entry>>,
}

impl History {
    /// A missing file is an empty history. A damaged one is an error: starting
    /// over would silently forget what the files used to be.
    pub fn read(root: &Path) -> Result<Self, String> {
        let file = match File::open(root.join(STORE)) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    schema: SCHEMA,
                    ..Self::default()
                });
            }
            Err(err) => return Err(format!("Could not open the release file history: {err}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("Could not read the release file history: {err}"))?;
        serde_json::from_slice(&bytes)
            .ok()
            .filter(|h: &Self| bytes.len() as u64 <= MAX_BYTES && h.schema == SCHEMA)
            .ok_or_else(|| "The release file history is not recognized.".into())
    }

    pub fn write(&self, root: &Path) -> Result<(), String> {
        let data = serde_json::to_vec(self)
            .map_err(|err| format!("Could not encode the release file history: {err}"))?;
        if data.len() as u64 > MAX_BYTES {
            return Err("The release file history is full.".into());
        }
        crate::replace_config(&root.join(STORE), &data)
            .map_err(|err| format!("Could not save the release file history: {err}"))
    }

    /// Record one sighting. The oldest unchanged entry makes room when full.
    pub fn observe(&mut self, source: &str, tag: &str, name: &str, seen: Print) {
        let entries = self.sources.entry(source.into()).or_default();
        if let Some(entry) = entries.iter_mut().find(|e| e.tag == tag && e.name == name) {
            if entry.first.differs(seen) {
                entry.changed = Some(seen);
                return;
            }
            // Fill in what an earlier sighting did not report.
            if entry.first.size == 0 {
                entry.first.size = seen.size;
            }
            entry.first.sha256 = entry.first.sha256.or(seen.sha256);
            return;
        }
        if entries.len() >= MAX_PER_SOURCE {
            let oldest = entries
                .iter()
                .position(|e| e.changed.is_none())
                .unwrap_or(0);
            entries.remove(oldest);
        }
        entries.push(Entry {
            tag: tag.into(),
            name: name.into(),
            first: seen,
            changed: None,
        });
    }

    /// Files of this source that differ from their first sighting.
    pub fn changed(&self, source: &str) -> Vec<&Entry> {
        self.sources
            .get(source)
            .into_iter()
            .flatten()
            .filter(|e| e.changed.is_some())
            .collect()
    }

    /// The user has looked: the new file becomes the one to compare with.
    pub fn accept(&mut self, source: &str, tag: &str, name: &str) {
        for entry in self.sources.get_mut(source).into_iter().flatten() {
            if entry.tag == tag
                && entry.name == name
                && let Some(print) = entry.changed.take()
            {
                entry.first = print;
            }
        }
    }
}

type Sighting = (String, String, String, Print);

/// Checks run without a data folder, some on helper threads, so sightings wait
/// here until the caller that holds the check lock records them.
static PENDING: Mutex<Vec<Sighting>> = Mutex::new(Vec::new());

pub(crate) fn note(repo: &Repo, release: &Release) {
    let source = repo.key();
    let Ok(mut pending) = PENDING.lock() else {
        return;
    };
    for asset in &release.assets {
        let print = Print {
            size: asset.size,
            sha256: asset.sha256,
        };
        // Nothing to compare later.
        if print == Print::default() || pending.len() >= MAX_PENDING {
            continue;
        }
        pending.push((
            source.clone(),
            release.tag.clone(),
            asset.name.clone(),
            print,
        ));
    }
}

/// Write the waiting sightings into the history under `root`.
pub fn record(root: &Path) -> Result<(), String> {
    let sightings = PENDING
        .lock()
        .map(|mut pending| std::mem::take(&mut *pending))
        .unwrap_or_default();
    if sightings.is_empty() {
        return Ok(());
    }
    let mut history = History::read(root)?;
    for (source, tag, name, print) in sightings {
        history.observe(&source, &tag, &name, print);
    }
    history.write(root)
}

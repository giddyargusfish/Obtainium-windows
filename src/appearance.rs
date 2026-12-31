//! Local appearance contract for the QA shell. No production caller yet.
//! A saved System choice is independent of whatever colors Windows currently
//! reports. Reading does not create a file, infer a default or touch the OS.
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, symlink_metadata},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

const FILE: &str = "appearance.json";
const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 4096;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    Light,
    Dark,
    System,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Brightness {
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn effective(self, system: Brightness) -> Brightness {
        match self {
            Self::Light => Brightness::Light,
            Self::Dark => Brightness::Dark,
            Self::System => system,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: u32,
    theme: ThemeChoice,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Change {
    Saved,
    Unchanged,
}

/// A parsed snapshot tied to one local profile and the exact bytes read.
/// An unknown schema or invalid file is not a missing setting.
#[derive(Debug)]
pub struct Profile {
    path: PathBuf,
    original: Option<Vec<u8>>,
    choice: Option<ThemeChoice>,
}

fn bytes_at(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err("Appearance preferences are not an ordinary file.".into());
        }
        Ok(_) => (),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Could not locate appearance preferences: {err}")),
    }
    let mut data = Vec::new();
    File::open(path)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(|err| format!("Could not read appearance preferences: {err}"))?;
    if data.len() as u64 > MAX_BYTES {
        return Err("Appearance preferences are too large.".into());
    }
    Ok(Some(data))
}

fn decode(bytes: &[u8]) -> Result<ThemeChoice, String> {
    let d: Document = serde_json::from_slice(bytes)
        .map_err(|_| "Appearance preferences are not recognized.".to_owned())?;
    if d.schema != SCHEMA {
        return Err("Appearance preferences use an unsupported schema.".into());
    }
    Ok(d.theme)
}

impl Profile {
    pub fn read(folder: &Path) -> Result<Self, String> {
        if !folder.is_absolute() {
            return Err("Appearance preferences need an explicit absolute profile path.".into());
        }
        let path = folder.join(FILE);
        let original = bytes_at(&path)?;
        let choice = original.as_deref().map(decode).transpose()?;
        Ok(Self {
            path,
            original,
            choice,
        })
    }

    pub fn choice(&self) -> Option<ThemeChoice> {
        self.choice
    }

    /// Call only after an explicit choice in the future Settings UI and
    /// while holding the desktop's profile single-writer guard. Comparing
    /// bytes detects intervening edits but is not a cross-process lock.
    pub fn save_choice(&mut self, choice: ThemeChoice) -> Result<Change, String> {
        if bytes_at(&self.path)? != self.original {
            return Err("Appearance preferences changed. Reopen them before saving.".into());
        }
        if self.choice == Some(choice) {
            return Ok(Change::Unchanged);
        }
        let data = serde_json::to_vec_pretty(&Document {
            schema: SCHEMA,
            theme: choice,
        })
        .map_err(|err| format!("Could not encode appearance preferences: {err}"))?;
        crate::replace_config(&self.path, &data)
            .map_err(|err| format!("Could not save appearance preferences: {err}"))?;
        self.original = Some(data);
        self.choice = Some(choice);
        Ok(Change::Saved)
    }
}

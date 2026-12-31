//! Per-profile foreground checking preferences, separate from source backups
//! and the headless check configuration.
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Read, path::Path};

const FILE: &str = "check-preferences.json";
const MAX_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub check_on_open: bool,
}

impl Preferences {
    pub fn read(folder: &Path) -> Result<Self, String> {
        let file = match File::open(folder.join(FILE)) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("Could not open check preferences: {err}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("Could not read check preferences: {err}"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Check preferences are too large.".into());
        }
        serde_json::from_slice(&bytes).map_err(|_| "Check preferences are not recognized.".into())
    }

    pub fn write(self, folder: &Path) -> Result<(), String> {
        let data = serde_json::to_vec(&self)
            .map_err(|err| format!("Could not encode check preferences: {err}"))?;
        crate::replace_config(&folder.join(FILE), &data)
            .map_err(|err| format!("Could not save check preferences: {err}"))
    }
}

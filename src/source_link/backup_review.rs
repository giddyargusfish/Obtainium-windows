//! Offline audit of pinned Android Obtainium exports. The result carries
//! ordinal positions and static labels only; it cannot be applied as a backup.
use super::{
    config_review::{Disposition, Entry, Object, credential_field, setting_field},
    publisher_source,
};
use crate::{Forge, Tracked};
use serde::{Deserialize, Deserializer, de};
use serde_json::Value;
use std::{collections::HashSet, fmt};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_APPS: usize = 2048;
const MAX_ANDROID_SCHEMA: u64 = 2;
type App = Object<64>;
type Settings = Object<256>;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    TooLarge,
    InvalidOrAmbiguous,
    UnsupportedFormat,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Source {
    Recognized(Forge),
    AlreadyTracked(Forge),
    Repeated(Forge),
    Unsupported,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Row {
    pub position: usize,
    pub source: Source,
    pub findings: Vec<Entry>,
    pub unknown_fields: usize,
    pub unknown_options: usize,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Audit {
    pub rows: Vec<Row>,
    pub global_settings: usize,
    pub global_credentials: usize,
    pub unknown_envelope_fields: usize,
}

#[derive(Default)]
struct Envelope {
    apps: Vec<App>,
    schema: Option<u64>,
    non_android: bool,
    aggregate_settings: Option<Settings>,
    unknown: usize,
}

fn bounded_rows<'de, A: de::SeqAccess<'de>>(mut seq: A) -> Result<Vec<App>, A::Error> {
    let mut rows = Vec::new();
    while rows.len() < MAX_APPS {
        let Some(row) = seq.next_element::<App>()? else {
            return Ok(rows);
        };
        rows.push(row);
    }
    if seq.next_element::<de::IgnoredAny>()?.is_some() {
        return Err(de::Error::custom("app count exceeds audit limit"));
    }
    Ok(rows)
}

struct Rows(Vec<App>);
impl<'de> Deserialize<'de> for Rows {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Rows;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a bounded list of app objects")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, seq: A) -> Result<Rows, A::Error> {
                bounded_rows(seq).map(Rows)
            }
        }
        input.deserialize_seq(Visitor)
    }
}

impl<'de> Deserialize<'de> for Envelope {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Envelope;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an Android backup envelope or legacy app list")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, seq: A) -> Result<Envelope, A::Error> {
                Ok(Envelope {
                    apps: bounded_rows(seq)?,
                    ..Default::default()
                })
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Envelope, A::Error> {
                let mut backup = Envelope::default();
                let mut keys = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if keys.len() == 64 || !keys.insert(key.clone()) {
                        return Err(de::Error::custom("too many or repeated envelope fields"));
                    }
                    match key.as_str() {
                        "apps" => backup.apps = map.next_value::<Rows>()?.0,
                        "settings" => backup.aggregate_settings = map.next_value()?,
                        "schemaVersion" => backup.schema = Some(map.next_value()?),
                        "obtainiumWindows" | "obtainiumWindowsNative" => {
                            backup.non_android = true;
                            map.next_value::<de::IgnoredAny>()?;
                        }
                        "exportedAt" | "appVersion" => {
                            map.next_value::<de::IgnoredAny>()?;
                        }
                        _ => {
                            backup.unknown += 1;
                            map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                if !keys.contains("apps") {
                    return Err(de::Error::missing_field("apps"));
                }
                Ok(backup)
            }
        }
        input.deserialize_any(Visitor)
    }
}

fn base_field(key: &str, value: &Value) -> Option<Entry> {
    use Disposition::*;
    let (field, state) = match key {
        "pinned" | "disabled" => (
            if key == "pinned" {
                "Pinned app"
            } else {
                "Background check exclusion"
            },
            if value.is_boolean() {
                WindowsAnalogue
            } else {
                WrongType
            },
        ),
        "name" | "author" => (
            if key == "name" {
                "Display name"
            } else {
                "Author label"
            },
            if value.is_string() {
                WindowsAnalogue
            } else {
                WrongType
            },
        ),
        "categories" => (
            "Categories",
            if value
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string))
            {
                WindowsAnalogue
            } else {
                WrongType
            },
        ),
        "id" | "installedVersion" | "preferredApkIndex" | "apkUrls" | "apkSizeBytes" => {
            ("Android package state", AndroidOnly)
        }
        "latestVersion"
        | "lastUpdateCheck"
        | "releaseDate"
        | "changeLog"
        | "releaseUrl"
        | "otherAssetUrls"
        | "latestVersionChangedAt"
        | "consecutiveFailedChecks"
        | "isArchived"
        | "newerReleasesFilteredOut"
        | "updateHealthDismissedVersion"
        | "skippedVersion" => (
            "Previous release or check state",
            if value.is_null() {
                DefaultOrEmpty
            } else {
                RequiresReview
            },
        ),
        "overrideSource" | "allowIdChange" | "pendingRepoRenameUrl" | "updateHealthEnabled" => (
            "Source identity or lifecycle rule",
            if value.is_null() || value.as_bool() == Some(false) || value.as_str() == Some("") {
                DefaultOrEmpty
            } else {
                RequiresReview
            },
        ),
        _ if credential_field(key) => ("Credential or request header field", Redacted),
        _ => return None,
    };
    Some(Entry {
        field,
        disposition: state,
    })
}

pub fn inspect(bytes: &[u8], tracked: &[Tracked]) -> Result<Audit, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let backup: Envelope = serde_json::from_slice(bytes).map_err(|_| Error::InvalidOrAmbiguous)?;
    if backup.non_android
        || backup
            .schema
            .is_some_and(|v| !(1..=MAX_ANDROID_SCHEMA).contains(&v))
    {
        return Err(Error::UnsupportedFormat);
    }
    let (global_settings, global_credentials) =
        backup.aggregate_settings.map_or((0, 0), |settings| {
            (
                settings.0.len(),
                settings
                    .0
                    .keys()
                    .filter(|key| credential_field(key))
                    .count(),
            )
        });
    let tracked: HashSet<_> = tracked.iter().map(|item| item.repo.key()).collect();
    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(backup.apps.len());
    for (index, mut row) in backup.apps.into_iter().enumerate() {
        let mut findings = Vec::new();
        let mut unknown_fields = 0;
        let mut unknown_options = 0;
        let repo = row
            .0
            .remove("url")
            .and_then(|val| publisher_source(val.as_str()?).ok());
        let source = repo.as_ref().map_or(Source::Unsupported, |parsed| {
            let repo = parsed.repo();
            let forge = repo.forge();
            let key = repo.key();
            if !seen.insert(key.clone()) {
                Source::Repeated(forge)
            } else if tracked.contains(&key) {
                Source::AlreadyTracked(forge)
            } else {
                Source::Recognized(forge)
            }
        });
        match row.0.remove("additionalSettings") {
            Some(Value::String(value)) => {
                if let Ok(settings) = serde_json::from_str::<Settings>(&value) {
                    let github = repo
                        .as_ref()
                        .is_some_and(|parsed| parsed.repo().forge() == Forge::GitHub);
                    for (key, value) in settings.0 {
                        let entry = if key == "invertReleaseTitlesFilter" {
                            Some(Entry {
                                field: "Inverted release title filter",
                                disposition: match value.as_bool() {
                                    Some(true) => Disposition::RequiresReview,
                                    Some(false) => Disposition::DefaultOrEmpty,
                                    None => Disposition::WrongType,
                                },
                            })
                        } else {
                            setting_field(&key, &value, github)
                        };
                        if let Some(entry) = entry {
                            findings.push(entry);
                        } else {
                            unknown_options += 1;
                        }
                    }
                } else {
                    findings.push(Entry {
                        field: "App options not safely readable",
                        disposition: Disposition::WrongType,
                    });
                }
            }
            None if backup.schema.is_none() => (),
            _ => findings.push(Entry {
                field: "App options not safely readable",
                disposition: Disposition::WrongType,
            }),
        }
        for (key, value) in row.0 {
            if let Some(entry) = base_field(&key, &value) {
                findings.push(entry);
            } else {
                unknown_fields += 1;
            }
        }
        rows.push(Row {
            position: index + 1,
            source,
            findings,
            unknown_fields,
            unknown_options,
        });
    }
    Ok(Audit {
        rows,
        global_settings,
        global_credentials,
        unknown_envelope_fields: backup.unknown,
    })
}

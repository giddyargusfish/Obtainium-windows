//! Fixture-only audit of a single Android Obtainium configuration share.
//! Returned items account for the payload without retaining raw input or
//! creating an import plan. In particular, values that might contain private
//! text, credentials, regular expressions or Android identities never escape.
use super::{SHARES, percent_once, publisher_source};
use crate::{Forge, Tracked, release_options::compile_rule};
use serde::{Deserialize, Deserializer, de};
use serde_json::Value;
use std::{collections::BTreeMap, fmt};

const LINK_LIMIT: usize = 12 * 1024;
const ACTION: &str = "obtainium://app";

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Error {
    InvalidEnvelope,
    UnsupportedAction,
    InvalidObject,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Review {
    pub source: Source,
    pub fields: Vec<Entry>,
    pub unrecognized_root_fields: usize,
    pub unrecognized_settings: usize,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Source {
    Supported { forge: Forge, exact_existing: bool },
    Unsupported,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Entry {
    pub field: &'static str,
    pub disposition: Disposition,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Disposition {
    WindowsAnalogue,
    RequiresReview,
    AndroidOnly,
    Unmapped,
    DefaultOrEmpty,
    Redacted,
    WrongType,
}

pub(super) struct Object<const LIMIT: usize>(pub(super) BTreeMap<String, Value>);
impl<'de, const LIMIT: usize> Deserialize<'de> for Object<LIMIT> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<const LIMIT: usize>;
        impl<'de, const LIMIT: usize> de::Visitor<'de> for Visitor<LIMIT> {
            type Value = Object<LIMIT>;
            fn expecting(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt.write_str("one bounded object with distinct keys")
            }
            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut input: A,
            ) -> Result<Object<LIMIT>, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, value)) = input.next_entry::<String, Value>()? {
                    if fields.len() >= LIMIT || fields.insert(key, value).is_some() {
                        return Err(de::Error::custom("too many or repeated fields"));
                    }
                }
                Ok(Object(fields))
            }
        }
        deserializer.deserialize_map(Visitor::<LIMIT>)
    }
}

fn uri_component(raw: &str) -> Result<String, Error> {
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.!~*'()%".contains(&b))
    {
        return Err(Error::InvalidEnvelope);
    }
    percent_once(raw).map_err(|_| Error::InvalidEnvelope)
}

fn payload(raw: &str) -> Result<String, Error> {
    if raw.len() > LINK_LIMIT
        || raw
            .bytes()
            .any(|b| !b.is_ascii_graphic() || matches!(b, b'\\' | b'#'))
    {
        return Err(Error::InvalidEnvelope);
    }
    let wrapper = format!("https://{SHARES}/redirect?r=");
    let outer;
    let raw = if let Some(inner) = raw.strip_prefix(&wrapper) {
        if inner.starts_with("obtainium://") {
            // This is the exact envelope written by pinned upstream: an
            // unencoded scheme/action plus a once-encoded JSON path value.
            if !inner.starts_with("obtainium://app/") || inner.contains('?') {
                return Err(Error::UnsupportedAction);
            }
            inner
        } else {
            outer = uri_component(inner)?;
            &outer
        }
    } else {
        raw
    };
    let suffix = raw.strip_prefix(ACTION).ok_or(Error::UnsupportedAction)?;
    if !suffix.starts_with(['/', '?']) {
        return Err(Error::UnsupportedAction);
    }
    let raw = suffix
        .strip_prefix("/?url=")
        .or_else(|| suffix.strip_prefix("?url="))
        .or_else(|| suffix.strip_prefix('/'))
        .ok_or(Error::InvalidEnvelope)?;
    uri_component(raw)
}

pub fn review(raw: &str, tracked: &[Tracked]) -> Result<Review, Error> {
    let data = payload(raw)?;
    let Object(mut object) =
        serde_json::from_str::<Object<64>>(&data).map_err(|_| Error::InvalidObject)?;
    let source = object
        .remove("url")
        .and_then(|val| publisher_source(val.as_str()?).ok())
        .map_or(Source::Unsupported, |parsed| Source::Supported {
            forge: parsed.repo().forge(),
            exact_existing: tracked.iter().any(|app| &app.repo == parsed.repo()),
        });
    // Pinned upstream encodes this object as a JSON string. Require the same
    // shape rather than losing ambiguous nested keys through serde Value.
    let settings = match object.remove("additionalSettings") {
        Some(Value::String(value)) => {
            serde_json::from_str::<Object<64>>(&value)
                .map_err(|_| Error::InvalidObject)?
                .0
        }
        _ => return Err(Error::InvalidObject),
    };
    let mut fields = Vec::new();
    let mut unrecognized_root_fields = 0;
    let mut unrecognized_settings = 0;
    let github = matches!(
        source,
        Source::Supported {
            forge: Forge::GitHub,
            ..
        }
    );
    for (key, value) in &object {
        use Disposition::*;
        let field = match key.as_str() {
            "id" => ("Android app ID", kind(value, Value::is_string, AndroidOnly)),
            "name" => (
                "Display name",
                kind(value, Value::is_string, WindowsAnalogue),
            ),
            "author" => (
                "Author label",
                kind(value, Value::is_string, WindowsAnalogue),
            ),
            "preferredApkIndex" => (
                "Preferred APK index",
                kind(value, Value::is_i64, AndroidOnly),
            ),
            "overrideSource" => (
                "Android source override",
                if value.is_null() || value.as_str() == Some("") {
                    DefaultOrEmpty
                } else {
                    kind(value, Value::is_string, Unmapped)
                },
            ),
            "installedVersion" => ("Android installed version", AndroidOnly),
            _ if credential_field(key) => ("Credential field", Redacted),
            _ => {
                unrecognized_root_fields += 1;
                continue;
            }
        };
        fields.push(Entry {
            field: field.0,
            disposition: field.1,
        });
    }
    for (key, value) in &settings {
        if let Some(entry) = setting_field(key, value, github) {
            fields.push(entry);
        } else {
            unrecognized_settings += 1;
        }
    }
    Ok(Review {
        source,
        fields,
        unrecognized_root_fields,
        unrecognized_settings,
    })
}

pub(super) fn credential_field(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.ends_with("-creds")
        || matches!(
            key.as_str(),
            "credentials" | "token" | "password" | "headers" | "requestheader"
        )
}

pub(super) fn setting_field(key: &str, value: &Value, github: bool) -> Option<Entry> {
    use Disposition::*;
    let field = match key {
        "trackOnly" => (
            "Track releases only",
            kind(value, Value::is_boolean, WindowsAnalogue),
        ),
        "includePrereleases" => (
            "Include prereleases",
            kind(
                value,
                Value::is_boolean,
                if github {
                    WindowsAnalogue
                } else {
                    RequiresReview
                },
            ),
        ),
        "fallbackToOlderReleases" => (
            "Older release fallback",
            kind(value, Value::is_boolean, RequiresReview),
        ),
        "filterReleaseTitlesByRegEx" => (
            "Release title or tag filter",
            match value.as_str() {
                Some("") => DefaultOrEmpty,
                Some(text) if compile_rule(text).is_ok() => RequiresReview,
                Some(_) => Unmapped,
                None => WrongType,
            },
        ),
        "appName" => (
            "Custom display name",
            kind(value, Value::is_string, WindowsAnalogue),
        ),
        "appAuthor" => (
            "Custom author label",
            kind(value, Value::is_string, WindowsAnalogue),
        ),
        "apkFilterRegEx" => (
            "APK filename filter",
            kind(value, Value::is_string, AndroidOnly),
        ),
        "invertAPKFilter" | "useVersionCodeAsOSVersion" => {
            ("Android APK or version-code rule", AndroidOnly)
        }
        "versionDetection" | "releaseDateAsVersion" | "versionExtractionRegEx" => {
            ("Version detection or extraction rule", RequiresReview)
        }
        "invertReleaseTitlesFilter" => (
            "Inverted release title filter",
            kind(value, Value::is_boolean, RequiresReview),
        ),
        "filterReleaseNotesByRegEx" | "invertReleaseNotesFilter" => {
            ("Release notes filter", RequiresReview)
        }
        "useLatestAssetDateAsReleaseDate" => (
            "Asset date as release date",
            kind(value, Value::is_boolean, Unmapped),
        ),
        "verifyLatestTag" | "sortMethodChoice" | "includeDrafts" => {
            ("Publisher release selection rule", RequiresReview)
        }
        key if credential_field(key) => ("Credential or request header field", Redacted),
        _ => return None,
    };
    Some(Entry {
        field: field.0,
        disposition: field.1,
    })
}

fn kind(value: &Value, type_ok: fn(&Value) -> bool, status: Disposition) -> Disposition {
    if type_ok(value) {
        status
    } else {
        Disposition::WrongType
    }
}

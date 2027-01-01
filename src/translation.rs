//! Import/backup translation. Share tracked sources, never attach credentials
//! or bind another PC's local installed identity without a new user's choice.
use crate::{
    Forge, Repo, Tracked,
    html_source::{LinkRules, Rules},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

const LIMIT: u64 = 2 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct Backup {
    #[serde(rename = "obtainiumWindowsNative")]
    schema: u32,
    apps: Vec<Tracked>,
}

pub struct ImportPlan {
    pub add: Vec<Tracked>,
    pub duplicates: usize,
    pub unsupported: usize,
    pub foreign: bool,
    pub local_links_stripped: usize,
    pub labels_adjusted: usize,
}

/// An Android web page source: chosen by override, or an unrecognized address
/// that carries the page source's link settings.
fn is_page_source(row: &Value, options: &Value, url: &str) -> bool {
    match row["overrideSource"].as_str() {
        Some(source) => source == "HTML",
        None => options.get("intermediateLink").is_some() && Repo::parse(url).is_err(),
    }
}

/// Upstream's page settings as stored link rules. `None` when a setting cannot
/// be honored: extra request headers may carry credentials and are not kept.
fn page_rules(options: &Value) -> Option<Rules> {
    let on = |value: &Value| value.as_bool() == Some(true) || value == "true";
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |key: &str| options[key].as_array().into_iter().flatten();
    let extra_header = list("requestHeader")
        .filter_map(|row| row["requestHeader"].as_str())
        .filter(|header| !header.trim().is_empty())
        .any(|header| {
            !header
                .split(':')
                .next()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case("user-agent"))
        });
    if extra_header {
        return None;
    }
    let links = |settings: &Value| LinkRules {
        filter: text(&settings["customLinkFilterRegex"]),
        filter_by_text: on(&settings["filterByLinkText"]),
        match_outside_anchors: on(&settings["matchLinksOutsideATags"]),
        skip_sort: on(&settings["skipSort"]),
        reverse_sort: on(&settings["reverseSort"]),
        sort_by_last_segment: on(&settings["sortByLastLinkSegment"]),
        by_architecture: on(&settings["autoLinkFilterByArch"]),
    };
    let direct_file = on(&options["directAPKLink"]);
    // Upstream's order: an explicit choice, then the date switch, then a rule.
    let version_source = match options["versionSource"].as_str() {
        Some(source @ ("releaseDate" | "regex" | "apk" | "pseudo")) => source,
        _ if on(&options["releaseDateAsVersion"]) => "releaseDate",
        _ => "regex",
    };
    let version_rule = if version_source == "regex" && !direct_file {
        text(&options["versionExtractionRegEx"]).trim().to_owned()
    } else {
        String::new()
    };
    Some(Rules {
        direct_file,
        steps: list("intermediateLink")
            .map(links)
            .filter(|step| !step.filter.is_empty())
            .collect(),
        links: links(options),
        package_filter: text(&options["apkFilterRegEx"]),
        invert_package_filter: on(&options["invertAPKFilter"]),
        match_group: text(&options["matchGroupToUse"]),
        version_from_page: on(&options["versionExtractWholePage"]),
        version_rule,
        date_rule: text(&options["releaseDateRegEx"]),
        date_group: text(&options["releaseDateMatchGroup"]),
        date_format: text(&options["releaseDateDateFormat"]),
        version_is_date: version_source == "releaseDate" && !direct_file,
        ..Default::default()
    })
}

fn foreign_item(row: &Value, desktop_preview: bool) -> Option<(Tracked, bool)> {
    let url = row["url"].as_str()?;
    let fallback = Value::Null;
    let options = match row["additionalSettings"].as_str() {
        Some(text) => serde_json::from_str::<Value>(text).unwrap_or(fallback),
        None => row["additionalSettings"].clone(),
    };
    let page = is_page_source(row, &options, url);
    let (repo, rules) = if page {
        let repo = Repo::parse(&format!("html:{}", url.trim())).ok()?;
        (repo, Some(Box::new(page_rules(&options)?)))
    } else {
        (Repo::parse(url).ok()?, None)
    };
    let tag = |key: &str| {
        if !desktop_preview {
            return None;
        }
        let value = row[key].as_str()?;
        safe_tag(value).then(|| value.into())
    };
    let categories = row["categories"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            row["category"]
                .as_str()
                .map(str::to_owned)
                .into_iter()
                .collect()
        });
    let chosen = |override_key: &str, base: &str| {
        options[override_key]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| row[base].as_str())
            .unwrap_or_default()
    };
    // A page has no release titles, so a title rule would hide everything.
    let release_filter: String = options["filterReleaseTitlesByRegEx"]
        .as_str()
        .filter(|_| !page)
        .unwrap_or_default()
        .into();
    // Without a filter the switch does nothing, so it is not carried over.
    let invert_release_filter = !release_filter.is_empty()
        && options["invertReleaseTitlesFilter"]
            .as_bool()
            .unwrap_or(false);
    // Upstream reads this only for GitHub and the forges built on it.
    let notes_filter: String = matches!(
        repo.forge(),
        Forge::GitHub | Forge::Codeberg | Forge::Forgejo
    )
    .then(|| options["filterReleaseNotesByRegEx"].as_str())
    .flatten()
    .unwrap_or_default()
    .into();
    let invert_notes_filter = !notes_filter.is_empty()
        && options["invertReleaseNotesFilter"]
            .as_bool()
            .unwrap_or(false);
    let malformed_categories = match &row["categories"] {
        Value::Array(values) => values.iter().any(|value| !value.is_string()),
        Value::Null => !row["category"].is_null() && !row["category"].is_string(),
        _ => true,
    };
    let (labels, adjusted) = crate::organization::AppLabels::import(
        chosen("appName", "name"),
        chosen("appAuthor", "author"),
        categories,
    );
    Some((
        Tracked {
            repo,
            // Android's installedVersion is neither a Windows association nor
            // necessarily the publisher's tag. Never map it to a Windows baseline.
            recorded_tag: tag("recordedVersion"),
            skipped_tag: tag("skippedVersion"),
            installed: None,
            track_only: options["trackOnly"].as_bool().unwrap_or(false),
            exclude_from_background: row["disabled"].as_bool().unwrap_or(false),
            pinned: row["pinned"].as_bool().unwrap_or(false),
            labels,
            options: crate::release_options::ReleaseOptions {
                page_rules: rules,
                include_prereleases: options["includePrereleases"].as_bool().unwrap_or(false),
                track_tags: false,
                include_zip: desktop_preview && options["windowsZip"].as_bool().unwrap_or(false),
                fallback_to_older_release: options["fallbackToOlderReleases"]
                    .as_bool()
                    .unwrap_or(false),
                release_filter,
                invert_release_filter,
                notes_filter,
                invert_notes_filter,
                package_filter: if desktop_preview && !page {
                    options["apkFilterRegEx"]
                        .as_str()
                        .unwrap_or_default()
                        .into()
                } else {
                    String::new()
                },
            },
        },
        adjusted || malformed_categories,
    ))
}

fn safe_tag(tag: &str) -> bool {
    !tag.trim().is_empty()
        && tag.len() <= 255
        && !tag.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub fn plan(bytes: &[u8], existing: &[Tracked]) -> Result<ImportPlan, String> {
    if bytes.len() as u64 > LIMIT {
        return Err("This backup is larger than 2 MiB.".into());
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| "This backup is not valid JSON.")?;
    let array = raw
        .as_array()
        .or_else(|| raw["apps"].as_array())
        .ok_or("This backup has no app list.")?;
    let native = raw.get("obtainiumWindowsNative").and_then(Value::as_u64);
    if native.is_some_and(|v| v != 1) {
        return Err("This Native backup was written in another format version.".into());
    }
    let desktop_preview = raw["obtainiumWindows"] == 1;
    let mut plan = ImportPlan {
        add: vec![],
        duplicates: 0,
        unsupported: 0,
        foreign: native.is_none(),
        local_links_stripped: 0,
        labels_adjusted: 0,
    };
    let mut seen = existing
        .iter()
        .map(|a| a.repo.key())
        .collect::<HashSet<_>>();
    for row in array {
        let item = if native.is_some() {
            serde_json::from_value::<Tracked>(row.clone())
                .ok()
                .map(|item| (item, false))
        } else {
            foreign_item(row, desktop_preview)
        };
        let Some((mut item, adjusted)) = item.filter(|(item, _)| {
            Repo::parse(&item.repo.key()).ok().as_ref() == Some(&item.repo)
                && item.options.validate().is_ok()
                && item.labels.valid()
                && [item.recorded_tag.as_deref(), item.skipped_tag.as_deref()]
                    .into_iter()
                    .flatten()
                    .all(safe_tag)
        }) else {
            plan.unsupported += 1;
            continue;
        };
        if !seen.insert(item.repo.key()) {
            plan.duplicates += 1;
            continue;
        }
        if matches!(
            item.repo.forge(),
            crate::Forge::Jenkins | crate::Forge::Appcast
        ) {
            item.exclude_from_background = true;
        }
        if item.installed.take().is_some() {
            plan.local_links_stripped += 1;
        }
        plan.labels_adjusted += usize::from(adjusted);
        plan.add.push(item);
    }
    Ok(plan)
}

pub fn read(path: &Path, existing: &[Tracked]) -> Result<ImportPlan, String> {
    let file = File::open(path).map_err(|_| "Could not open the selected backup.")?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the selected backup.")?;
    plan(&bytes, existing)
}

pub fn write(path: &Path, apps: &[Tracked]) -> Result<(), String> {
    let mut portable = apps.to_vec();
    for item in &mut portable {
        item.installed = None;
    }
    let data = serde_json::to_vec_pretty(&Backup {
        schema: 1,
        apps: portable,
    })
    .map_err(|_| "Could not encode the backup.")?;
    if data.len() as u64 > LIMIT {
        return Err("The backup is larger than 2 MiB.".into());
    }
    let folder = path
        .parent()
        .ok_or("No valid backup folder was selected.")?;
    // Use a new sibling file, never truncate another file or a stale temp link.
    let temp = (0..64)
        .find_map(|n| {
            let p = folder.join(format!(".obtainium.backup.{}.{n}.tmp", std::process::id()));
            let file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&p)
                .ok()?;
            Some((p, file))
        })
        .ok_or("Could not create a new backup file.")?;
    let (scratch, mut file) = temp;
    let write = (|| {
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&scratch, path)
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&scratch);
    }
    write.map_err(|_| "Could not save the selected backup file.".into())
}

use crate::Release;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default)]
pub struct ReleaseOptions {
    pub include_prereleases: bool,
    pub track_tags: bool,
    pub include_zip: bool,
    pub fallback_to_older_release: bool,
    pub release_filter: String,
    /// Skip releases whose title matches `release_filter` instead of keeping them.
    pub invert_release_filter: bool,
    /// Upstream `filterReleaseNotesByRegEx`, matched against the release text.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes_filter: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub invert_notes_filter: bool,
    pub package_filter: String,
    /// Link rules for a publisher page source; other sources ignore them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_rules: Option<Box<crate::html_source::Rules>>,
}

pub(crate) fn compile_rule(text: &str) -> Result<Option<Regex>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > 300 || text.chars().any(char::is_control) {
        return Err(
            "Filters are limited to 300 bytes and cannot include control characters.".into(),
        );
    }
    RegexBuilder::new(text)
        .size_limit(512 * 1024)
        .dfa_size_limit(512 * 1024)
        .build()
        .map(Some)
        .map_err(|_| "Invalid or too complex regular expression.".into())
}

impl ReleaseOptions {
    pub fn validate(&self) -> Result<(), String> {
        compile_rule(&self.release_filter)?;
        compile_rule(&self.notes_filter)?;
        compile_rule(&self.package_filter)?;
        if let Some(rules) = &self.page_rules {
            rules.validate()?;
        }
        Ok(())
    }
}

/// An inverted rule looks at one name, as the pinned upstream does: the title,
/// or the tag when the title is blank. A kept rule also accepts a matching tag.
pub(crate) fn title_passes(rule: &Regex, invert: bool, label: &str, tag: &str) -> bool {
    let name = label.trim();
    rule.is_match(if name.is_empty() { tag.trim() } else { name }) != invert
}

// Candidates are already ordered by the forge. An empty package list does not
// move to an older release unless the user turns fallback on for this source.
pub(crate) fn choose_release(
    candidates: impl IntoIterator<Item = (String, Release)>,
    options: &ReleaseOptions,
) -> Result<Release, String> {
    choose_candidate(
        candidates
            .into_iter()
            .map(|(label, release)| (label, release, ())),
        options,
    )
    .map(|(release, ())| release)
}

pub(crate) fn choose_candidate<T>(
    candidates: impl IntoIterator<Item = (String, Release, T)>,
    options: &ReleaseOptions,
) -> Result<(Release, T), String> {
    let title = compile_rule(&options.release_filter)?;
    let notes = compile_rule(&options.notes_filter)?;
    let filename = compile_rule(&options.package_filter)?;
    let mut first = None;
    for (label, mut release, metadata) in candidates {
        if title.as_ref().is_some_and(|rule| {
            !title_passes(rule, options.invert_release_filter, &label, &release.tag)
        }) {
            continue;
        }
        if notes
            .as_ref()
            .is_some_and(|rule| rule.is_match(release.notes.trim()) == options.invert_notes_filter)
        {
            continue;
        }
        release.assets.retain(|asset| {
            (options.include_zip || !asset.name.to_ascii_lowercase().ends_with(".zip"))
                && filename
                    .as_ref()
                    .is_none_or(|rule| rule.is_match(&asset.name))
        });
        if !options.fallback_to_older_release || !release.assets.is_empty() {
            return Ok((release, metadata));
        }
        if first.is_none() {
            first = Some((release, metadata));
        }
    }
    first.ok_or_else(|| "No published release matched these source options.".into())
}

#[test]
fn an_inverted_title_rule_excludes_matches_and_an_empty_rule_excludes_nothing() {
    let release = |tag: &str| Release {
        tag: tag.into(),
        published: String::new(),
        assets: Vec::new(),
        notes: String::new(),
    };
    let rows = || {
        [
            ("Nightly build".to_owned(), release("v3")),
            ("  ".to_owned(), release("nightly-2")),
            // Only the title counts when it has one.
            ("Stable".to_owned(), release("nightly-named-tag")),
        ]
    };
    let mut options = ReleaseOptions {
        release_filter: "[Nn]ightly".into(),
        invert_release_filter: true,
        ..Default::default()
    };
    let chosen = |options: &ReleaseOptions| choose_release(rows(), options).unwrap().tag;
    assert_eq!(chosen(&options), "nightly-named-tag");
    // The same text is matched either way, so a tag behind a title never counts.
    options.invert_release_filter = false;
    assert_eq!(chosen(&options), "v3");
    options.release_filter = "named-tag".into();
    assert!(choose_release(rows(), &options).is_err());
    options.invert_release_filter = true;
    options.release_filter.clear();
    assert_eq!(chosen(&options), "v3");
}

#[test]
fn common_perl_classes_are_accepted_in_filters() {
    for rule in [r"^v\d+\.\d+$", r"\w+-setup\s?x64", r"\bstable\b"] {
        assert!(compile_rule(rule).is_ok(), "{rule}");
    }
}

#[test]
fn a_notes_rule_keeps_or_excludes_by_release_text() {
    let rows = || {
        ["  Security fix \n", "New feature"].map(|notes| {
            let release = Release {
                tag: notes.trim().into(),
                published: String::new(),
                assets: Vec::new(),
                notes: notes.into(),
            };
            (String::new(), release)
        })
    };
    let mut options = ReleaseOptions {
        notes_filter: "fix$".into(),
        ..Default::default()
    };
    let chosen = |options: &ReleaseOptions| choose_release(rows(), options).unwrap().tag;
    assert_eq!(chosen(&options), "Security fix");
    options.invert_notes_filter = true;
    assert_eq!(chosen(&options), "New feature");
    options.notes_filter.clear();
    assert_eq!(chosen(&options), "Security fix");
    options.notes_filter = "(".into();
    assert!(options.validate().is_err());
}

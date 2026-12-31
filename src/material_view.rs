//! Read-only view of checked updater state for the offline Material QA shell.
//! It returns display text only: no URL, downloadable asset, review token,
//! updater command, filesystem handle, or authority to act.
pub mod foreground;
pub mod library;

use crate::{
    Forge, Tracked,
    age_preferences::Preferences,
    compat::{Device, PackageAction, package_action, recommend},
    foreground_release::{ForegroundRelease, View},
    release_age::AgeStatus,
    release_binding::Reply,
};
use chrono::NaiveDate;
use std::{sync::Arc, time::SystemTime};

const MAX_VISIBLE_PACKAGES: usize = 2;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Primary {
    /// Display only. An actual action would need the existing exact review.
    Candidate,
    ReviewOnly,
    Off,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PackageLabel {
    pub filename: String,
    pub architecture: &'static str,
    pub assessment: &'static str,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct AppCard {
    pub name: String,
    pub source: &'static str,
    pub latest: String,
    pub recorded: String,
    pub release_date: String,
    pub notes: String,
    pub packages: Vec<PackageLabel>,
    pub more_packages: usize,
    pub primary: Primary,
}

fn source_label(forge: Forge) -> &'static str {
    match forge {
        Forge::GitHub => "GitHub",
        Forge::GitLab => "GitLab",
        Forge::Codeberg => "Codeberg",
        Forge::SourceForge => "SourceForge",
        Forge::Jenkins => "Jenkins",
        Forge::SourceHut => "SourceHut",
        Forge::Appcast => "Publisher appcast",
        Forge::Gimp => "GIMP publisher site",
        Forge::Vlc => "VideoLAN publisher site",
        Forge::Krita => "Krita publisher site",
        Forge::Blender => "Blender publisher site",
        Forge::Html => "Publisher page",
        Forge::Itch => "itch.io",
        Forge::SelfGitLab => "Self-hosted GitLab",
        Forge::Forgejo => "Self-hosted Forgejo",
    }
}

fn text(value: &str, limit: usize) -> String {
    let mut chars = value.chars().filter(|c| {
        !c.is_control() && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    });
    let mut output: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        output.push('…');
    }
    output
}

fn release_date(date: &str) -> String {
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .map_or_else(
            || "Not reported".into(),
            |day| day.format("%b %-d, %Y").to_string(),
        )
}

pub fn inspect(
    item: &Tracked,
    reply: Option<&Reply<ForegroundRelease>>,
    device: &Device,
    age_profile: Option<&Arc<Preferences>>,
    now: SystemTime,
) -> AppCard {
    let forge = item.repo.forge();
    let name = if item.labels.name.is_empty() {
        item.repo.display_title()
    } else {
        item.labels.name.clone()
    };
    let mut card = AppCard {
        name: text(&name, 100),
        source: source_label(forge),
        latest: "Latest: Not checked".into(),
        recorded: format!(
            "Recorded version: {}",
            text(item.recorded_tag.as_deref().unwrap_or("Not recorded"), 96)
        ),
        release_date: "Release date: Not reported".into(),
        notes: "Check this source to see release details.".into(),
        packages: Vec::new(),
        more_packages: 0,
        primary: Primary::Off,
    };
    let Some(reply) = reply else {
        return card;
    };
    let checked = match reply.for_source(item) {
        Some(Ok(result)) => result,
        Some(Err(_)) => {
            card.latest = "Latest: Check unsuccessful".into();
            card.notes = "Could not check this source. Check again for current details.".into();
            return card;
        }
        None => {
            card.latest = "Latest: Check again".into();
            card.notes = "This result does not match the current source and rules.".into();
            return card;
        }
    };
    let (release, age) = match checked.view(item, age_profile, now) {
        View::Ready(release, age) => (release, age),
        View::Held { title, message } => {
            card.latest = text(&title, 140);
            card.notes = message.into();
            return card;
        }
    };
    let tag_label = if item.options.track_tags {
        "Selected tag"
    } else if item.options.fallback_to_older_release || !item.options.release_filter.is_empty() {
        "Selected release"
    } else {
        "Latest"
    };
    card.latest = format!("{tag_label}: {}", text(&release.tag, 96));
    card.release_date = format!("Release date: {}", release_date(&release.published));
    if release.license.is_none() {
        card.notes = "FOSS license evidence is unverified. Package actions are off.".into();
        return card;
    }
    if item.track_only || item.options.track_tags {
        card.notes = "Tracking only. Package actions are off.".into();
        return card;
    }
    if item.skipped_tag.as_ref() == Some(&release.tag) {
        card.notes = "This release is skipped. Package actions are off.".into();
        return card;
    }
    if age == AgeStatus::PublicationTimeUnknown {
        card.notes = "Publication time is unknown. Package actions are off.".into();
        return card;
    }
    card.notes = release
        .notes
        .lines()
        .find(|line| !line.trim().is_empty())
        .map_or_else(
            || "No release notes reported.".into(),
            |line| text(line.trim(), 100),
        );
    if release.assets.is_empty() {
        return card;
    }
    let candidate = recommend(&release.assets, device).filter(|&index| {
        matches!(
            package_action(forge, &release.assets[index], device),
            PackageAction::Install(_)
        )
    });
    card.primary = if candidate.is_some() {
        Primary::Candidate
    } else {
        Primary::ReviewOnly
    };
    card.more_packages = release.assets.len().saturating_sub(MAX_VISIBLE_PACKAGES);
    card.packages = candidate
        .into_iter()
        .chain((0..release.assets.len()).filter(|&i| Some(i) != candidate))
        .take(MAX_VISIBLE_PACKAGES)
        .map(|i| &release.assets[i])
        .map(|asset| PackageLabel {
            filename: text(&asset.name, 132),
            architecture: asset.architecture(),
            assessment: package_action(forge, asset, device).label(),
        })
        .collect();
    card
}

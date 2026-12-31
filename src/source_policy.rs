//! Evidence for FOSS project scope is independent of installer provenance,
//! download integrity, architecture and Windows policy. Unknown is not proof
//! that a project is proprietary; it is a reason to withhold package actions.
use crate::{
    Forge, Release, Repo, latest_with_options, release_options::ReleaseOptions, request_json,
    secure_url,
};
use serde::Deserialize;
use std::ops::Deref;
use url::Url;

#[derive(Debug, Eq, PartialEq)]
pub struct LicenseEvidence {
    pub id: String,
    pub reference: Url,
}

#[derive(Debug)]
pub struct CheckedRelease {
    release: Release,
    pub license: Option<LicenseEvidence>,
}

impl Deref for CheckedRelease {
    type Target = Release;
    fn deref(&self) -> &Release {
        &self.release
    }
}

fn known(id: &str, reference: &str) -> Option<LicenseEvidence> {
    Some(LicenseEvidence {
        id: id.into(),
        reference: Url::parse(reference).ok()?,
    })
}

pub fn project_profile(repo: &Repo, tag: &str) -> Option<LicenseEvidence> {
    match repo.forge() {
        Forge::Gimp => known("GNU GPL", "https://www.gimp.org/about/"),
        Forge::Vlc => known("GPL-2.0-or-later", "https://github.com/videolan/vlc"),
        Forge::Blender => known("GPL-3.0-or-later", crate::blender::LICENSE),
        Forge::Krita => known("GPL-3.0-only", crate::krita::KDE_PAGE),
        Forge::SourceForge
            if repo.project() == "projects/keepass"
                && tag.strip_prefix("2.").is_some_and(|s| {
                    !s.is_empty()
                        && s.split('.')
                            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                }) =>
        {
            known(
                "GPL-2.0-or-later",
                "https://keepass.info/help/v2/license.html",
            )
        }
        _ => None,
    }
}

#[derive(Deserialize)]
struct GitHubLicense {
    path: String,
    html_url: String,
    license: Option<Spdx>,
}

#[derive(Deserialize)]
struct Spdx {
    spdx_id: Option<String>,
}

// Common approved software licenses that GitHub's recognizer reports. Unlisted,
// custom, compound and inconclusive results still need upstream evidence.
pub(crate) fn supported_id(id: &str) -> bool {
    matches!(
        id,
        "MIT"
            | "Apache-2.0"
            | "ISC"
            | "BSD-2-Clause"
            | "BSD-3-Clause"
            | "GPL-2.0"
            | "GPL-3.0"
            | "GPL-2.0-only"
            | "GPL-2.0-or-later"
            | "GPL-3.0-only"
            | "GPL-3.0-or-later"
            | "LGPL-2.1"
            | "LGPL-3.0"
            | "LGPL-2.1-only"
            | "LGPL-2.1-or-later"
            | "LGPL-3.0-only"
            | "LGPL-3.0-or-later"
            | "AGPL-3.0"
            | "AGPL-3.0-only"
            | "AGPL-3.0-or-later"
            | "MPL-2.0"
            | "EPL-1.0"
            | "EPL-2.0"
            | "Zlib"
            | "BSL-1.0"
            | "Unlicense"
            | "0BSD"
            | "EUPL-1.2"
    )
}

fn tag_parts(tag: &str) -> Option<impl Iterator<Item = &str>> {
    let parts = tag.split('/');
    (crate::forges::valid_tag(tag) && parts.clone().all(crate::repo_component)).then_some(parts)
}

pub fn github_license_query(repo: &Repo, tag: &str) -> Option<Url> {
    if repo.forge() != Forge::GitHub || tag_parts(tag).is_none() {
        return None;
    }
    let mut url = Url::parse(&format!(
        "https://api.github.com/repos/{}/license",
        repo.project()
    ))
    .ok()?;
    url.query_pairs_mut()
        .append_pair("ref", &format!("refs/tags/{tag}"));
    Some(url)
}

pub fn decode_github_license(repo: &Repo, tag: &str, bytes: &[u8]) -> Option<LicenseEvidence> {
    github_license_query(repo, tag)?;
    let raw: GitHubLicense = serde_json::from_slice(bytes).ok()?;
    let id = raw.license?.spdx_id?;
    if !supported_id(&id) {
        return None;
    }
    let reference = Url::parse(&raw.html_url).ok()?;
    if !secure_url(&reference)
        || reference.host_str() != Some("github.com")
        || reference.query().is_some()
        || reference.fragment().is_some()
    {
        return None;
    }
    let path: Vec<_> = reference.path_segments()?.collect();
    let (owner, name) = path.first().zip(path.get(1))?;
    if !repo.matches(owner, name) || path.get(2..5) != Some(&["blob", "refs", "tags"]) {
        return None;
    }
    let tag = tag_parts(tag)?.collect::<Vec<_>>();
    if path.get(5..5 + tag.len()) != Some(tag.as_slice()) {
        return None;
    }
    let file = path.get(5 + tag.len()..)?;
    if file.len() != 1 || file[0] != raw.path || !crate::repo_component(file[0]) {
        return None;
    }
    Some(LicenseEvidence { id, reference })
}

/// No I/O fixture entry point. This helper is not included in production builds.
#[cfg(feature = "qa-fixtures")]
#[doc(hidden)]
pub fn checked_github_fixture(
    repo: &Repo,
    metadata: &[u8],
    license: &[u8],
) -> Result<CheckedRelease, String> {
    let release = crate::decode(repo, metadata)?;
    let license = decode_github_license(repo, &release.tag, license);
    Ok(CheckedRelease { release, license })
}

pub fn latest_checked(repo: &Repo, options: &ReleaseOptions) -> Result<CheckedRelease, String> {
    let release = latest_with_options(repo, options)?;
    let license = project_profile(repo, &release.tag).or_else(|| {
        if matches!(repo.forge(), Forge::GitLab | Forge::Codeberg) {
            return crate::forge_license::at_tag(repo, &release.tag);
        }
        let url = github_license_query(repo, &release.tag)?;
        let bytes = request_json(url.as_str(), "GitHub license metadata").ok()?;
        decode_github_license(repo, &release.tag, &bytes)
    });
    crate::file_history::note(repo, &release);
    Ok(with_license(release, license))
}

fn with_license(mut release: Release, license: Option<LicenseEvidence>) -> CheckedRelease {
    let status = match license.as_ref() {
        Some(license) => format!("Project license evidence: {}\n{}\nThe license does not verify every binary or bundled component.", license.id, license.reference),
        None => "No recognized upstream license evidence for this release. Only release metadata is shown; package actions are off. A public repository, a free download, or an unknown license is not FOSS evidence.".into(),
    };
    release.notes = if release.notes.is_empty() {
        status
    } else {
        format!("{status}\n\n{}", release.notes)
    };
    CheckedRelease { release, license }
}

/// An injected metadata read. The runner calls only release metadata and the
/// exact selected tag's license; it cannot fetch an asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubMetadata {
    LatestRelease,
    FirstReleasePage,
    ExactTagLicense(String),
}

#[derive(Debug)]
pub enum AgeChecked {
    OrdinaryAdapterRequired,
    AgeUnsupported,
    Deferred {
        tag: String,
        review_after: chrono::DateTime<chrono::FixedOffset>,
    },
    MetadataOnly {
        tag: String,
        reason: crate::release_age::ReviewOnly,
    },
    LicenseUnverified {
        tag: String,
        published: String,
        notes: String,
        age: crate::release_age::AgeStatus,
    },
    Checked {
        checked: CheckedRelease,
        age: crate::release_age::AgeStatus,
    },
}

/// Exercise the release/age/license seams without writing preferences or
/// invoking the live transport. A Checked result is still not an install action.
pub fn github_checked_with_input(
    app: &crate::Tracked,
    prefs: &crate::age_preferences::Preferences,
    now: std::time::SystemTime,
    mut fetch: impl FnMut(GitHubMetadata) -> Result<Vec<u8>, String>,
) -> Result<AgeChecked, String> {
    use crate::{
        age_preferences::Resolution,
        release_age::{AgeStatus, ReviewOnly, Selection},
    };
    use chrono::DateTime;
    const MAX_BODY: usize = 4 * 1024 * 1024;
    let mut metadata = |request| -> Result<Vec<u8>, String> {
        let bytes = fetch(request)?;
        if bytes.len() > MAX_BODY {
            return Err("The GitHub metadata response is too large.".into());
        }
        Ok(bytes)
    };
    let repo = &app.repo;
    let options = &app.options;
    options.validate()?;
    let goes_to_list = crate::github_uses_list(options);
    let selection = match prefs.resolve(app)? {
        Resolution::Unsupported(_) => return Ok(AgeChecked::AgeUnsupported),
        Resolution::Off if repo.forge() != Forge::GitHub || options.track_tags => {
            return Ok(AgeChecked::OrdinaryAdapterRequired);
        }
        Resolution::Off => {
            let release = if goes_to_list {
                crate::decode_github_list(
                    repo,
                    &metadata(GitHubMetadata::FirstReleasePage)?,
                    options,
                )?
            } else {
                let raw: crate::ApiRelease =
                    serde_json::from_slice(&metadata(GitHubMetadata::LatestRelease)?)
                        .map_err(|_| "GitHub returned unexpected latest release data.")?;
                crate::release_options::choose_release(
                    crate::github_candidate(repo, raw, false),
                    options,
                )?
            };
            Selection::Available {
                release,
                age: AgeStatus::Off,
                age_displaced: false,
            }
        }
        Resolution::GitHubRelease(minimum) if goes_to_list => crate::decode_github_list_with_age(
            repo,
            &metadata(GitHubMetadata::FirstReleasePage)?,
            options,
            minimum,
            now,
        )?,
        Resolution::GitHubRelease(minimum) => {
            let raw: crate::ApiRelease =
                serde_json::from_slice(&metadata(GitHubMetadata::LatestRelease)?)
                    .map_err(|_| "GitHub returned unexpected latest release data.")?;
            let age = minimum.at(raw.published_at.as_deref(), now);
            if !matches!(age, AgeStatus::Deferred { .. }) {
                let release = crate::release_options::choose_release(
                    crate::github_candidate(repo, raw, false),
                    options,
                )?;
                Selection::Available {
                    release,
                    age,
                    age_displaced: false,
                }
            } else {
                if raw.draft || raw.prerelease || !crate::forges::valid_tag(&raw.tag_name) {
                    return Err(
                        "GitHub's latest release was not a valid published stable release.".into(),
                    );
                }
                let date = raw
                    .published_at
                    .as_deref()
                    .and_then(|v| DateTime::parse_from_rfc3339(v).ok());
                let rows = crate::parse_github_list(&metadata(GitHubMetadata::FirstReleasePage)?)?;
                let mut alternative = vec![];
                let mut observed_latest_in_list = false;
                for row in rows {
                    if row.tag_name == raw.tag_name {
                        if observed_latest_in_list || row != raw {
                            return Err(
                                "GitHub's latest release changed during the check. Try again."
                                    .into(),
                            );
                        }
                        observed_latest_in_list = true;
                        continue;
                    }
                    // First-page order is not proof of publication history. An
                    // alternative to the designated latest must be demonstrably older.
                    if row
                        .published_at
                        .as_deref()
                        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                        .zip(date)
                        .is_some_and(|(other, latest)| other < latest)
                    {
                        alternative.push(row);
                    }
                }
                let lineage = std::iter::once(raw).chain(alternative).collect();
                crate::choose_github_raw_with_age(repo, lineage, options, minimum, now)?
            }
        }
    };
    match selection {
        Selection::Deferred { tag, review_after } => Ok(AgeChecked::Deferred { tag, review_after }),
        Selection::Available {
            release,
            age,
            age_displaced,
        } => {
            let reason = if app.track_only {
                Some(ReviewOnly::TrackingOnly)
            } else if age != AgeStatus::Off && app.skipped_tag.as_deref() == Some(&release.tag) {
                Some(ReviewOnly::SkippedTag)
            } else if age_displaced {
                Some(ReviewOnly::AgeFallback)
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok(AgeChecked::MetadataOnly {
                    tag: release.tag,
                    reason,
                });
            }
            let license = github_license_query(repo, &release.tag).and_then(|_| {
                let bytes = metadata(GitHubMetadata::ExactTagLicense(release.tag.clone())).ok()?;
                decode_github_license(repo, &release.tag, &bytes)
            });
            if license.is_none() {
                return Ok(AgeChecked::LicenseUnverified {
                    tag: release.tag,
                    published: release.published,
                    notes: release.notes,
                    age,
                });
            }
            crate::file_history::note(repo, &release);
            Ok(AgeChecked::Checked {
                checked: with_license(release, license),
                age,
            })
        }
    }
}

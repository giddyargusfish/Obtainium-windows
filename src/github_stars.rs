//! A GitHub user's public starred repositories, ported from
//! `lib/app_sources/githubstars.dart` as an explicit, unauthenticated list to
//! choose from. Nothing is added, and no screen calls this yet. A repository
//! license shown here is not license evidence for a release.
use crate::{
    Repo,
    github_metadata::{Failure, HEADERS, Response, Wait, read_response, reported_wait},
    source_policy::supported_id,
};
use serde::Deserialize;
use std::{collections::HashSet, io::Read};

const PAGE: usize = 100;
/// Unauthenticated callers get 60 requests an hour, shared with update checks.
pub const MAX_PAGES: usize = 10;
const MAX_DESCRIPTION: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Star {
    pub repo: Repo,
    pub description: String,
    /// The repository's license, when it is one this app recognizes.
    pub license: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stars {
    pub repos: Vec<Star>,
    /// Rows that did not name a usable public repository.
    pub skipped: usize,
    /// False when the page limit or a later failure cut the list short.
    pub complete: bool,
    /// GitHub asked not to be called again before this.
    pub hold: Option<Wait>,
    pub failure: Option<Failure>,
}

#[derive(Deserialize)]
struct Row {
    full_name: String,
    private: bool,
    description: Option<String>,
    license: Option<License>,
}

#[derive(Deserialize)]
struct License {
    spdx_id: Option<String>,
}

fn user_name(input: &str) -> Result<&str, Failure> {
    let name = input.trim();
    let shaped = !name.is_empty()
        && name.len() <= 39
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    shaped.then_some(name).ok_or(Failure::InvalidTarget)
}

fn star(value: serde_json::Value) -> Option<Star> {
    let row: Row = serde_json::from_value(value).ok()?;
    let (owner, name) = row.full_name.split_once('/')?;
    if row.private || !crate::repo_component(owner) || !crate::repo_component(name) {
        return None;
    }
    let repo = Repo::parse(&row.full_name).ok()?;
    if !repo.project().eq_ignore_ascii_case(&row.full_name) {
        return None;
    }
    Some(Star {
        repo,
        description: (row.description.unwrap_or_default().chars())
            .filter(|c| {
                !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(MAX_DESCRIPTION)
            .collect(),
        license: (row.license.and_then(|license| license.spdx_id)).filter(|id| supported_id(id)),
    })
}

/// Read pages until a short one, a rate limit, a failure or the page limit.
/// Only a first-page failure is an error; later ones keep what was read.
pub fn list<R: Read>(
    user: &str,
    epoch: Option<u64>,
    mut send: impl FnMut(ureq::http::Request<()>) -> Result<Response<R>, Failure>,
) -> Result<Stars, Failure> {
    let user = user_name(user)?;
    let mut stars = Stars {
        repos: Vec::new(),
        skipped: 0,
        complete: false,
        hold: None,
        failure: None,
    };
    let mut seen = HashSet::new();
    for page in 1..=MAX_PAGES {
        let mut request = ureq::http::Request::get(format!(
            "https://api.github.com/users/{user}/starred?per_page={PAGE}&page={page}"
        ));
        for (name, value) in HEADERS {
            request = request.header(name, value);
        }
        let read = (request.body(()).map_err(|_| Failure::InvalidTarget))
            .and_then(&mut send)
            .and_then(|response| {
                stars.hold = reported_wait(response.status, &response.headers, epoch);
                read_response(response, epoch)
            })
            .and_then(|bytes| {
                serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)
                    .map_err(|_| Failure::BodyRead)
            });
        let rows = match read {
            Ok(rows) => rows,
            Err(failure) if page == 1 => return Err(failure),
            Err(failure) => {
                stars.failure = Some(failure);
                break;
            }
        };
        let full = rows.len() >= PAGE;
        for row in rows.into_iter().take(PAGE) {
            match star(row) {
                Some(found) if seen.insert(found.repo.key()) => stars.repos.push(found),
                Some(_) => {}
                None => stars.skipped += 1,
            }
        }
        if !full {
            stars.complete = true;
            break;
        }
        if stars.hold.is_some() {
            break;
        }
    }
    Ok(stars)
}

/// For an explicit import command only.
pub fn list_public(user: &str) -> Result<Stars, Failure> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|now| now.as_secs());
    let agent = ureq::Agent::new_with_config(crate::metadata_config(true));
    list(user, now, |request| {
        let response = agent.run(request).map_err(|_| Failure::Unreachable)?;
        Ok(Response {
            status: response.status().as_u16(),
            headers: response.headers().clone(),
            body: response.into_body().into_reader(),
        })
    })
}

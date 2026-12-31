//! Public GitHub repository discovery only. A repository license in search
//! is not license evidence for a selected release or permission to install.
use crate::{
    Repo,
    github_metadata::{Failure, HEADERS, Response, Wait, read_response, reported_wait},
    source_policy::supported_id,
};
use serde::Deserialize;
use std::{collections::HashSet, io::Read};
use url::Url;

const PAGE: usize = 30;
const MAX_TERMS: usize = 8;
const MAX_QUERY: usize = 120;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query(String);
impl Query {
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        let input = input.trim();
        let terms: Vec<_> = input.split_whitespace().take(MAX_TERMS + 1).collect();
        if input.is_empty()
            || input.len() > MAX_QUERY
            || terms.len() > MAX_TERMS
            || terms.iter().any(|word| {
                matches!(word.to_ascii_uppercase().as_str(), "AND" | "OR" | "NOT")
                    || !word.chars().next().is_some_and(char::is_alphanumeric)
                    || !word
                        .chars()
                        .all(|c| c.is_alphanumeric() || "-_.".contains(c))
            })
        {
            return Err(
                "Enter a project name or plain search words, not a URL or search operator.",
            );
        }
        Ok(Self(terms.join(" ")))
    }

    pub fn terms(&self) -> &str {
        &self.0
    }

    pub fn http_get(&self) -> Result<ureq::http::Request<()>, Failure> {
        let mut url = Url::parse("https://api.github.com/search/repositories")
            .map_err(|_| Failure::InvalidTarget)?;
        url.query_pairs_mut()
            .append_pair(
                "q",
                &format!("{} in:name,description is:public archived:false", self.0),
            )
            .append_pair("per_page", &PAGE.to_string());
        let mut request = ureq::http::Request::get(url.as_str());
        for (name, value) in HEADERS {
            request = request.header(name, value);
        }
        request.body(()).map_err(|_| Failure::InvalidTarget)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    repo: Repo,
    repository_license: String,
}
impl Candidate {
    pub fn repo(&self) -> &Repo {
        &self.repo
    }
    pub fn repository_license(&self) -> &str {
        &self.repository_license
    }
    /// Stage only this canonical publisher repo. Do not reuse a response URL.
    pub fn repository_url(&self) -> String {
        format!("https://github.com/{}", self.repo.project())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Results {
    pub candidates: Vec<Candidate>,
    pub examined: usize,
    pub malformed: usize,
    pub total: u64,
    pub service_incomplete: bool,
}
impl Results {
    pub fn partial(&self) -> bool {
        self.service_incomplete || self.malformed != 0 || self.total > self.examined as u64
    }
}

#[derive(Deserialize)]
struct Feed {
    items: Vec<serde_json::Value>,
    total_count: u64,
    incomplete_results: bool,
}

#[derive(Deserialize)]
struct Row {
    full_name: String,
    html_url: String,
    private: bool,
    archived: bool,
    disabled: bool,
    fork: bool,
    mirror_url: Option<String>,
    visibility: Option<String>,
    license: Option<License>,
}
#[derive(Deserialize)]
struct License {
    spdx_id: Option<String>,
}

fn candidate(raw: Row) -> Option<Candidate> {
    let id = raw.license?.spdx_id?;
    if raw.private
        || raw.archived
        || raw.disabled
        || raw.fork
        || raw.mirror_url.is_some()
        || raw.visibility.as_ref().is_some_and(|v| v != "public")
        || !supported_id(&id)
    {
        return None;
    }
    let (owner, name) = raw.full_name.split_once('/')?;
    if !crate::repo_component(owner) || !crate::repo_component(name) {
        return None;
    }
    let repo = Repo::parse(&raw.full_name).ok()?;
    if !repo.project().eq_ignore_ascii_case(&raw.full_name) {
        return None;
    }
    let url = Url::parse(&raw.html_url).ok()?;
    if !crate::secure_url(&url)
        || url.host_str() != Some("github.com")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().eq_ignore_ascii_case(&format!("/{owner}/{name}"))
    {
        return None;
    }
    Some(Candidate {
        repo,
        repository_license: id,
    })
}

pub fn decode(bytes: &[u8]) -> Result<Results, &'static str> {
    const INVALID: &str = "GitHub returned unexpected repository search data.";
    if bytes.len() > MAX_RESPONSE {
        return Err("GitHub returned too much search data.");
    }
    let page: Feed = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let examined = page.items.len();
    if examined > PAGE || (examined as u64) > page.total_count {
        return Err(INVALID);
    }
    let mut keys = HashSet::new();
    let mut malformed = 0;
    let candidates = page
        .items
        .into_iter()
        .filter_map(|item| match serde_json::from_value(item) {
            Ok(row) => Some(row),
            Err(_) => {
                malformed += 1;
                None
            }
        })
        .filter_map(candidate)
        .filter(|c| keys.insert(c.repo().key()))
        .collect();
    if examined != 0 && malformed == examined {
        return Err("GitHub did not provide readable repository data on this search page.");
    }
    Ok(Results {
        candidates,
        examined,
        malformed,
        total: page.total_count,
        service_incomplete: page.incomplete_results,
    })
}

#[derive(Debug)]
pub enum SearchError {
    Transport(Failure),
    Response(&'static str),
}

pub struct SearchReply {
    pub outcome: Result<Results, SearchError>,
    /// The endpoint can exhaust its search quota even on a valid response.
    pub hold: Option<Wait>,
}

/// One explicit request with no redirects, pagination, download or retry.
/// The caller must enforce the separate GitHub search cooldown before a
/// subsequent network request. Tests supply a reader with authored JSON.
pub fn search_with_input<R: Read>(
    query: &Query,
    sampled_epoch: Option<u64>,
    send: impl FnOnce(ureq::http::Request<()>) -> Result<Response<R>, Failure>,
) -> SearchReply {
    let response = match query.http_get().and_then(send) {
        Ok(reply) => reply,
        Err(failure) => {
            return SearchReply {
                hold: match &failure {
                    Failure::RateLimited(wait) => Some(wait.clone()),
                    _ => None,
                },
                outcome: Err(SearchError::Transport(failure)),
            };
        }
    };
    let hold = reported_wait(response.status, &response.headers, sampled_epoch);
    let outcome = read_response(response, sampled_epoch)
        .map_err(SearchError::Transport)
        .and_then(|bytes| decode(&bytes).map_err(SearchError::Response));
    SearchReply { outcome, hold }
}

/// Used only by an explicitly chosen search command. Do not use this for
/// typing suggestions, background discovery, automatic retry, or paging.
pub fn search_public(query: &Query) -> SearchReply {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|now| now.as_secs());
    let agent = ureq::Agent::new_with_config(crate::metadata_config(true));
    search_with_input(query, now, |request| {
        let response = agent.run(request).map_err(|_| Failure::Unreachable)?;
        Ok(Response {
            status: response.status().as_u16(),
            headers: response.headers().clone(),
            body: response.into_body().into_reader(),
        })
    })
}

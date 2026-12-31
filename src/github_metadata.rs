//! Unauthenticated, public GitHub metadata only. This seam is not called by
//! normal application checks. The request planner cannot represent an asset,
//! arbitrary URL, credential, write, or page beyond the first release page.
use crate::{
    Forge, Repo, Tracked,
    age_preferences::Preferences,
    source_policy::{AgeChecked, GitHubMetadata, github_checked_with_input, github_license_query},
};
use std::{
    fmt,
    io::Read,
    time::{SystemTime, UNIX_EPOCH},
};
use ureq::http::HeaderMap;
use url::Url;

const MAX_BODY: u64 = 4 * 1024 * 1024;
const MIN_RATE_DELAY: u64 = 60;
pub(crate) const HEADERS: [(&str, &str); 3] = [
    ("User-Agent", "Obtainium-Windows/0.1"),
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    url: Url,
}

impl Request {
    pub fn plan(repo: &Repo, metadata: &GitHubMetadata) -> Result<Self, Failure> {
        if repo.forge() != Forge::GitHub || Repo::parse(&repo.key()).ok().as_ref() != Some(repo) {
            return Err(Failure::InvalidTarget);
        }
        let url = match metadata {
            GitHubMetadata::LatestRelease => Url::parse(&repo.api_url()).ok(),
            GitHubMetadata::FirstReleasePage => Url::parse(&format!(
                "https://api.github.com/repos/{}/releases?per_page=30",
                repo.project()
            ))
            .ok(),
            GitHubMetadata::ExactTagLicense(tag) => github_license_query(repo, tag),
        }
        .ok_or(Failure::InvalidTarget)?;
        if !crate::secure_url(&url)
            || url.host_str() != Some("api.github.com")
            || url.fragment().is_some()
        {
            return Err(Failure::InvalidTarget);
        }
        Ok(Self { url })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// A new GET for each exact metadata operation, with no cookies, auth
    /// token or request body in the plan. No external URL can reach this path.
    pub fn http_get(&self) -> Result<ureq::http::Request<()>, Failure> {
        let mut get = ureq::http::Request::get(self.url().as_str());
        for (name, value) in HEADERS {
            get = get.header(name, value);
        }
        get.body(()).map_err(|_| Failure::InvalidTarget)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// At least this many seconds from the observed response. A later runner
    /// still needs opt-in, fresh guards, its own backoff and a new check.
    AtLeast(u64),
    /// Header data was ambiguous, invalid or based on an unverifiable clock.
    /// Do not fall back to a shorter automatic delay.
    ManualReview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    InvalidTarget,
    CheckHeld,
    Unreachable,
    Redirect,
    Denied,
    Missing,
    RateLimited(Wait),
    Http(u16),
    BodyRead,
    TooLarge,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CheckHeld => f.write_str("The check is no longer authorized to request metadata."),
            Self::InvalidTarget => f.write_str("This request did not identify exact public GitHub metadata."),
            Self::Unreachable => f.write_str("Could not reach GitHub over HTTPS."),
            Self::Redirect => f.write_str("GitHub redirected the metadata request. Verify the publisher's current repository URL."),
            Self::Denied => f.write_str("GitHub denied this public metadata request."),
            Self::Missing => f.write_str("GitHub did not find the requested public metadata."),
            Self::RateLimited(_) => f.write_str("GitHub rate-limited this metadata check."),
            Self::Http(code) => write!(f, "GitHub returned HTTP {code}."),
            Self::BodyRead => f.write_str("Could not read GitHub metadata."),
            Self::TooLarge => f.write_str("The GitHub metadata response is too large."),
        }
    }
}

fn unsigned_header(headers: &HeaderMap, name: &'static str) -> Result<Option<u64>, ()> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let value = value.to_str().map_err(|_| ())?.trim();
    if values.next().is_some() || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    value.parse().map(Some).map_err(|_| ())
}

fn rate_wait(headers: &HeaderMap, now: Option<u64>) -> Wait {
    let duration = (|| {
        let supplied = unsigned_header(headers, "retry-after")?;
        let remaining = unsigned_header(headers, "x-ratelimit-remaining")?;
        let reset_delay = if remaining == Some(0) {
            let reset = unsigned_header(headers, "x-ratelimit-reset")?.ok_or(())?;
            let elapsed = reset.checked_sub(now.ok_or(())?).ok_or(())?;
            // If a reported reset lands exactly on this second, wait at least
            // one second rather than treating the old response as permission.
            Some(elapsed.max(1))
        } else {
            None
        };
        Ok::<_, ()>(
            supplied
                .into_iter()
                .chain(reset_delay)
                .max()
                .unwrap_or(MIN_RATE_DELAY)
                .max(1),
        )
    })();
    duration.map_or(Wait::ManualReview, Wait::AtLeast)
}

pub(crate) fn reported_wait(status: u16, headers: &HeaderMap, epoch: Option<u64>) -> Option<Wait> {
    let primary = unsigned_header(headers, "x-ratelimit-remaining");
    match status {
        200 if primary.is_err() => Some(Wait::ManualReview),
        200 if primary == Ok(Some(0)) => Some(rate_wait(headers, epoch)),
        429 => Some(rate_wait(headers, epoch)),
        403 if primary == Ok(Some(0)) || headers.contains_key("retry-after") => {
            Some(rate_wait(headers, epoch))
        }
        _ => None,
    }
}

pub struct Response<R> {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: R,
}

/// Read at most the existing metadata limit plus one byte to detect overflow.
/// For a failed response, do not read its external body, use it for control
/// flow, follow a redirect, or retry. Rate-limit headers on this authenticated
/// HTTPS origin can affect only the next permitted check time.
pub fn read_response(response: Response<impl Read>, now: Option<u64>) -> Result<Vec<u8>, Failure> {
    let status = response.status;
    let headers = &response.headers;
    if status != 200 {
        return Err(match reported_wait(status, headers, now) {
            Some(wait) => Failure::RateLimited(wait),
            None => match status {
                301..=399 => Failure::Redirect,
                401 | 403 => Failure::Denied,
                404 => Failure::Missing,
                code => Failure::Http(code),
            },
        });
    }
    let mut bytes = Vec::new();
    response
        .body
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::BodyRead)?;
    if bytes.len() as u64 > MAX_BODY {
        return Err(Failure::TooLarge);
    }
    Ok(bytes)
}

#[derive(Debug)]
pub enum CheckFailure {
    Transport(Failure),
    Selection(String),
}

/// Bind an entire check to its tracked repository. Preserve transport holds
/// even when the selection runner can otherwise return unverified-license
/// metadata. A definitive missing license remains a non-actionable result.
pub fn check_with_input<R: Read>(
    app: &Tracked,
    policy: &Preferences,
    now: SystemTime,
    mut send: impl FnMut(&Request) -> Result<Response<R>, Failure>,
) -> Result<AgeChecked, CheckFailure> {
    let mut failure = None;
    let mut quota = None;
    let epoch = now
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|time| time.as_secs());
    let result = github_checked_with_input(app, policy, now, |metadata| {
        let license = matches!(metadata, GitHubMetadata::ExactTagLicense(_));
        let data = (|| {
            if let Some(wait) = quota.take() {
                return Err(Failure::RateLimited(wait));
            }
            let request = Request::plan(&app.repo, &metadata)?;
            let response = send(&request)?;
            // The last request may have succeeded but spent the remaining
            // quota. Hold any follow-on list/license request without sending it.
            if response.status == 200 {
                quota = reported_wait(response.status, &response.headers, epoch);
            }
            read_response(response, epoch)
        })();
        data.map_err(|why| {
            let detail = why.to_string();
            if !license || why != Failure::Missing {
                failure = Some(why);
            }
            detail
        })
    });
    match failure {
        Some(why) => Err(CheckFailure::Transport(why)),
        None => result.map_err(CheckFailure::Selection),
    }
}

/// Send one planned GET with platform TLS, without redirects or credentials.
pub fn send_public(request: &Request) -> Result<Response<Box<dyn Read>>, Failure> {
    let agent = ureq::Agent::new_with_config(crate::metadata_config(true));
    let response = agent
        .run(request.http_get()?)
        .map_err(|_| Failure::Unreachable)?;
    Ok(Response {
        status: response.status().as_u16(),
        headers: response.headers().clone(),
        body: Box::new(response.into_body().into_reader()),
    })
}

/// Ready for a future opted-in caller. No current app path calls this function.
pub fn check_public(
    app: &Tracked,
    policy: &Preferences,
    now: SystemTime,
) -> Result<AgeChecked, CheckFailure> {
    check_with_input(app, policy, now, send_public)
}

#[cfg(test)]
mod tests {
    #[test]
    fn live_builder_keeps_platform_tls_and_does_not_follow_redirects() {
        let config = crate::metadata_config(true);
        assert!(config.https_only());
        assert_eq!(config.max_redirects(), 0);
        assert!(!config.http_status_as_error());
        assert_eq!(
            config.tls_config().provider(),
            ureq::tls::TlsProvider::NativeTls
        );
        assert!(matches!(
            config.tls_config().root_certs(),
            ureq::tls::RootCerts::PlatformVerifier
        ));
    }
}

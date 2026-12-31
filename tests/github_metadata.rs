use obtainium_windows::{
    Repo, Tracked,
    age_preferences::Preferences,
    github_metadata::{
        CheckFailure, Failure, Request, Response, Wait, check_with_input, read_response,
    },
    source_policy::{AgeChecked, GitHubMetadata},
};
use serde_json::json;
use std::{
    io::{Read, repeat},
    time::{Duration, UNIX_EPOCH},
};
use ureq::http::{HeaderMap, HeaderValue};

#[test]
fn plans_only_three_bound_public_metadata_requests() {
    let repo = Repo::parse("qa/fixture").unwrap();
    let fixtures = [
        (
            GitHubMetadata::LatestRelease,
            "/repos/qa/fixture/releases/latest",
            None,
        ),
        (
            GitHubMetadata::FirstReleasePage,
            "/repos/qa/fixture/releases",
            Some("per_page=30"),
        ),
        (
            GitHubMetadata::ExactTagLicense("series/v1".into()),
            "/repos/qa/fixture/license",
            Some("ref=refs%2Ftags%2Fseries%2Fv1"),
        ),
    ];
    for (kind, path, query) in fixtures {
        let plan = Request::plan(&repo, &kind).unwrap();
        let url = plan.url();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("api.github.com"));
        assert_eq!(url.path(), path);
        assert_eq!(url.query(), query);
        assert!(url.fragment().is_none() && url.username().is_empty() && url.password().is_none());
        let get = plan.http_get().unwrap();
        assert_eq!(get.method(), ureq::http::Method::GET);
        assert_eq!(get.uri().to_string(), url.as_str());
        assert_eq!(get.headers().len(), 3);
        assert_eq!(get.headers()["user-agent"], "Obtainium-Windows/0.1");
        assert_eq!(get.headers()["accept"], "application/vnd.github+json");
        assert_eq!(get.headers()["x-github-api-version"], "2022-11-28");
        assert!(!get.headers().contains_key("authorization"));
        assert!(!get.headers().contains_key("cookie"));
    }
    for tag in [
        "../v1",
        "x//y",
        "v1?ref=main",
        "%2e%2e",
        "https://outside.invalid/ref",
    ] {
        assert_eq!(
            Request::plan(&repo, &GitHubMetadata::ExactTagLicense(tag.into())),
            Err(Failure::InvalidTarget)
        );
    }
    let codeberg = Repo::parse("https://codeberg.org/qa/fixture").unwrap();
    assert_eq!(
        Request::plan(&codeberg, &GitHubMetadata::LatestRelease),
        Err(Failure::InvalidTarget)
    );
}

struct NoRead;
impl Read for NoRead {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        panic!("failed-response body must not be read")
    }
}

fn headers(rows: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for &(key, value) in rows {
        headers.append(key, HeaderValue::from_static(value));
    }
    headers
}

#[test]
fn response_holds_do_not_read_error_bodies_or_follow_redirects() {
    let cases = [
        (
            302,
            headers(&[("location", "https://outside.invalid")]),
            Failure::Redirect,
        ),
        (403, headers(&[]), Failure::Denied),
        (404, headers(&[]), Failure::Missing),
        (503, headers(&[]), Failure::Http(503)),
        (429, headers(&[]), Failure::RateLimited(Wait::AtLeast(60))),
        (
            403,
            headers(&[("retry-after", "120")]),
            Failure::RateLimited(Wait::AtLeast(120)),
        ),
        (
            403,
            headers(&[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1600"),
                ("retry-after", "30"),
            ]),
            Failure::RateLimited(Wait::AtLeast(600)),
        ),
        (
            429,
            headers(&[("retry-after", "120"), ("retry-after", "10")]),
            Failure::RateLimited(Wait::ManualReview),
        ),
        (
            403,
            headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "900")]),
            Failure::RateLimited(Wait::ManualReview),
        ),
    ];
    for (status, headers, expected) in cases {
        assert_eq!(
            read_response(
                Response {
                    status,
                    headers,
                    body: NoRead
                },
                Some(1000)
            ),
            Err(expected)
        );
    }
    assert_eq!(
        read_response(
            Response {
                status: 200,
                headers: HeaderMap::new(),
                body: repeat(b' ').take(4 * 1024 * 1024)
            },
            Some(1000)
        )
        .unwrap()
        .len(),
        4 * 1024 * 1024
    );
    assert_eq!(
        read_response(
            Response {
                status: 200,
                headers: HeaderMap::new(),
                body: repeat(b' ')
            },
            Some(1000)
        ),
        Err(Failure::TooLarge)
    );
}

fn app() -> Tracked {
    serde_json::from_value(
        json!({"repo": Repo::parse("qa/fixture").unwrap(), "recorded_tag": "baseline"}),
    )
    .unwrap()
}

fn data(
    status: u16,
    headers: HeaderMap,
    body: serde_json::Value,
) -> Response<std::io::Cursor<Vec<u8>>> {
    Response {
        status,
        headers,
        body: std::io::Cursor::new(serde_json::to_vec(&body).unwrap()),
    }
}

fn selection() -> serde_json::Value {
    json!({"tag_name": "series/v1", "name": "Fixture", "published_at": "2026-09-20T18:00:00Z", "draft": false, "prerelease": false, "assets": []})
}

#[test]
fn complete_check_keeps_exact_tag_and_transport_holds_independent() {
    let app = app();
    let now = UNIX_EPOCH
        + Duration::from_secs(
            chrono::DateTime::parse_from_rfc3339("2026-09-25T18:00:00Z")
                .unwrap()
                .timestamp() as u64,
        );
    let mut policy = Preferences::default();
    policy.set_default(1).unwrap();
    for status in [200, 404, 429] {
        let mut sent = 0;
        let result = check_with_input(&app, &policy, now, |request| {
            sent += 1;
            match sent {
                1 => {
                    assert!(request.url().path().ends_with("/releases/latest"));
                    Ok(data(200, headers(&[]), selection()))
                }
                2 => {
                    assert!(request.url().path().ends_with("/license"));
                    assert_eq!(
                        request.url().query_pairs().next().unwrap().1,
                        "refs/tags/series/v1"
                    );
                    Ok(data(
                        status,
                        headers(&[]),
                        json!({"path":"LICENSE", "html_url":"https://github.com/qa/fixture/blob/refs/tags/series/v1/LICENSE", "license":{"spdx_id":"MIT"}}),
                    ))
                }
                _ => panic!("must not retry"),
            }
        });
        assert_eq!(sent, 2);
        match status {
            200 => assert!(
                matches!(result, Ok(AgeChecked::Checked { checked, .. }) if checked.tag == "series/v1" && checked.license.is_some())
            ),
            404 => assert!(matches!(result, Ok(AgeChecked::LicenseUnverified { .. }))),
            _ => assert!(matches!(
                result,
                Err(CheckFailure::Transport(Failure::RateLimited(
                    Wait::AtLeast(60)
                )))
            )),
        }
    }
    let mut sent = 0;
    let hold = check_with_input(&app, &policy, now, |request| {
        sent += 1;
        assert!(request.url().path().ends_with("/releases/latest"));
        Ok(data(
            200,
            headers(&[("x-ratelimit-remaining", "0")]),
            selection(),
        ))
    });
    assert_eq!(sent, 1);
    assert!(matches!(
        hold,
        Err(CheckFailure::Transport(Failure::RateLimited(
            Wait::ManualReview
        )))
    ));
}

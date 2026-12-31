use obtainium_windows::{
    github_metadata::{Failure, Response, Wait},
    github_stars::{MAX_PAGES, list},
};
use serde_json::{Value, json};
use std::io::Cursor;
use ureq::http::{HeaderMap, HeaderValue};

type Reply = Result<Response<Cursor<Vec<u8>>>, Failure>;

fn reply(status: u16, fields: &[(&'static str, &'static str)], body: &Value) -> Reply {
    let mut headers = HeaderMap::new();
    for &(name, value) in fields {
        headers.append(name, HeaderValue::from_static(value));
    }
    Ok(Response {
        status,
        headers,
        body: Cursor::new(serde_json::to_vec(body).unwrap()),
    })
}

fn full_page(page: usize) -> Value {
    (0..100)
        .map(|n| json!({"full_name": format!("owner/p{page}-{n}"), "private": false}))
        .collect()
}

#[test]
fn pages_until_a_short_one_and_keeps_only_usable_public_repositories() {
    let second = json!([
        {"full_name": "a/tool", "private": false, "description": "A\u{202e}\nB",
         "license": {"spdx_id": "MIT"}},
        {"full_name": "a/other", "private": false, "license": {"spdx_id": "NOASSERTION"}},
        {"full_name": "A/Tool", "private": false},
        {"full_name": "a/secret", "private": true},
        {"full_name": "../x", "private": false},
        7
    ]);
    let mut asked = Vec::new();
    let stars = list("Some-User", None, |request| {
        asked.push(request.uri().to_string());
        let body = if asked.len() == 1 {
            full_page(1)
        } else {
            second.clone()
        };
        reply(200, &[], &body)
    })
    .unwrap();
    assert_eq!(
        asked[1],
        "https://api.github.com/users/Some-User/starred?per_page=100&page=2"
    );
    assert!(stars.complete && stars.failure.is_none());
    assert_eq!((stars.repos.len(), stars.skipped), (102, 3));
    assert_eq!(stars.repos[100].description, "AB");
    assert_eq!(stars.repos[100].license.as_deref(), Some("MIT"));
    assert_eq!(stars.repos[101].license, None);
}

#[test]
fn limits_and_later_failures_keep_a_partial_list() {
    let mut calls = 0;
    let stars = list("u", Some(0), |_| {
        calls += 1;
        reply(200, &[], &full_page(calls))
    })
    .unwrap();
    assert_eq!(calls, MAX_PAGES);
    assert!(!stars.complete);

    let mut calls = 0;
    let stars = list("u", Some(100), |_| {
        calls += 1;
        let spent = [("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "160")];
        reply(200, &spent, &full_page(calls))
    })
    .unwrap();
    assert_eq!((calls, stars.complete), (1, false));
    assert_eq!(stars.hold, Some(Wait::AtLeast(60)));

    let mut calls = 0;
    let stars = list("u", None, |_| {
        calls += 1;
        match calls {
            1 => reply(200, &[], &full_page(1)),
            _ => reply(500, &[], &json!([])),
        }
    })
    .unwrap();
    assert_eq!((stars.repos.len(), stars.complete), (100, false));
    assert_eq!(stars.failure, Some(Failure::Http(500)));

    let first = list("u", None, |_| reply(404, &[], &json!([])));
    assert_eq!(first, Err(Failure::Missing));
    for wrong in ["", "-a", "a/b", "a?x", "a b"] {
        let refused = list(wrong, None, |_| -> Reply { panic!("sent") });
        assert_eq!(refused, Err(Failure::InvalidTarget), "{wrong}");
    }
}

#[test]
#[ignore = "reads one public user's stars over the network"]
fn live_stars() {
    let stars = obtainium_windows::github_stars::list_public("octocat").unwrap();
    println!("{} {} {:?}", stars.repos.len(), stars.complete, stars.hold);
}

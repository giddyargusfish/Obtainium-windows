use obtainium_windows::{
    discovery::{Query, SearchError, decode, search_with_input},
    github_metadata::{Failure, Response, Wait},
};
use serde_json::{Value, json};
use std::io::Cursor;
use ureq::http::{HeaderMap, HeaderValue, Method};

#[test]
fn only_plain_terms_can_create_one_public_github_search_request() {
    let query = Query::parse("  Vector  editor-2 ").unwrap();
    assert_eq!(query.terms(), "Vector editor-2");
    let request = query.http_get().unwrap();
    assert_eq!(request.method(), Method::GET);
    assert_eq!(request.uri().host(), Some("api.github.com"));
    assert_eq!(request.uri().scheme_str(), Some("https"));
    assert_eq!(request.uri().path(), "/search/repositories");
    assert_eq!(request.headers().len(), 3);
    assert!(!request.headers().contains_key("authorization"));
    let url = url::Url::parse(&request.uri().to_string()).unwrap();
    assert_eq!(
        url.query_pairs().collect::<Vec<_>>(),
        [
            (
                "q".into(),
                "Vector editor-2 in:name,description is:public archived:false".into()
            ),
            ("per_page".into(), "30".into())
        ]
    );
    assert!(Query::parse("éditeur graphique").is_ok());
    for text in [
        "",
        "license:mit",
        "mine OR other",
        "exclude AND safe",
        "NOT local",
        "https://github.com/x/y",
        "../passwd",
        "-hidden",
        "a&per_page=100",
        "name\u{202e}spoof",
        "one two three four five six seven eight nine",
    ] {
        assert!(Query::parse(text).is_err(), "{text:?}");
    }
    assert!(Query::parse(&"X".repeat(121)).is_err());
}

fn row(name: &str, license: &str) -> Value {
    json!({"full_name":name,"html_url":format!("https://github.com/{name}"),"private":false,"fork":false,"archived":false,"disabled":false,"mirror_url":null,"visibility":"public","license":{"spdx_id":license}})
}

#[test]
fn results_filter_license_and_repository_identity_without_nearest_matches() {
    let good = row("Publisher/Fixture", "MIT");
    let other = row("Another/Fixture", "GPL-3.0-or-later");
    let mut victims = vec![];
    for (key, value) in [
        ("private", json!(true)),
        ("fork", json!(true)),
        ("archived", json!(true)),
        ("disabled", json!(true)),
        ("mirror_url", json!("https://other.invalid")),
        ("visibility", json!("internal")),
        ("license", Value::Null),
        (
            "html_url",
            json!("https://github.com.evil.invalid/Publisher/Victim"),
        ),
        (
            "html_url",
            json!("https://github.com/Publisher/Victim?query=spoof"),
        ),
        ("html_url", json!("https://github.com/Publisher/different")),
        (
            "html_url",
            json!("https://github.com/Publisher/Victim/releases"),
        ),
        (
            "html_url",
            json!("https://outside.invalid/Publisher/Victim"),
        ),
    ] {
        let mut victim = row("Publisher/Victim", "MIT");
        victim[key] = value;
        victims.push(victim);
    }
    victims.extend([
        row("Publisher/NonFoss", "NOASSERTION"),
        row("Publisher/Freeware", "Custom"),
        row("Group/Subgroup/Name", "MIT"),
        row("Publisher/Fixture.git", "MIT"),
        json!({}),
        good,
        row("publisher/fixture", "MIT"),
        other,
    ]);
    let count = victims.len();
    let bytes =
        serde_json::to_vec(&json!({"total_count":70,"incomplete_results":true,"items":victims}))
            .unwrap();
    let results = decode(&bytes).unwrap();
    assert!(results.partial());
    assert_eq!(results.examined, count);
    assert_eq!(results.candidates.len(), 2);
    let first = &results.candidates[0];
    assert_eq!(first.repo().key(), "publisher/fixture");
    assert_eq!(
        first.repository_url(),
        "https://github.com/publisher/fixture"
    );
    assert_eq!(first.repository_license(), "MIT");
    assert_eq!(
        results.candidates[1].repository_url(),
        "https://github.com/another/fixture"
    );
    assert!(
        decode(
            &serde_json::to_vec(
                &json!({"items":vec![json!(null);31], "total_count":99,"incomplete_results":false})
            )
            .unwrap()
        )
        .is_err()
    );
    assert!(decode(br#"{"total_count":0,"incomplete_results":false,"items":[null]}"#).is_err());
    assert!(decode(br#"{"items":[],"total_count":0}"#).is_err());
}

#[test]
fn one_discovery_reply_distinguishes_empty_partial_and_rate_limit() {
    let query = Query::parse("fixture").unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("120"));
    let rate = search_with_input(&query, Some(1000), |_| {
        Ok(Response {
            status: 429,
            headers,
            body: Cursor::new(Vec::<u8>::new()),
        })
    });
    assert_eq!(rate.hold, Some(Wait::AtLeast(120)));
    assert!(matches!(
        rate.outcome,
        Err(SearchError::Transport(Failure::RateLimited(_)))
    ));
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
    let success = search_with_input(&query, Some(1000), |_| {
        Ok(Response {
            status: 200,
            headers,
            body: Cursor::new(
                br#"{"total_count":0,"incomplete_results":false,"items":[]}"#.to_vec(),
            ),
        })
    });
    assert_eq!(success.hold, Some(Wait::ManualReview));
    let result = success.outcome.unwrap();
    assert!(result.candidates.is_empty() && !result.partial());
    let partial = decode(&serde_json::to_vec(&json!({"total_count":2,"incomplete_results":false,"items":[row("Unknown/Fixture", "NOASSERTION")]})).unwrap()).unwrap();
    assert!(partial.partial() && partial.candidates.is_empty());
    assert!(decode(br#"{"total_count":1,"incomplete_results":false,"items":[null]}"#).is_err());
}

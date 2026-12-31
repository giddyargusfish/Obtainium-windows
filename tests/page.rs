use obtainium_windows::{
    Forge, Repo,
    html_source::{self, Rules, resolve, resolve_direct},
    itch,
    page::{self, Reply, Request},
};
use ureq::http::{HeaderMap, HeaderValue};
use url::Url;

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn reply(status: u16, headers: &[(&'static str, &str)], body: &str) -> Result<Reply, String> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.append(*name, HeaderValue::from_str(value).unwrap());
    }
    Ok(Reply {
        status,
        headers: map,
        body: body.as_bytes().to_vec(),
    })
}

#[test]
fn redirects_stay_on_https_and_relative_links_use_the_last_address() {
    let mut send = |request: &Request| match request.url.as_str() {
        "https://tool.example/get" => reply(302, &[("location", "/new/")], ""),
        "https://tool.example/new/" => reply(200, &[], "<a href='tool.exe'>get</a>"),
        other => panic!("{other}"),
    };
    let start = url("https://tool.example/get");
    let found = resolve(&start, &Rules::default(), |at| page::read(at, &mut send)).unwrap();
    assert_eq!(
        found.asset.url.as_str(),
        "https://tool.example/new/tool.exe"
    );

    for location in ["http://tool.example/", "https://user@tool.example/"] {
        let mut calls = 0;
        let result = page::read(&start, &mut |_| {
            calls += 1;
            reply(301, &[("location", location)], "")
        });
        assert!(result.is_err() && calls == 1, "{location}");
    }
    let mut calls = 0;
    let looped = page::read(&start, &mut |_| {
        calls += 1;
        reply(307, &[("location", "/get")], "")
    });
    assert!(looped.unwrap_err().contains("too many"));
    assert_eq!(calls, 6);
    for status in [403, 404, 429, 500] {
        assert!(page::read(&start, &mut |_| reply(status, &[], "x")).is_err());
    }
}

#[test]
fn a_direct_file_is_followed_without_reading_it() {
    let start = url("https://tool.example/get/tool.msi");
    let mut send = |request: &Request| {
        assert!(request.head_only);
        if request.url == start {
            reply(302, &[("location", "https://cdn.example/1")], "")
        } else {
            reply(200, &[("etag", "\"v2\"")], "")
        }
    };
    let found = resolve_direct(&start, |at| page::etag(at, &mut send)).unwrap();
    assert_eq!(found.version, "\"v2\"");
    let missing = resolve_direct(&start, |at| page::etag(at, &mut |_| reply(404, &[], "")));
    assert!(missing.unwrap_err().contains("not found"));
}

const DOWNLOADS: &str = r#"<div class="upload"><a class="download_btn" data-upload_id="7">Download</a>
    <div class="upload_name"><strong class="name" title="tool.zip">tool.zip</strong>
    <span class="download_platforms"><span class="icon icon-windows8"></span></span></div></div>"#;

/// An authored itch.io that hides downloads behind its form.
fn itch_server(seen: &mut Vec<Request>, request: &Request) -> Result<Reply, String> {
    seen.push(request.clone());
    match request.url.as_str() {
        "https://maker.itch.io/tool" => reply(
            200,
            &[
                ("set-cookie", "itchio=a; Path=/; HttpOnly"),
                ("set-cookie", "b=2; Secure"),
            ],
            r#"<title>Tool by Maker</title><input name="csrf_token" value="t+k="/>"#,
        ),
        "https://maker.itch.io/tool/download_url" => reply(
            200,
            &[],
            r#"{"url":"https://maker.itch.io/tool/download/key"}"#,
        ),
        "https://maker.itch.io/tool/download/key" => reply(200, &[], DOWNLOADS),
        "https://maker.itch.io/tool/file/7?as_props=1&source=game_download" => {
            reply(200, &[], r#"{"url":"https://files.example/signed?k=1"}"#)
        }
        "https://files.example/signed?k=1" => reply(
            200,
            &[(
                "content-disposition",
                "attachment; filename=\"tool-1.2.zip\"",
            )],
            "",
        ),
        other => panic!("{other}"),
    }
}

fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    let found = request.headers.iter().find(|(n, _)| *n == name);
    found.map(|(_, value)| value.as_str())
}

#[test]
fn itch_downloads_are_listed_through_the_form_flow() {
    let home = itch::project("https://maker.itch.io/tool").unwrap();
    let mut seen = Vec::new();
    let listing = itch::fetch(&home, |request| itch_server(&mut seen, request)).unwrap();
    assert_eq!(listing.uploads[0].id, 7);
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[1].form.as_deref(), Some("csrf_token=t%2Bk%3D"));
    for request in &seen[1..] {
        assert_eq!(header(request, "Cookie"), Some("itchio=a; b=2"));
    }
}

#[test]
fn the_cookie_never_reaches_the_file_host() {
    let home = itch::project("https://maker.itch.io/tool").unwrap();
    let mut seen = Vec::new();
    let (address, name) = itch::file(&home, 7, |request| itch_server(&mut seen, request)).unwrap();
    assert_eq!(address.host_str(), Some("files.example"));
    assert_eq!(name.as_deref(), Some("tool-1.2.zip"));
    let last = seen.last().unwrap();
    assert!(last.head_only && last.headers.is_empty() && last.form.is_none());
    assert_eq!(
        header(&seen[1], "Referer"),
        Some("https://maker.itch.io/tool/download/7")
    );
}

#[test]
fn a_redirected_or_tokenless_store_page_stops_the_flow() {
    let home = itch::project("https://maker.itch.io/tool").unwrap();
    let mut calls = 0;
    let moved = itch::fetch(&home, |_| {
        calls += 1;
        reply(302, &[("location", "https://elsewhere.example/")], "")
    });
    assert!(moved.is_err() && calls == 1);
    let bare = itch::fetch(&home, |_| reply(200, &[], "<title>x</title>"));
    assert!(bare.unwrap_err().contains("token"));
}

#[test]
fn page_and_itch_sources_round_trip_and_stay_review_only() {
    for text in [
        "https://maker.itch.io/Tool",
        "maker.itch.io/tool",
        "html:https://tool.example/downloads/",
    ] {
        let repo = Repo::parse(text).unwrap();
        assert_eq!(Repo::parse(&repo.key()).unwrap(), repo, "{text}");
        assert!(!repo.forge().allows_installer());
        assert!(obtainium_windows::source_policy::project_profile(&repo, "1").is_none());
    }
    assert_eq!(
        Repo::parse("maker.itch.io/tool").unwrap().key(),
        "https://maker.itch.io/tool"
    );
    // A bare page address is still not guessed to be a source.
    for wrong in [
        "https://tool.example/downloads/",
        "html:http://tool.example/",
        "html:https://tool.example/?token=1",
    ] {
        assert!(Repo::parse(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn tracked_page_and_itch_sources_become_releases() {
    let page = Repo::parse("html:https://tool.example/dl/").unwrap();
    let found = html_source::release(&page, &Default::default(), |_| {
        reply(
            200,
            &[],
            "<a href='tool-2.exe'>2</a><a href='tool-1.exe'>1</a>",
        )
    })
    .unwrap();
    assert_eq!(found.assets[0].name, "tool-2.exe");
    assert_eq!(found.tag.len(), 16);

    let project = Repo::parse("maker.itch.io/tool").unwrap();
    assert_eq!(project.forge(), Forge::Itch);
    let mut seen = Vec::new();
    let options = obtainium_windows::release_options::ReleaseOptions {
        include_zip: true,
        ..Default::default()
    };
    let found = itch::release(&project, &options, |request| {
        itch_server(&mut seen, request)
    })
    .unwrap();
    assert_eq!(found.tag, "latest");
    assert_eq!(
        found.assets[0].url.as_str(),
        "https://maker.itch.io/tool/download/7"
    );
    let hidden = itch::release(&project, &Default::default(), |request| {
        itch_server(&mut seen, request)
    })
    .unwrap();
    assert!(hidden.assets.is_empty());
}

#[test]
#[ignore = "reads one public page over the network"]
fn live_page_read_over_platform_tls() {
    let start = url("https://www.7-zip.org/download.html");
    let found = resolve(&start, &Rules::default(), |at| {
        page::read(at, &mut page::send_public)
    })
    .unwrap();
    println!("{} {}", found.asset.name, found.asset.url);
}

#[test]
#[ignore = "reads one public itch.io page over the network"]
fn live_itch_listing() {
    let repo = Repo::parse("https://orama-interactive.itch.io/pixelorama").unwrap();
    let options = obtainium_windows::release_options::ReleaseOptions {
        include_zip: true,
        ..Default::default()
    };
    let found = itch::release(&repo, &options, page::send_public).unwrap();
    println!("{} {:?}", found.tag, found.assets);
}

#[test]
fn stored_page_rules_drive_the_check_and_survive_saving() {
    let repo = Repo::parse("html:https://tool.example/dl/").unwrap();
    let saved = r#"{"page_rules": {"steps": [{"filter": "/v\\d+/$"}],
        "version_rule": "tool-(\\d+)", "match_group": "1"}}"#;
    let options: obtainium_windows::release_options::ReleaseOptions =
        serde_json::from_str(saved).unwrap();
    options.validate().unwrap();
    let again = serde_json::to_string(&options).unwrap();
    assert_eq!(
        serde_json::from_str::<obtainium_windows::release_options::ReleaseOptions>(&again).unwrap(),
        options
    );
    // Sources without rules are saved exactly as before.
    assert!(
        !serde_json::to_string(&obtainium_windows::release_options::ReleaseOptions::default())
            .unwrap()
            .contains("page_rules")
    );

    let found = html_source::release(&repo, &options, |request| match request.url.path() {
        "/dl/" => reply(200, &[], "<a href='v9/'>9</a><a href='v10/'>10</a>"),
        "/dl/v10/" => reply(200, &[], "<a href='tool-10.exe'>get</a>"),
        other => panic!("{other}"),
    })
    .unwrap();
    assert_eq!((found.tag.as_str(), found.notes.as_str()), ("10", ""));

    let direct = Repo::parse("html:https://tool.example/get/tool.msi").unwrap();
    let mut options = obtainium_windows::release_options::ReleaseOptions {
        page_rules: Some(Box::new(Rules {
            direct_file: true,
            ..Default::default()
        })),
        ..Default::default()
    };
    let found = html_source::release(&direct, &options, |request| {
        assert!(request.head_only);
        reply(200, &[("etag", "\"7\"")], "")
    })
    .unwrap();
    assert_eq!(found.tag, "\"7\"");

    for broken in [
        Rules {
            version_rule: "(".into(),
            ..Default::default()
        },
        Rules {
            version_is_date: true,
            ..Default::default()
        },
        Rules {
            date_format: "QQQ".into(),
            ..Default::default()
        },
        Rules {
            steps: vec![Default::default(); 11],
            ..Default::default()
        },
    ] {
        options.page_rules = Some(Box::new(broken));
        assert!(options.validate().is_err());
        let refused = html_source::release(&direct, &options, |_| panic!("sent"));
        assert!(refused.is_err());
    }
}

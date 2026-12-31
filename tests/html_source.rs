use obtainium_windows::{
    compat::Architecture,
    html_source::{LinkRules, MAX_STEPS, Rules, links, resolve, resolve_direct},
};
use url::Url;

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

/// Serve authored pages by address; anything else is an error.
fn pages<'a>(
    list: &'a [(&'a str, &'a str)],
) -> impl FnMut(&Url) -> Result<(Url, String), String> + 'a {
    move |wanted| {
        list.iter()
            .find(|(address, _)| *address == wanted.as_str())
            .map(|(_, body)| (wanted.clone(), body.to_string()))
            .ok_or_else(|| format!("unexpected request {wanted}"))
    }
}

const HOME: &str = "https://tool.example/download/";

fn addresses(body: &str, rules: LinkRules) -> Vec<String> {
    let found = links(body, &url(HOME), &rules).unwrap();
    found.into_iter().map(|link| link.url).collect()
}

#[test]
fn digit_runs_sort_as_numbers_and_the_last_link_wins() {
    let body = r#"<a href="tool-10.0-setup.exe">new</a><a href="tool-9.1-setup.exe">old</a>
        <a href="tool.apk">phone</a><a href="notes.html">notes</a>"#;
    let found = resolve(&url(HOME), &Rules::default(), pages(&[(HOME, body)])).unwrap();
    assert_eq!(found.asset.name, "tool-10.0-setup.exe");
    assert!(found.pseudo && found.version.len() == 16);
    assert_eq!(addresses(body, LinkRules::default()).len(), 2);
    let reversed = LinkRules {
        reverse_sort: true,
        ..Default::default()
    };
    assert!(addresses(body, reversed)[1].ends_with("tool-9.1-setup.exe"));
    let page_order = LinkRules {
        skip_sort: true,
        ..Default::default()
    };
    assert!(addresses(body, page_order)[0].ends_with("tool-10.0-setup.exe"));
}

#[test]
fn intermediate_links_lead_to_the_version_folder() {
    let index = r#"<a href="/pub/1.9/">1.9</a><a href="/pub/1.10/">1.10</a>"#;
    let folder = r#"<a href="Tool%20Setup%201.10.2.msi">get</a>
        <a href="Tool%20Setup%201.10.2-arm64.msi">arm</a>"#;
    let rules = Rules {
        steps: vec![
            LinkRules::default(),
            LinkRules {
                filter: r"/pub/[\d.]+/$".into(),
                ..Default::default()
            },
        ],
        package_filter: "arm64".into(),
        invert_package_filter: true,
        version_rule: r"Setup (\d+)\.(\d+)\.(\d+)".into(),
        match_group: "$1.$2 build $3".into(),
        ..Default::default()
    };
    let served = [(HOME, index), ("https://tool.example/pub/1.10/", folder)];
    let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
    assert_eq!(found.asset.name, "Tool Setup 1.10.2.msi");
    assert_eq!(found.version, "1.10 build 2");
    assert!(!found.pseudo);
    assert_eq!(found.page.as_str(), "https://tool.example/pub/1.10/");
}

#[test]
fn versions_can_come_from_the_page_and_use_the_last_match() {
    let body = "<p>Version 1.0</p>\n<p>Version 2.5</p>\n<a href='tool.exe'>Get it</a>";
    let mut rules = Rules {
        version_rule: r"Version ([\d.]+)".into(),
        match_group: "1".into(),
        version_from_page: true,
        ..Default::default()
    };
    let served = [(HOME, body)];
    let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
    assert_eq!(found.version, "2.5");
    for group in ["2", "version"] {
        rules.match_group = group.into();
        assert!(resolve(&url(HOME), &rules, pages(&served)).is_err());
    }
    rules.match_group = r"\$1=$1".into();
    let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
    assert_eq!(found.version, "$1=2.5");
}

#[test]
fn custom_filters_can_read_link_text_and_text_outside_anchors() {
    let by_text = LinkRules {
        filter: "Windows".into(),
        filter_by_text: true,
        ..Default::default()
    };
    let body = r#"<a href="a.exe">Windows</a><a href="b.exe">Other</a>"#;
    assert_eq!(addresses(body, by_text), [format!("{HOME}a.exe")]);

    // With no anchors at all, JSON strings and then plain text are searched.
    let json = r#"{"files": [{"path": "/files/tool-2.exe"}]}"#;
    assert_eq!(
        addresses(json, LinkRules::default()),
        ["https://tool.example/files/tool-2.exe"]
    );
    let text = "Get (https://cdn.example/tool-3.exe).";
    assert_eq!(
        addresses(text, LinkRules::default()),
        ["https://cdn.example/tool-3.exe"]
    );

    // With anchors present, other places are read only on request.
    let body = r#"<a href="old-1.exe">old</a><button data-url="/new-2.exe">new</button>"#;
    assert_eq!(addresses(body, LinkRules::default()).len(), 1);
    let outside = LinkRules {
        match_outside_anchors: true,
        ..Default::default()
    };
    assert_eq!(addresses(body, outside).len(), 2);
}

#[test]
fn unsafe_winners_fail_instead_of_falling_back() {
    let fails =
        |body: &str, rules: &Rules| resolve(&url(HOME), rules, pages(&[(HOME, body)])).unwrap_err();
    let plain = Rules::default();
    let body = r#"<a href="https://tool.example/tool-1.exe">1</a>
        <a href="https://user@tool.example/tool-2.exe">2</a>"#;
    assert!(fails(body, &plain).contains("HTTPS"));
    let custom = Rules {
        links: LinkRules {
            filter: "get".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(fails(r#"<a href="/get?id=2">2</a>"#, &custom).contains("Windows package"));
    assert!(fails("<p>nothing</p>", &plain).contains("No package link"));

    let insecure = resolve(&url("http://tool.example/"), &plain, pages(&[]));
    assert!(insecure.unwrap_err().contains("HTTPS"));
    let redirected = resolve(&url(HOME), &plain, |_| {
        Ok((url("http://tool.example/"), String::new()))
    });
    assert!(redirected.unwrap_err().contains("redirected"));
    let step = LinkRules {
        filter: "next".into(),
        ..Default::default()
    };
    let endless = Rules {
        steps: vec![step; MAX_STEPS + 1],
        ..Default::default()
    };
    assert!(resolve(&url(HOME), &endless, pages(&[])).is_err());
}

#[test]
fn intermediate_links_can_follow_the_device_architecture() {
    let index = r#"<a href="/pub/x64/">x64</a><a href="/pub/arm64/">arm</a>
        <a href="/pub/x86/">x86</a>"#;
    let served = [
        (HOME, index),
        ("https://tool.example/pub/x64/", "<a href='a.exe'>a</a>"),
        ("https://tool.example/pub/arm64/", "<a href='b.exe'>b</a>"),
        ("https://tool.example/pub/x86/", "<a href='c.exe'>c</a>"),
    ];
    for (preferred, expected) in [
        (vec![Architecture::Arm64, Architecture::X64], "b.exe"),
        (vec![Architecture::X64], "a.exe"),
        // Nothing to go on: the ordinary last link.
        (vec![], "c.exe"),
    ] {
        let rules = Rules {
            steps: vec![LinkRules {
                filter: "/pub/".into(),
                by_architecture: true,
                ..Default::default()
            }],
            architectures: preferred,
            ..Default::default()
        };
        let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
        assert_eq!(found.asset.name, expected);
    }
}

#[test]
fn the_date_comes_from_the_chosen_link_block_before_the_page() {
    let body = r#"<p>Updated 2030-01-01</p>
        <ul><li>Tue. March 3rd, 2026 - 4:05pm <a href="tool-2.exe">two</a></li>
        <li>Mon. March 9th, 2026 - 1:00am <a href="tool-1.exe">one</a></li></ul>"#;
    let mut rules = Rules {
        date_rule: r"\w{3}\. \w+ \d+\w\w, \d{4} - [\d:]+[ap]m".into(),
        date_format: "EEE. MMMM d, yyyy - h:mma".into(),
        version_is_date: true,
        ..Default::default()
    };
    let served = [(HOME, body)];
    let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
    assert_eq!(found.released.as_deref(), Some("2026-03-03T16:05:00Z"));
    assert_eq!(found.version, "1772553900000000");
    assert!(found.pseudo);

    rules.date_rule = r"Updated ([\d-]+)".into();
    rules.date_group = "1".into();
    rules.date_format.clear();
    let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
    assert_eq!(found.released.as_deref(), Some("2030-01-01T00:00:00Z"));

    rules.date_rule = "never".into();
    assert!(resolve(&url(HOME), &rules, pages(&served)).is_err());
    rules.version_is_date = false;
    let found = resolve(&url(HOME), &rules, pages(&served)).unwrap();
    assert_eq!(found.released, None);
    rules.date_rule = "Updated".into();
    rules.date_format = "QQQ".into();
    assert!(resolve(&url(HOME), &rules, pages(&served)).is_err());
}

#[test]
fn direct_files_need_a_package_name_and_an_etag() {
    let file = url("https://tool.example/get/tool.msi");
    let head = |etag: Option<&'static str>| {
        move |wanted: &Url| Ok((wanted.clone(), etag.map(str::to_owned)))
    };
    let found = resolve_direct(&file, head(Some("\"abc\""))).unwrap();
    assert_eq!((found.version.as_str(), found.pseudo), ("\"abc\"", true));
    assert_eq!(found.asset.name, "tool.msi");
    for etag in [None, Some(" ")] {
        assert!(resolve_direct(&file, head(etag)).is_err());
    }
    let page = url("https://tool.example/get/latest");
    assert!(resolve_direct(&page, head(Some("a"))).is_err());
    let moved = resolve_direct(&file, |_| {
        Ok((url("http://tool.example/tool.msi"), Some("a".into())))
    });
    assert!(moved.is_err());
}

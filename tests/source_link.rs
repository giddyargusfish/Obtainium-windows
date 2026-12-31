use obtainium_windows::{
    Repo,
    source_link::{Error, review, startup},
};

#[test]
fn source_only_envelopes_canonicalize_without_changing_exact_identity() {
    let cases = [
        (
            "obtainium://add/https://github.com/Org/Tool",
            "https://github.com/org/tool/releases",
        ),
        (
            "obtainium://add/https%3A%2F%2Fgithub.com%2FOrg%2FTool%2Freleases",
            "https://github.com/org/tool/releases",
        ),
        (
            "obtainium://add/?url=https%3A%2F%2Fgithub.com%2FOrg%2FTool",
            "https://github.com/org/tool/releases",
        ),
        (
            "obtainium://add?url=https://codeberg.org/Org/Tool",
            "https://codeberg.org/org/tool/releases",
        ),
        (
            "obtainium://add/https://gitlab.com/Org/Sub/Tool/-/releases",
            "https://gitlab.com/org/sub/tool/-/releases",
        ),
        (
            "obtainium://add/https://sourceforge.net/projects/tool/files/testing%20releases/",
            "https://sourceforge.net/projects/tool/files/testing%20releases",
        ),
        (
            "obtainium://add?url=https%3A%2F%2Fsourceforge.net%2Fprojects%2Ftool%2Ffiles%2Ftesting%2520releases%2F",
            "https://sourceforge.net/projects/tool/files/testing%20releases",
        ),
        (
            "obtainium://add/https://www.gimp.org/downloads/",
            "https://www.gimp.org/downloads/",
        ),
        (
            "https://apps.obtainium.imranr.dev/redirect?r=obtainium%3A%2F%2Fadd%2Fhttps%3A%2F%2Fgithub.com%2FOrg%2FTool",
            "https://github.com/org/tool/releases",
        ),
    ];
    for (raw, canonical) in cases {
        let preview = review(raw)
            .unwrap()
            .unwrap_or_else(|error| panic!("{raw}: {error}"));
        assert_eq!(preview.canonical(), canonical, "{raw}");
        assert_eq!(&Repo::parse(canonical).unwrap(), preview.repo());
    }
    assert!(review("https://github.com/Org/Tool").is_none());
    assert!(review("https://apps.obtainium.imranr.dev.evil.invalid/redirect?r=obtainium://add/https://github.com/Org/Tool").is_none());
}

#[test]
fn untrusted_actions_and_ambiguous_envelopes_never_stage_a_source() {
    for raw in [
        "obtainium://apps/%5B%7B%22url%22%3A%22https%3A%2F%2Fgithub.com%2Fa%2Fb%22%7D%5D",
        "obtainium://app/%7B%22url%22%3A%22https%3A%2F%2Fgithub.com%2Fa%2Fb%22%7D",
        "obtainium://open?id=org.fixture",
        "obtainium://refresh",
        "obtainium://download/fixture",
        "https://apps.obtainium.imranr.dev/redirect?r=obtainium://app/%7B%22url%22%3A%22https%3A%2F%2Fgithub.com%2Fa%2Fb%22%7D",
    ] {
        assert_eq!(review(raw), Some(Err(Error::UnsupportedAction)), "{raw}");
    }
    for raw in [
        "obtainium://add/?url=https://github.com/Org/Tool&url=https://github.com/Other/Tool",
        "obtainium://add/https://github.com/Org/Tool?url=https://github.com/Other/Tool",
        "obtainium://add/?url=https://github.com/Org/Tool#fragment",
        "obtainium://add/?url=https://github.com/Org/Tool%0A",
        "obtainium://add/?url=https://github.com/Org/Tool%FF",
        "obtainium://add/?url=https://github.com/Org/Tool%",
        "obtainium://add/?url=https://github.com/Org/Tool+Other",
        "obtainium://add/?url=https://github.com:443/Org/Tool",
        "obtainium://add/https://token@github.com/Org/Tool",
        "obtainium://add/https://github.com/wrong/%2e%2e/target/tool",
        "obtainium://add/https://github.com/Org//Tool",
        "obtainium://add/https://github.com/Org%2FTool/releases",
        "obtainium://add/https://github.com/Org/Tool/releases/download/v2/file.exe",
        "obtainium://add/https://gitlab.com/Org/Tool/-/releases/v3/file.zip",
        "obtainium://add/https://sourceforge.net/projects/tool/files/My%20Tool%2Emsi",
        "obtainium://add/https://sourceforge.net/projects/tool/files/file/download",
        "obtainium://add/https://%67ithub.com/Org/Tool",
        "obtainium://add/https://localhost/updates.xml",
        "obtainium://add/appcast:https://org.github.io/feed.xml",
        "obtainium://add/https%253A%252F%252Fgithub.com%252FOrg%252FTool",
        "https://apps.obtainium.imranr.dev/redirect?r=obtainium://add/https://github.com/Org/Tool&r=ignored",
    ] {
        assert!(review(raw).unwrap().is_err(), "{raw}");
    }
    assert!(
        review(&format!(
            "obtainium://add/https://github.com/Org/{}",
            "x".repeat(4000)
        ))
        .unwrap()
        .is_err()
    );
    assert_eq!(startup(None), Err(Error::Invalid));
    assert_eq!(
        startup(Some("https://github.com/Org/Tool")),
        Err(Error::Invalid)
    );
}

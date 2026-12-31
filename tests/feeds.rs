use obtainium_windows::{
    Repo,
    feeds::{decode_jenkins, decode_sourceforge},
    release_options::ReleaseOptions,
};
use serde_json::json;

#[test]
fn sourceforge_preserves_folder_and_requires_a_clear_release_version() {
    let repo = Repo::parse("https://sourceforge.net/projects/Example/files/windows").unwrap();
    assert_eq!(
        repo.release_index(),
        "https://sourceforge.net/projects/example/files/windows"
    );
    let rss = br#"<rss version="2.0"><channel>
    <item><guid>https://sourceforge.net/projects/example/files/android/9.0/different.apk/download</guid></item>
    <item><guid>https://sourceforge.net/projects/example/files/windows/latest/no-version-x64.exe/download</guid></item>
    <item><guid>https://sourceforge.net/projects/wrong/files/windows/9.0/wrong-x64.exe/download</guid></item>
    <item><guid>https://sourceforge.net/projects/example/files/windows/1.0/2.0/ambiguous-x64.exe/download</guid></item>
    <item><guid>https://sourceforge.net/projects/example/files/windows/2.1/installer-x64.exe/download</guid></item>
    <item><guid>https://sourceforge.net/projects/example/files/windows/2.1/installer-arm64.exe/download</guid></item>
    <item><guid>https://sourceforge.net/projects/example/files/windows/1.0/installer-arm64.exe/download</guid></item>
    </channel></rss>"#;
    let release = decode_sourceforge(&repo, rss, &ReleaseOptions::default()).unwrap();
    assert_eq!(release.tag, "2.1");
    assert_eq!(release.assets.len(), 2);
    assert!(!release.assets[0].has_verification());
}

#[test]
fn jenkins_asset_is_scoped_to_the_immutable_job_build() {
    let repo = Repo::parse("jenkins:https://ci.example.com/jenkins/job/team/job/windows").unwrap();
    assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
    let body = json!({"number":473,"description":"New build","artifacts":[
       {"fileName":"installer-x64.exe","relativePath":"out/installer-x64.exe"},
       {"fileName":"elsewhere.exe","relativePath":"../elsewhere.exe"},
       {"fileName":"wrong.exe","relativePath":"%2fwrong.exe"},
       {"fileName":"wrong.msi","relativePath":"different.msi"}
    ]});
    let release = decode_jenkins(
        &repo,
        body.to_string().as_bytes(),
        &ReleaseOptions::default(),
    )
    .unwrap();
    assert_eq!(release.tag, "473");
    assert_eq!(release.assets.len(), 1);
    assert_eq!(
        release.assets[0].url.as_str(),
        "https://ci.example.com/jenkins/job/team/job/windows/473/artifact/out/installer-x64.exe"
    );
    assert!(Repo::parse("jenkins:https://x.example/job/foo/../../").is_err());
}

#[test]
fn sourcehut_only_loads_the_selected_repository_ref() {
    use obtainium_windows::feeds::{sourcehut_assets, sourcehut_refs};
    let repo = Repo::parse("https://git.sr.ht/~example/tool/refs").unwrap();
    assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
    let rss = br#"<rss><channel>
    <item><title>Wrong</title><guid>https://git.sr.ht/~other/tool/refs/v2</guid></item>
    <item><title>HTML</title><guid>https://example.net/~example/tool/refs/v2</guid></item>
    <item><title>v2</title><guid>https://git.sr.ht/~example/tool/refs/v2</guid></item>
    </channel></rss>"#;
    let refs = sourcehut_refs(&repo, rss).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].0, "v2");
    let assets = sourcehut_assets(
        &refs[0].1,
        br#"<html><body>
    <a href='https://publisher.example/win/tool-x64.msi'>Installer</a>
    <a href='javascript:tool.exe'>Not downloadable</a>
    <a href='/~example/tool/archive/v2.zip'>Source</a>
    <a href='http://publisher.example/win/bad-x64.exe'>Not secure</a>
    </body></html>"#,
    )
    .unwrap();
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].name, "tool-x64.msi");
}

#[test]
fn sourceforge_only_uses_digest_for_exact_project_path_and_reported_size() {
    use obtainium_windows::{download::sourceforge_redirect, feeds::attach_sourceforge_digests};
    let repo = Repo::parse("https://sourceforge.net/projects/Example").unwrap();
    let rss = br#"<rss xmlns:media="http://video.search.yahoo.com/mrss/"><channel><item>
    <guid>https://sourceforge.net/projects/example/files/Windows%20release/2.1/installer-x64.exe/download</guid>
    <media:content url="https://sourceforge.net/projects/example/files/Windows%20release/2.1/installer-x64.exe/download" filesize="3" />
    </item></channel></rss>"#;
    let mut release = decode_sourceforge(&repo, rss, &ReleaseOptions::default()).unwrap();
    let correct = json!({"release":{"bytes":3,"filename":"/Windows release/2.1/installer-x64.exe","sha256sum":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}});
    let mut wrong = correct.clone();
    wrong["release"]["bytes"] = json!(4);
    attach_sourceforge_digests(&repo, &mut release, wrong.to_string().as_bytes());
    assert!(!release.assets[0].has_verification());
    attach_sourceforge_digests(&repo, &mut release, correct.to_string().as_bytes());
    assert!(release.assets[0].has_verification());
    let origin = &release.assets[0].url;
    assert!(sourceforge_redirect(origin, origin, "https://downloads.sourceforge.net/project/example/Windows%20release/2.1/installer-x64.exe?ts=mirror").is_some());
    assert!(sourceforge_redirect(origin, origin, "https://mirror.dl.sourceforge.net/project/example/Windows%20release/2.1/installer-x64.exe?ts=mirror").is_some());
    assert!(sourceforge_redirect(origin, origin, "https://mirror.dl.sourceforge.net.invalid/project/example/Windows%20release/2.1/installer-x64.exe").is_none());
    assert!(sourceforge_redirect(origin, origin, "https://mirror.dl.sourceforge.net/project/other/Windows%20release/2.1/installer-x64.exe").is_none());
    assert!(sourceforge_redirect(origin, origin, "http://mirror.dl.sourceforge.net/project/example/Windows%20release/2.1/installer-x64.exe").is_none());
}

#[test]
#[ignore = "uses only public source metadata, does not download an installer"]
fn live_sourceforge_exact_digest() {
    let src = Repo::parse("https://sourceforge.net/projects/keepass").unwrap();
    let release = obtainium_windows::latest(&src).unwrap();
    assert!(
        release
            .assets
            .iter()
            .any(|a| a.name.ends_with("Setup.exe") && a.has_verification())
    );
    eprintln!(
        "SourceForge KeePass {}: {} candidates, {} SHA-256 match(es)",
        release.tag,
        release.assets.len(),
        release
            .assets
            .iter()
            .filter(|a| a.has_verification())
            .count()
    );
}

#[test]
fn windows_appcast_is_review_only_and_does_not_use_installer_arguments() {
    use obtainium_windows::feeds::decode_appcast;
    let repo = Repo::parse("appcast:https://publisher.example/app/updates.xml").unwrap();
    assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
    let xml = br#"<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle"><channel><item>
    <title>Example 3.1</title><sparkle:version>3.1</sparkle:version>
    <sparkle:minimumSystemVersion>10.0.19045</sparkle:minimumSystemVersion>
    <enclosure url="/download/ExampleSetup-x64.exe" length="42" sparkle:os="windows-x64" sparkle:installerArguments="--quiet" sparkle:edSignature="not-trusted"/>
    <enclosure url="https://publisher.example/download/Example.zip" length="30" sparkle:os="macos"/>
    <enclosure url="http://publisher.example/download/bad.exe" sparkle:os="windows"/>
    </item></channel></rss>"#;
    let release = decode_appcast(&repo, xml, &ReleaseOptions::default()).unwrap();
    assert_eq!(release.tag, "3.1");
    assert!(release.notes.contains("10.0.19045"));
    assert!(!release.notes.contains("quiet"));
    assert_eq!(release.assets.len(), 1);
    assert_eq!(
        release.assets[0].url.as_str(),
        "https://publisher.example/download/ExampleSetup-x64.exe"
    );
    assert!(!release.assets[0].has_verification());
}

#[test]
fn sourceforge_folder_names_roundtrip_without_weakening_path_boundaries() {
    let input = "https://sourceforge.net/projects/keepass/files/KeePass%202.x";
    let repo = Repo::parse(input).unwrap();
    assert_eq!(repo.file_scope(), "KeePass 2.x");
    assert_eq!(repo.release_index(), input);
    assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
    for unsafe_input in [
        "https://sourceforge.net/projects/keepass/files/KeePass%2F2.x",
        "https://sourceforge.net/projects/keepass/files/KeePass%5C2.x",
        "https://sourceforge.net/projects/keepass/files/KeePass%252F2.x",
        "https://sourceforge.net/projects/keepass/files/KeePass%202.x?file=other",
    ] {
        assert!(Repo::parse(unsafe_input).is_err());
    }
    let rss = br#"<rss><channel><item>
    <guid>https://sourceforge.net/projects/keepass/files/KeePass%201.x/1.44/Setup-x64.exe/download</guid>
    </item><item>
    <guid>https://sourceforge.net/projects/keepass/files/KeePass%202.x/2.62/Copy%2FSetup-x64.exe/download</guid>
    </item><item>
    <guid>https://sourceforge.net/projects/keepass/files/KeePass%202.x/2.62/KeePass%20Setup-x64.exe/download</guid>
    </item></channel></rss>"#;
    let release = decode_sourceforge(&repo, rss, &ReleaseOptions::default()).unwrap();
    assert_eq!(release.tag, "2.62");
    assert_eq!(release.assets.len(), 1);
    assert_eq!(release.assets[0].name, "KeePass Setup-x64.exe");
}

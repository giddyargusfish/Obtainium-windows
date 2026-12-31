use obtainium_windows::{
    Forge, Repo,
    forges::{decode_codeberg, decode_gitlab, gitlab_api},
};
use serde_json::json;

#[test]
fn gitlab_nested_project_and_release_assets() {
    let repo = Repo::parse("https://gitlab.com/Group/Sub/Tool/-/releases/v2.1").unwrap();
    assert_eq!(repo.forge(), Forge::GitLab);
    assert_eq!(repo.key(), "gitlab.com/group/sub/tool");
    assert_eq!(
        gitlab_api(&repo).unwrap().as_str(),
        "https://gitlab.com/api/v4/projects/group%2Fsub%2Ftool/releases?per_page=50"
    );
    let data = json!([
        {"tag_name":"v3", "released_at":"2027-10-01T10:10:03.111Z", "upcoming_release":true},
        {"tag_name":"v2.1", "released_at":"2025-09-01T14:05:02.111Z", "description":"Notes", "assets":{"links":[
            {"name":"Windows installer", "url":"https://publisher.example/tool-x64.msi"},
            {"name":"test-arm64.exe", "url":"http://not-https.example/test-arm64.exe"},
            {"name":"android.apk", "url":"https://example.com/android.apk"},
            {"name":"tool-x64.msi", "url":"https://publisher.example/tool-x64.msi"}
        ]}}
    ]);
    let current = decode_gitlab(&repo, data.to_string().as_bytes()).unwrap();
    assert_eq!(current.tag, "v2.1");
    assert_eq!(current.notes, "Notes");
    assert_eq!(current.assets.len(), 1);
    assert_eq!(current.assets[0].name, "tool-x64.msi");
    assert!(!current.assets[0].has_verification());
}

#[test]
fn codeberg_only_public_matching_stable_assets() {
    let repo = Repo::parse("https://codeberg.org/Owner/Tool/releases").unwrap();
    assert_eq!(repo.key(), "codeberg.org/owner/tool");
    let data = json!([
        {"tag_name":"v5", "published_at":"2025-10-01T14:00:00Z", "draft":true,"prerelease":false},
        {"tag_name":"v4-beta", "published_at":"2025-09-20T14:00:00Z", "draft":false,"prerelease":true},
        {"tag_name":"v4", "published_at":"2025-09-10T14:00:00Z", "draft":false,"prerelease":false,"body":"Version notes", "assets":[
            {"name":"tool-arm64.msi", "size":10, "browser_download_url":"https://codeberg.org/Owner/Tool/releases/download/v4/tool-arm64.msi"},
            {"name":"bad.msi", "size":10, "browser_download_url":"https://codeberg.org/Other/Tool/releases/download/v4/bad.msi"},
            {"name":"old.msi", "size":10, "browser_download_url":"https://codeberg.org/Owner/Tool/releases/download/v3/old.msi"},
            {"name":"external.msi", "size":10, "browser_download_url":"https://unrelated.example/Owner/Tool/releases/download/v4/external.msi"}
        ]}
    ]);
    let r = decode_codeberg(&repo, data.to_string().as_bytes()).unwrap();
    assert_eq!(r.tag, "v4");
    assert_eq!(r.assets.len(), 1);
    assert_eq!(
        r.assets[0].url.as_str(),
        "https://codeberg.org/Owner/Tool/releases/download/v4/tool-arm64.msi"
    );
    assert!(!r.assets[0].has_verification());
}

#[test]
#[ignore = "uses live public APIs"]
fn public_gitlab_and_codeberg_releases() {
    use obtainium_windows::latest;
    for source in [
        "https://gitlab.com/gitlab-org/cli",
        "https://codeberg.org/eduVPN/windows",
    ] {
        let r = latest(&Repo::parse(source).unwrap()).unwrap();
        assert!(!r.tag.is_empty());
        if source.contains("codeberg") {
            assert!(!r.assets.is_empty());
        }
        eprintln!(
            "{source}: {} ({} Windows candidates)",
            r.tag,
            r.assets.len()
        );
    }
}

#[test]
fn explicit_tag_tracking_uses_scoped_names_without_installers() {
    use obtainium_windows::{forges::decode_tags, release_options::ReleaseOptions};
    let tags = json!([{"name":"other-2.0"}, {"name":"v1.2.3","commit":{"created_at":"2025-04-05T00:01:00Z"}}]);
    let options = ReleaseOptions {
        track_tags: true,
        release_filter: "^v".into(),
        ..Default::default()
    };
    let r = decode_tags(tags.to_string().as_bytes(), &options).unwrap();
    assert_eq!(r.tag, "v1.2.3");
    assert_eq!(r.published, "2025-04-05");
    assert!(r.assets.is_empty());
}

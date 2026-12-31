use obtainium_windows::{Forge, Repo, forges, source_link, source_policy::project_profile};
use serde_json::json;

#[test]
fn explicit_server_projects_round_trip() {
    for (text, forge, key, page) in [
        (
            "gitlab:https://Code.Example.org/Group/Sub/Tool/-/releases",
            Forge::SelfGitLab,
            "gitlab:https://code.example.org/group/sub/tool",
            "https://code.example.org/group/sub/tool/-/releases",
        ),
        (
            "forgejo:https://git.example.org/Owner/Tool.git",
            Forge::Forgejo,
            "forgejo:https://git.example.org/owner/tool",
            "https://git.example.org/owner/tool/releases",
        ),
    ] {
        let repo = Repo::parse(text).unwrap();
        assert_eq!((repo.forge(), repo.key().as_str()), (forge, key));
        assert_eq!(repo.release_index(), page);
        assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
        assert!(!forge.allows_installer());
        assert!(project_profile(&repo, "1").is_none());
        assert!(source_link::shareable_url(&repo).is_none());
    }
    // The same path on two servers is two sources.
    assert_ne!(
        Repo::parse("forgejo:https://a.example/o/n").unwrap().key(),
        Repo::parse("forgejo:https://b.example/o/n").unwrap().key()
    );
}

#[test]
fn unclear_servers_and_paths_are_refused() {
    for wrong in [
        "https://code.example.org/group/tool",
        "gitlab:http://code.example.org/g/t",
        "gitlab:https://127.0.0.1/g/t",
        "gitlab:https://[::1]/g/t",
        "gitlab:https://localhost/g/t",
        "gitlab:https://intranet/g/t",
        "gitlab:https://code.example.org:8443/g/t",
        "gitlab:https://user@code.example.org/g/t",
        "gitlab:https://code.example.org/g/t?x=1",
        "gitlab:https://code.example.org/t",
        "gitlab:https://gitlab.com/g/t",
        "forgejo:https://codeberg.org/o/n",
        "forgejo:https://git.example.org/sub/o/n",
    ] {
        assert!(Repo::parse(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn release_data_is_bound_to_the_named_server() {
    let repo = Repo::parse("forgejo:https://git.example.org/o/n").unwrap();
    let asset = |host: &str| {
        json!({"name": "n-x64.exe", "size": 5,
            "browser_download_url": format!("https://{host}/o/n/releases/download/v1/n-x64.exe")})
    };
    let body = json!([{"tag_name": "v1", "name": "v1", "published_at": "2026-01-01T00:00:00Z",
        "draft": false, "prerelease": false,
        "assets": [asset("git.example.org"), asset("codeberg.org")]}]);
    let release = forges::decode_codeberg(&repo, &serde_json::to_vec(&body).unwrap()).unwrap();
    assert_eq!(release.assets.len(), 1);
    assert_eq!(release.assets[0].url.host_str(), Some("git.example.org"));

    let repo = Repo::parse("gitlab:https://code.example.org/g/t").unwrap();
    assert_eq!(
        forges::gitlab_api(&repo).unwrap().as_str(),
        "https://code.example.org/api/v4/projects/g%2Ft/releases?per_page=50"
    );
}

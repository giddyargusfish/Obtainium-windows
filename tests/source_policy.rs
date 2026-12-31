use obtainium_windows::{
    Repo,
    source_policy::{decode_github_license, github_license_query, project_profile},
};
use serde_json::json;

#[test]
fn github_license_query_identifies_a_tag_not_a_default_branch() {
    let repo = Repo::parse("https://github.com/example/project").unwrap();
    let url = github_license_query(&repo, "release/v1.2").unwrap();
    assert_eq!(url.host_str(), Some("api.github.com"));
    assert_eq!(url.path(), "/repos/example/project/license");
    assert_eq!(
        url.query_pairs().next().unwrap().1,
        "refs/tags/release/v1.2"
    );
    assert!(github_license_query(&repo, "../other").is_none());
}

#[test]
fn github_requires_a_recognized_software_license_bound_to_the_exact_repo_and_tag() {
    let repo = Repo::parse("https://github.com/example/project").unwrap();
    fn evidence(repo: &Repo, url: &str, name: &str) -> Option<String> {
        let b = json!({"path":"LICENSE","html_url":url,"license":{"spdx_id":name}});
        decode_github_license(repo, "v2.1", b.to_string().as_bytes()).map(|e| e.id)
    }
    let base = "https://github.com/example/project/blob/refs/tags/v2.1/LICENSE";
    assert_eq!(evidence(&repo, base, "MIT").as_deref(), Some("MIT"));
    for id in [
        "NOASSERTION",
        "source-available",
        "CC-BY-NC-4.0",
        "SSPL-1.0",
        "MIT AND Nonfree",
        "mit",
        "",
    ] {
        assert!(evidence(&repo, base, id).is_none(), "{id}");
    }
    for url in [
        "https://github.com/example/project/blob/refs/heads/v2.1/LICENSE",
        "https://github.com/example/project/blob/refs/tags/v2.0/LICENSE",
        "https://github.com/example/project/blob/refs/tags/v2.1/README.md",
        "https://github.com/other/project/blob/refs/tags/v2.1/LICENSE",
        "https://github.com/example/project/blob/refs/tags/v2.1/LICENSE?x=1",
        "https://github.com.invalid/example/project/blob/refs/tags/v2.1/LICENSE",
        "http://github.com/example/project/blob/refs/tags/v2.1/LICENSE",
    ] {
        assert!(evidence(&repo, url, "MIT").is_none(), "{url}");
    }
}

#[test]
fn a_forge_hostname_is_not_license_evidence() {
    let gimp = Repo::parse("https://gimp.org/downloads/").unwrap();
    let keepass = Repo::parse("https://sourceforge.net/projects/keepass").unwrap();
    let other = Repo::parse("https://sourceforge.net/projects/keepass-new").unwrap();
    assert!(project_profile(&gimp, "3.2.8").is_some());
    assert!(project_profile(&keepass, "2.62").is_some());
    assert!(project_profile(&keepass, "1.44").is_none());
    assert!(project_profile(&other, "2.62").is_none());
}

#[test]
#[ignore = "fetches public GitHub license and release metadata only"]
fn live_github_release_license_evidence() {
    let repo = Repo::parse("https://github.com/microsoft/PowerToys").unwrap();
    let release =
        obtainium_windows::source_policy::latest_checked(&repo, &Default::default()).unwrap();
    let evidence = release.license.as_ref().unwrap();
    assert_eq!(evidence.id, "MIT");
    assert!(
        evidence
            .reference
            .path()
            .contains(&format!("/refs/tags/{}/", release.tag))
    );
    eprintln!(
        "PowerToys {} license evidence: {}",
        release.tag, evidence.reference
    );
}

#[test]
#[ignore = "fetches official public releases, exact tags and root license files only"]
fn live_gitlab_and_codeberg_release_license_evidence() {
    for (source, expected) in [
        ("https://gitlab.com/gitlab-org/cli", "MIT"),
        (
            "https://codeberg.org/eduVPN/windows",
            "GNU GPL version 3 text",
        ),
    ] {
        let repo = Repo::parse(source).unwrap();
        let release =
            obtainium_windows::source_policy::latest_checked(&repo, &Default::default()).unwrap();
        let license = release
            .license
            .as_ref()
            .unwrap_or_else(|| panic!("No exact release license for {source} {}", release.tag));
        assert_eq!(license.id, expected);
        assert!(release.assets.iter().all(|asset| !asset.has_verification()));
        eprintln!(
            "{} {}: {} at {}",
            source, release.tag, license.id, license.reference
        );
    }
}

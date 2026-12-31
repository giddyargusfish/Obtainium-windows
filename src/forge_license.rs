//! Identify a supported root LICENSE at an exact public GitLab/Codeberg tag.
//! The commit and repository are checked independently of the license text.
use crate::{Forge, Repo, request_json, secure_url, source_policy::LicenseEvidence};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

const MAX_LICENSE: usize = 64 * 1024;

fn api_root(repo: &Repo) -> Option<Url> {
    let project = repo.project();
    let mut root = match repo.forge() {
        Forge::GitLab => Url::parse("https://gitlab.com/api/v4/projects/").ok()?,
        Forge::Codeberg => Url::parse("https://codeberg.org/api/v1/repos/").ok()?,
        _ => return None,
    };
    let mut path = root.path_segments_mut().ok()?;
    path.pop_if_empty();
    if repo.forge() == Forge::GitLab {
        path.push(&project).push("repository");
    } else {
        path.extend(project.split('/'));
    }
    drop(path);
    Some(root)
}

fn commit_ok(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn tag_url(repo: &Repo, tag: &str) -> Option<Url> {
    if !crate::forges::valid_tag(tag) || !tag.split('/').all(crate::repo_component) {
        return None;
    }
    let mut url = api_root(repo)?;
    url.path_segments_mut().ok()?.push("tags").push(tag);
    Some(url)
}

fn license_url(repo: &Repo, commit: &str) -> Option<Url> {
    if !commit_ok(commit) {
        return None;
    }
    let mut url = api_root(repo)?;
    let kind = if repo.forge() == Forge::GitLab {
        "files"
    } else {
        "contents"
    };
    url.path_segments_mut().ok()?.push(kind).push("LICENSE");
    url.query_pairs_mut().append_pair("ref", commit);
    Some(url)
}

fn matches_path(raw: &str, host: &str, expected: &str, query: Option<&str>) -> bool {
    Url::parse(raw).ok().is_some_and(|url| {
        secure_url(&url)
            && url.host_str() == Some(host)
            && url.fragment().is_none()
            && url.query() == query
            && url.path().eq_ignore_ascii_case(expected)
    })
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    commit: TagCommit,
}

#[derive(Deserialize)]
struct TagCommit {
    id: Option<String>,
    sha: Option<String>,
    web_url: Option<String>,
    url: Option<String>,
}

fn decode_tag(repo: &Repo, tag: &str, bytes: &[u8]) -> Option<String> {
    tag_url(repo, tag)?;
    let reply: Tag = serde_json::from_slice(bytes).ok()?;
    if reply.name != tag {
        return None;
    }
    let (commit, observed, expected) = match repo.forge() {
        Forge::GitLab => {
            let id = reply.commit.id?;
            let expected = format!("/{}/-/commit/{id}", repo.project());
            (id, reply.commit.web_url?, expected)
        }
        Forge::Codeberg => {
            let id = reply.commit.sha?;
            let expected = format!("/api/v1/repos/{}/git/commits/{id}", repo.project());
            (id, reply.commit.url?, expected)
        }
        _ => return None,
    };
    (commit_ok(&commit) && matches_path(&observed, repo.forge().host(), &expected, None))
        .then_some(commit)
}

#[derive(Deserialize)]
struct LicenseFile {
    encoding: String,
    content: String,
    size: usize,
    // GitLab fields
    file_name: Option<String>,
    file_path: Option<String>,
    commit_id: Option<String>,
    #[serde(rename = "ref")]
    requested_ref: Option<String>,
    // Codeberg fields
    name: Option<String>,
    path: Option<String>,
    #[serde(rename = "type")]
    file_type: Option<String>,
    download_url: Option<String>,
    url: Option<String>,
}

const MIT_TERMS: &str = r#"Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."#;

fn license_id(body: &[u8]) -> Option<&'static str> {
    let text = std::str::from_utf8(body).ok()?;
    if let Some((heading, terms)) = text.split_once("Permission is hereby granted,") {
        // Do not ignore non-copyright content before or after the terms.
        let mut lines = heading
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        let first = lines.next()?;
        let copyright = |line: &str| {
            let name = line.strip_prefix("Copyright (c) ");
            name.is_some_and(|n| {
                n.len() <= 180
                    && n.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    && n.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b" ,.&()-'<>@_".contains(&c))
            })
        };
        let valid_header = if first == "MIT License" {
            lines.next().is_some_and(copyright)
        } else {
            copyright(first)
        };
        if valid_header
            && lines.all(copyright)
            && std::iter::once("Permission")
                .chain("is hereby granted,".split_ascii_whitespace())
                .chain(terms.split_ascii_whitespace())
                .eq(MIT_TERMS.split_ascii_whitespace())
        {
            return Some("MIT");
        }
    }
    // Exact, reviewed full GPLv3 text variants normalized for ASCII whitespace.
    // The COPYING text alone does not say whether the project allows later GPL versions.
    let canonical = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let digest: [u8; 32] = Sha256::digest(canonical).into();
    const GPL_TEXTS: [&str; 2] = [
        "sha256:0366f6619935ba5e41cf905e400e53d1a491751f103d3739d9e0aec22e171d92",
        "sha256:e6290d15c669d4bb0c1bd154bfc1989e8a50556a4cf4967d730e79f45930c89e",
    ];
    if GPL_TEXTS
        .into_iter()
        .any(|value| crate::download::parse_sha256(value) == Some(digest))
    {
        return Some("GNU GPL version 3 text");
    }
    None
}

fn decode_file(repo: &Repo, commit: &str, bytes: &[u8]) -> Option<LicenseEvidence> {
    let url = license_url(repo, commit)?;
    let reply: LicenseFile = serde_json::from_slice(bytes).ok()?;
    if reply.size == 0
        || reply.size > MAX_LICENSE
        || reply.encoding != "base64"
        || reply.content.len() > MAX_LICENSE * 2
    {
        return None;
    }
    let reference = match repo.forge() {
        Forge::GitLab => {
            if reply.file_name.as_deref() != Some("LICENSE")
                || reply.file_path.as_deref() != Some("LICENSE")
                || reply.commit_id.as_deref() != Some(commit)
                || reply.requested_ref.as_deref() != Some(commit)
            {
                return None;
            }
            Url::parse(&format!(
                "https://gitlab.com/{}/-/blob/{commit}/LICENSE",
                repo.project()
            ))
            .ok()?
        }
        Forge::Codeberg => {
            let raw = reply.download_url?;
            if reply.file_type.as_deref() != Some("file")
                || reply.name.as_deref() != Some("LICENSE")
                || reply.path.as_deref() != Some("LICENSE")
                || !matches_path(
                    &raw,
                    "codeberg.org",
                    &format!("/{}/raw/commit/{commit}/LICENSE", repo.project()),
                    None,
                )
                || !matches_path(
                    reply.url.as_deref()?,
                    "codeberg.org",
                    url.path(),
                    url.query(),
                )
            {
                return None;
            }
            Url::parse(&raw).ok()?
        }
        _ => return None,
    };
    let encoded: Vec<_> = reply
        .content
        .bytes()
        .filter(|x| !x.is_ascii_whitespace())
        .collect();
    let decoded = STANDARD.decode(encoded).ok()?;
    if decoded.len() != reply.size {
        return None;
    }
    Some(LicenseEvidence {
        id: license_id(&decoded)?.into(),
        reference,
    })
}

pub(crate) fn at_tag(repo: &Repo, tag: &str) -> Option<LicenseEvidence> {
    let url = tag_url(repo, tag)?;
    let name = if repo.forge() == Forge::GitLab {
        "GitLab license metadata"
    } else {
        "Codeberg license metadata"
    };
    let metadata = request_json(url.as_str(), name).ok()?;
    let commit = decode_tag(repo, tag, &metadata)?;
    let url = license_url(repo, &commit)?;
    let document = request_json(url.as_str(), name).ok()?;
    decode_file(repo, &commit, &document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const COMMIT: &str = "1234567890abcdef1234567890abcdef12345678";
    const OTHER: &str = "abcdef1234567890abcdef1234567890abcdef12";

    fn mit() -> String {
        format!("MIT License\n\nCopyright (c) 2026 Example Ltd.\n\n{MIT_TERMS}\n")
    }

    #[test]
    fn scoped_tag_resolution_rejects_default_branch_and_wrong_projects() {
        let gitlab = Repo::parse("https://gitlab.com/group/sub/project").unwrap();
        let url = tag_url(&gitlab, "release/v1").unwrap();
        assert_eq!(
            url.path(),
            "/api/v4/projects/group%2Fsub%2Fproject/repository/tags/release%2Fv1"
        );
        assert!(tag_url(&gitlab, "tags/../master").is_none());
        let test = |name, path| json!({"name":name,"commit":{"id":COMMIT,"web_url":format!("https://gitlab.com/{path}/-/commit/{COMMIT}")}});
        for (name, project) in [
            ("master", "group/sub/project"),
            ("release/v1", "other/sub/project"),
        ] {
            assert!(
                decode_tag(
                    &gitlab,
                    "release/v1",
                    test(name, project).to_string().as_bytes()
                )
                .is_none()
            );
        }
        assert_eq!(
            decode_tag(
                &gitlab,
                "release/v1",
                test("release/v1", "group/sub/project")
                    .to_string()
                    .as_bytes()
            )
            .as_deref(),
            Some(COMMIT)
        );

        let codeberg = Repo::parse("https://codeberg.org/example/project").unwrap();
        let mut value = json!({"name":"v1","commit":{"sha":COMMIT,"url":format!("https://codeberg.org/api/v1/repos/Example/project/git/commits/{COMMIT}")}});
        assert_eq!(
            decode_tag(&codeberg, "v1", value.to_string().as_bytes()).as_deref(),
            Some(COMMIT)
        );
        value["commit"]["url"] = json!(format!(
            "https://codeberg.org/api/v1/repos/Example/project/git/commits/{OTHER}"
        ));
        assert!(decode_tag(&codeberg, "v1", value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn exact_root_file_is_bound_to_the_requested_immutable_commit() {
        let gitlab = Repo::parse("https://gitlab.com/group/sub/project").unwrap();
        let body = mit();
        let mut alternate = json!({"file_name":"LICENSE","file_path":"LICENSE","commit_id":COMMIT,"ref":COMMIT,"size":body.len(),"encoding":"base64","content":STANDARD.encode(&body)});
        let license = decode_file(&gitlab, COMMIT, alternate.to_string().as_bytes()).unwrap();
        assert_eq!(license.id, "MIT");
        assert_eq!(
            license.reference.path(),
            format!("/group/sub/project/-/blob/{COMMIT}/LICENSE")
        );
        alternate["ref"] = json!("master");
        assert!(decode_file(&gitlab, COMMIT, alternate.to_string().as_bytes()).is_none());
        alternate["ref"] = json!(COMMIT);
        alternate["commit_id"] = json!(OTHER);
        assert!(decode_file(&gitlab, COMMIT, alternate.to_string().as_bytes()).is_none());

        let codeberg = Repo::parse("https://codeberg.org/example/project").unwrap();
        let mut value = json!({"name":"LICENSE","path":"LICENSE","type":"file","size":body.len(),"encoding":"base64","content":STANDARD.encode(&body),"download_url":format!("https://codeberg.org/Example/project/raw/commit/{COMMIT}/LICENSE"),"url":format!("https://codeberg.org/api/v1/repos/Example/project/contents/LICENSE?ref={COMMIT}")});
        assert!(decode_file(&codeberg, COMMIT, value.to_string().as_bytes()).is_some());
        value["url"] = json!(format!(
            "https://codeberg.org/api/v1/repos/Other/project/contents/LICENSE?ref={COMMIT}"
        ));
        assert!(decode_file(&codeberg, COMMIT, value.to_string().as_bytes()).is_none());
        value["url"] = json!(format!(
            "https://codeberg.org/api/v1/repos/Example/project/contents/LICENSE?ref={COMMIT}"
        ));
        value["type"] = json!("symlink");
        assert!(decode_file(&codeberg, COMMIT, value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn names_and_partial_or_modified_terms_are_not_license_evidence() {
        let standard = mit();
        assert_eq!(license_id(standard.as_bytes()), Some("MIT"));
        for text in [
            "MIT License".into(),
            "GNU GENERAL PUBLIC LICENSE Version 3".into(),
            standard.replace("without restriction", "without commercial use"),
            format!("{standard}\nNo commercial use."),
            standard.replace("MIT License", "MIT License\nOnly for non-commercial use"),
        ] {
            assert!(license_id(text.as_bytes()).is_none());
        }
    }
}

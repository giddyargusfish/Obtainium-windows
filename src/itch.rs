//! itch.io page and reply decoding, ported from `lib/app_sources/itchio.dart`
//! at the pinned upstream, with its request flow over a caller-supplied sender.
//! itch.io hosts much proprietary work: a listing
//! is never license evidence.
//!
//! Where upstream keeps uploads marked for Android, this keeps those marked for
//! Windows.
use crate::{
    Asset, Release, Repo,
    page::{self, Reply, Request},
    release_options::{ReleaseOptions, choose_release},
    safe_windows_name, secure_url,
};
use chrono::NaiveDateTime;
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use url::Url;

const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_UPLOADS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub title: String,
    pub author: String,
    /// Upstream's choice: a version written on the page, else the newest update
    /// date as `YYYYMMDD`, else the word `latest`, which never changes.
    pub version: String,
    pub uploads: Vec<Upload>,
}

/// The canonical project address, `https://author.itch.io/project`.
pub fn project(input: &str) -> Result<Url, String> {
    let wrong = || "Use an address like https://author.itch.io/project.".to_owned();
    let url = Url::parse(input.trim()).map_err(|_| wrong())?;
    let author = url
        .host_str()
        .and_then(|host| host.strip_suffix(".itch.io"))
        .filter(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .ok_or_else(wrong)?;
    let name = url
        .path_segments()
        .and_then(|mut parts| parts.next())
        .filter(|name| !name.is_empty())
        .ok_or_else(wrong)?;
    if !secure_url(&url) {
        return Err(wrong());
    }
    Url::parse(&format!("https://{author}.itch.io/{name}")).map_err(|_| wrong())
}

/// The token itch.io expects with its form requests.
pub fn csrf_token(body: &str) -> Option<String> {
    [
        r#"name="csrf_token" value="([^"]+)""#,
        r#"csrf_token":"([^"]+)""#,
    ]
    .into_iter()
    .find_map(|rule| {
        let found = Regex::new(rule).expect("static rule").captures(body)?;
        Some(found[1].to_owned())
    })
}

/// The `url` in a JSON reply.
fn reply_url(body: &str) -> Result<Url, String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|reply| Url::parse(reply.get("url")?.as_str()?).ok())
        .filter(secure_url)
        .ok_or_else(|| "itch.io did not return a usable address.".into())
}

/// The download page named by `/download_url`. It must stay on the project's
/// own host, since the session cookie goes with it.
pub fn download_page(project: &Url, reply: &str) -> Result<Url, String> {
    let url = reply_url(reply)?;
    if url.host_str() != project.host_str() {
        return Err("itch.io pointed the download page at another host.".into());
    }
    Ok(url)
}

/// The short-lived file address named by `/file/<id>`. It may be on a file
/// host, so it must be fetched without the session cookie and never saved.
pub fn file_address(reply: &str) -> Result<Url, String> {
    reply_url(reply)
}

/// The file name in a `Content-Disposition` header, when it is a safe Windows
/// package name.
pub fn disposition_name(header: &str) -> Option<String> {
    let rule = Regex::new(r#"filename="?([^";]+)"?"#).expect("static rule");
    let name = rule.captures(header)?[1].trim().to_owned();
    safe_windows_name(&name).then_some(name)
}

fn select(rule: &str) -> Selector {
    Selector::parse(rule).expect("static selector")
}

fn text(element: ElementRef) -> String {
    element.text().collect::<String>().trim().to_owned()
}

fn uploads(page: &Html) -> Vec<Upload> {
    let windows = select("span.download_platforms span.icon-windows8");
    let name = select("div.upload_name strong.name");
    let button = select("a.download_btn");
    page.select(&select("div.upload"))
        .filter(|upload| upload.select(&windows).next().is_some())
        .filter_map(|upload| {
            let id = upload.select(&button).next()?;
            let id = id.value().attr("data-upload_id")?.parse().ok()?;
            let name = upload.select(&name).next()?;
            let name = name.value().attr("title")?.trim();
            (!name.is_empty() && name.len() <= 255 && !name.chars().any(char::is_control)).then(
                || Upload {
                    id,
                    name: name.to_owned(),
                },
            )
        })
        .take(MAX_UPLOADS)
        .collect()
}

/// The highest version written in the page's main section.
fn written_version(page: &Html) -> Option<String> {
    let area = page.select(&select("div.page_widget")).next()?.inner_html();
    [r"[vV](\d+\.\d+(?:\.\d+)*)", r"Version (\d+\.\d+(?:\.\d+)*)"]
        .into_iter()
        .flat_map(|rule| {
            let rule = Regex::new(rule).expect("static rule");
            rule.captures_iter(&area)
                .map(|found| found[1].to_owned())
                .collect::<Vec<_>>()
        })
        .max_by_key(|version| {
            let mut parts: Vec<u64> = version
                .split('.')
                .map(|part| part.parse().unwrap_or(0))
                .collect();
            // `1.2` and `1.2.0` are equal.
            while parts.last() == Some(&0) {
                parts.pop();
            }
            parts
        })
}

fn updated(page: &Html) -> Option<String> {
    page.select(&select("abbr[title]"))
        .filter_map(|abbr| {
            let title = abbr.value().attr("title")?;
            NaiveDateTime::parse_from_str(title, "%d %B %Y @ %H:%M UTC").ok()
        })
        .max()
        .map(|date| date.format("%Y%m%d").to_string())
}

/// Read the store page and the page that lists the downloads, which may be the
/// same one.
pub fn listing(project: &Url, store: &str, downloads: &str) -> Result<Listing, String> {
    if store.len() > MAX_PAGE_BYTES || downloads.len() > MAX_PAGE_BYTES {
        return Err("The itch.io page is too large.".into());
    }
    let store = Html::parse_document(store);
    let downloads = Html::parse_document(downloads);
    let found = uploads(&downloads);
    if found.is_empty() {
        return Err("No Windows download is listed for this project.".into());
    }
    let title = store
        .select(&select("title"))
        .next()
        .map(|title| text(title))
        .unwrap_or_default();
    let title = title.split(" by ").next().unwrap_or_default().trim();
    let author = store
        .select(&select("span.on_follow span.full_label"))
        .next()
        .and_then(|label| text(label).strip_prefix("Follow ").map(str::to_owned))
        .unwrap_or_else(|| {
            let host = project.host_str().unwrap_or_default();
            host.split('.').next().unwrap_or_default().to_owned()
        });
    let version = written_version(&store)
        .or_else(|| written_version(&downloads))
        .or_else(|| updated(&store))
        .or_else(|| updated(&downloads))
        .unwrap_or_else(|| "latest".into());
    Ok(Listing {
        title: title.to_owned(),
        author,
        version,
        uploads: found,
    })
}

/// The cookies a reply set, as one request header.
fn cookies(reply: &Reply) -> String {
    let pairs: Vec<&str> = (reply.headers.get_all("set-cookie").iter())
        .filter_map(|value| value.to_str().ok()?.split(';').next())
        .collect();
    pairs.join("; ")
}

/// The store page with the cookie and token its forms need.
struct Session {
    page: String,
    cookie: String,
    token: Option<String>,
}

fn open(
    project: &Url,
    send: &mut impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<Session, String> {
    let reply = send(&Request::get(project.clone()))?;
    let cookie = cookies(&reply);
    let page = page::text(reply)?;
    let token = csrf_token(&page);
    Ok(Session {
        page,
        cookie,
        token,
    })
}

impl Session {
    /// A form request to the project's own host, carrying its cookie.
    fn post(&self, url: Url, referer: Option<String>) -> Result<Request, String> {
        let token = (self.token.as_deref()).ok_or("The itch.io page has no form token.")?;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf_token", token)
            .finish();
        let mut headers = vec![
            ("X-Requested-With", "XMLHttpRequest".to_owned()),
            ("Cookie", self.cookie.clone()),
        ];
        headers.extend(referer.map(|referer| ("Referer", referer)));
        Ok(Request {
            form: Some(form),
            headers,
            ..Request::get(url)
        })
    }
}

fn under(project: &Url, rest: &str) -> Result<Url, String> {
    Url::parse(&format!("{project}/{rest}")).map_err(|_| "Invalid itch.io address.".into())
}

/// The project's Windows downloads. When the store page lists none, ask for the
/// download page the way its "no thanks, just take me to the downloads" link
/// does. `send` must not follow redirects.
pub fn fetch(
    project: &Url,
    mut send: impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<Listing, String> {
    let session = open(project, &mut send)?;
    let mut downloads = session.page.clone();
    if uploads(&Html::parse_document(&downloads)).is_empty() {
        let asked = session.post(under(project, "download_url")?, None)?;
        let answer = page::text(send(&asked)?)?;
        let mut request = Request::get(download_page(project, &answer)?);
        request.headers = vec![("Cookie", session.cookie.clone())];
        downloads = page::text(send(&request)?)?;
    }
    listing(project, &session.page, &downloads)
}

/// A tracked project as a release: each Windows upload is one asset, addressed
/// by its page on the project, which is not a direct file link.
pub fn release(
    repo: &Repo,
    options: &ReleaseOptions,
    send: impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<Release, String> {
    let home = project(&repo.release_index())?;
    let listing = fetch(&home, send)?;
    let mut assets = Vec::new();
    for upload in listing.uploads {
        if safe_windows_name(&upload.name) {
            assets.push(Asset {
                url: under(&home, &format!("download/{}", upload.id))?,
                name: upload.name,
                size: 0,
                sha256: None,
            });
        }
    }
    let notes = if listing.version == "latest" {
        "itch.io shows no version or update date, so new releases can't be detected.".into()
    } else {
        String::new()
    };
    let release = Release {
        tag: listing.version,
        published: String::new(),
        assets,
        notes,
    };
    choose_release([(release.tag.clone(), release)], options)
}

pub(crate) fn latest(repo: &Repo, options: &ReleaseOptions) -> Result<Release, String> {
    release(repo, options, page::send_public)
}

/// A fresh short-lived address for one upload, and the file name its server
/// gives when that is a safe Windows package name. The file is not read, and
/// the session cookie is not sent to the file's host.
pub fn file(
    project: &Url,
    id: u64,
    mut send: impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<(Url, Option<String>), String> {
    let session = open(project, &mut send)?;
    let asked = session.post(
        under(
            project,
            &format!("file/{id}?as_props=1&source=game_download"),
        )?,
        Some(format!("{project}/download/{id}")),
    )?;
    let address = file_address(&page::text(send(&asked)?)?)?;
    let request = Request {
        head_only: true,
        ..Request::get(address.clone())
    };
    let (_, reply) = page::follow(request, &mut send)?;
    let name = (reply.status == 200)
        .then(|| reply.headers.get("content-disposition"))
        .flatten()
        .and_then(|value| value.to_str().ok())
        .and_then(disposition_name);
    Ok((address, name))
}

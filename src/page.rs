//! Bounded HTTPS requests for publisher pages. Redirects are never followed by
//! the transport: each hop is checked here.
use crate::{rate_limit, secure_url};
use std::io::Read;
use ureq::http::HeaderMap;
use url::Url;

pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub url: Url,
    /// An URL-encoded body makes this a POST.
    pub form: Option<String>,
    pub headers: Vec<(&'static str, String)>,
    /// Only the status and headers are wanted; do not read the body.
    pub head_only: bool,
}

impl Request {
    pub fn get(url: Url) -> Self {
        Self {
            url,
            form: None,
            headers: Vec::new(),
            head_only: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// One request with platform TLS, no redirects and no stored cookies.
pub fn send_public(request: &Request) -> Result<Reply, String> {
    let unreachable = || "Could not reach the publisher over HTTPS.".to_owned();
    if !secure_url(&request.url) {
        return Err("Only plain HTTPS addresses are read.".into());
    }
    let agent = ureq::Agent::new_with_config(crate::metadata_config(true));
    let mut built = ureq::http::Request::builder()
        .uri(request.url.as_str())
        .method(if request.form.is_some() {
            "POST"
        } else {
            "GET"
        })
        .header("User-Agent", "Obtainium-Windows/0.1");
    for (name, value) in &request.headers {
        built = built.header(*name, value);
    }
    if request.form.is_some() {
        built = built.header("Content-Type", "application/x-www-form-urlencoded");
    }
    let response = match &request.form {
        Some(form) => agent.run(built.body(form.as_str()).map_err(|_| unreachable())?),
        None => agent.run(built.body(()).map_err(|_| unreachable())?),
    }
    .map_err(|_| unreachable())?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    rate_limit::observe(status, &headers);
    let mut body = Vec::new();
    if status == 200 && !request.head_only {
        response
            .into_body()
            .into_reader()
            .take(MAX_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|_| "Could not read the publisher's reply.")?;
        if body.len() as u64 > MAX_BYTES {
            return Err("The publisher page is too large.".into());
        }
    }
    Ok(Reply {
        status,
        headers,
        body,
    })
}

/// A successful reply's text, or why there is none.
pub fn text(reply: Reply) -> Result<String, String> {
    match reply.status {
        200 => Ok(String::from_utf8_lossy(&reply.body).into_owned()),
        403 | 429 => Err("The publisher denied the request or rate-limited it.".into()),
        404 => Err("The publisher page was not found.".into()),
        code => Err(format!("The publisher returned HTTP {code}.")),
    }
}

/// Follow HTTPS redirects and return the last address with its reply.
pub fn follow(
    mut request: Request,
    send: &mut impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<(Url, Reply), String> {
    for _ in 0..=MAX_REDIRECTS {
        if !secure_url(&request.url) {
            return Err("The page redirected away from HTTPS.".into());
        }
        let reply = send(&request)?;
        if !matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            return Ok((request.url, reply));
        }
        // A form body or a cookie must not travel to wherever this points.
        if request.form.is_some() || !request.headers.is_empty() {
            return Err("The publisher redirected a private request.".into());
        }
        request.url = reply
            .headers
            .get("location")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| request.url.join(value).ok())
            .ok_or("The publisher sent an unusable redirect.")?;
    }
    Err("The publisher redirected too many times.".into())
}

/// The reader `html_source::resolve` expects.
pub fn read(
    url: &Url,
    send: &mut impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<(Url, String), String> {
    let (answered, reply) = follow(Request::get(url.clone()), send)?;
    Ok((answered, text(reply)?))
}

/// The head reader `html_source::resolve_direct` expects.
pub fn etag(
    url: &Url,
    send: &mut impl FnMut(&Request) -> Result<Reply, String>,
) -> Result<(Url, Option<String>), String> {
    let request = Request {
        head_only: true,
        ..Request::get(url.clone())
    };
    let (answered, reply) = follow(request, send)?;
    if reply.status != 200 {
        return Err(text(reply).err().unwrap_or_default());
    }
    let etag = reply.headers.get("etag").and_then(|v| v.to_str().ok());
    Ok((answered, etag.map(str::to_owned)))
}

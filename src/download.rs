//! Package verification uses exact source-recorded size and SHA-256 digest. The
//! digest is not an independent assertion of publisher identity or safety.
use crate::Asset;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::time::Duration;
use url::Url;

pub const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn parse_sha256(value: &str) -> Option<[u8; 32]> {
    let hex = value.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut hash = [0; 32];
    for (chunk, byte) in hex.as_bytes().as_chunks::<2>().0.iter().zip(&mut hash) {
        *byte = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
    }
    Some(hash)
}

pub fn redirect_target(current: &Url, location: &str) -> Option<Url> {
    let target = current.join(location).ok()?;
    (target.scheme() == "https"
        && target.username().is_empty()
        && target.password().is_none()
        && target.port().is_none()
        && target.fragment().is_none()
        && matches!(
            target.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        ))
    .then_some(target)
}

pub fn verify_stream(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    sha: &[u8; 32],
) -> Result<(), String> {
    if size == 0 || size > MAX_BYTES {
        return Err("The release source did not report a usable package size.".into());
    }
    let mut buffer = [0u8; 64 * 1024];
    let mut count = 0u64;
    let mut hasher = Sha256::new();
    loop {
        let n = input
            .read(&mut buffer)
            .map_err(|_| "Could not read the package download.")?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > size {
            return Err("Download is larger than the source reported; nothing was opened.".into());
        }
        let chunk = &buffer[..n];
        hasher.update(chunk);
        output
            .write_all(chunk)
            .map_err(|_| "Could not write the package to disk.")?;
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if count != size || &actual != sha {
        return Err(
            "Download did not match the source's size and SHA-256; nothing was opened.".into(),
        );
    }
    output
        .flush()
        .map_err(|_| "Could not finish writing the package.")?;
    Ok(())
}

fn sourceforge_mirror_path(origin: &Url) -> Option<String> {
    let path = origin
        .path()
        .strip_prefix("/projects/")?
        .strip_suffix("/download")?;
    let (id, file) = path.split_once("/files/")?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        || file.is_empty()
        || file.contains("//")
    {
        return None;
    }
    Some(format!("/project/{id}/{file}"))
}

pub fn sourceforge_redirect(origin: &Url, current: &Url, location: &str) -> Option<Url> {
    if origin.host_str() != Some("sourceforge.net") || !crate::secure_url(origin) {
        return None;
    }
    let expected = sourceforge_mirror_path(origin)?;
    let target = current.join(location).ok()?;
    let host = target.host_str()?;
    let is_mirror = host == "downloads.sourceforge.net"
        || host
            .strip_suffix(".dl.sourceforge.net")
            .is_some_and(|name| {
                !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            });
    (is_mirror
        && crate::secure_url(&target)
        && target.fragment().is_none()
        && target.path() == expected)
        .then_some(target)
}

pub fn fetch_verified(asset: &Asset, output: impl Write) -> Result<(), String> {
    let sha = asset
        .sha256
        .as_ref()
        .filter(|_| asset.has_verification())
        .ok_or("The source did not provide the size and SHA-256 needed for an in-app download.")?;
    let mut url = asset.url.clone();
    let sourceforge =
        url.host_str() == Some("sourceforge.net") && sourceforge_mirror_path(&url).is_some();
    if url.scheme() != "https"
        || (!sourceforge && url.host_str() != Some("github.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Not a supported verified asset URL.".into());
    }
    let config = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(900)))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    for _ in 0..=3 {
        let response = agent
            .get(url.as_str())
            .header("User-Agent", "Obtainium-Windows/0.2")
            .header("Accept-Encoding", "identity")
            .call()
            .map_err(|_| "Could not reach the source's download service over HTTPS.")?;
        match response.status().as_u16() {
            200 => {
                return verify_stream(response.into_body().into_reader(), output, asset.size, sha);
            }
            301 | 302 | 303 | 307 | 308 => {
                url = response
                    .headers()
                    .get("location")
                    .and_then(|x| x.to_str().ok())
                    .and_then(|x| if sourceforge { sourceforge_redirect(&asset.url, &url, x) } else { redirect_target(&url, x) })
                    .ok_or(
                        "The source returned a download redirect outside the permitted HTTPS hosts.",
                    )?;
            }
            status => return Err(format!("The download service returned HTTP {status}.")),
        }
    }
    Err("The source returned too many download redirects.".into())
}

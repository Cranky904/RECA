//! Resolve, validate, and pin every connection, including every redirect.
//! No ambient proxy, cookies, credentials, Referer, or automatic redirects.
use reqwest::{
    Url,
    blocking::{Client, Response},
    header,
};
use std::{
    io::Read,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    time::{Duration, Instant},
};

pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0))
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            let s = ip.segments();
            // Require ordinary global unicast, excluding documentation and
            // transition/translation ranges that can encode private targets.
            (s[0] & 0xe000) == 0x2000
                && !(s[0] == 0x2001 && (s[1] == 0xdb8 || s[1] < 0x200))
                && s[0] != 0x2002
        }
    }
}
pub fn validate_url(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > 4096
    {
        return Err("Only credential-free HTTP(S) URLs are allowed".into());
    }
    let host = url.host_str().unwrap().trim_end_matches('.').to_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
    {
        return Err("Local/private network URLs are blocked".into());
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>()
        && !public_ip(ip)
    {
        return Err("Local/private network URLs are blocked".into());
    }
    Ok(())
}
fn resolve(url: &Url, timeout: Duration, private: bool) -> Result<Vec<SocketAddr>, String> {
    let host = url
        .host_str()
        .ok_or("URL has no host")?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = url.port_or_known_default().ok_or("URL has no port")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(
            (host.as_str(), port)
                .to_socket_addrs()
                .map(|a| a.collect::<Vec<_>>()),
        );
    });
    let ips = rx
        .recv_timeout(timeout)
        .map_err(|_| "DNS lookup timed out")?
        .map_err(|_| "DNS resolution failed")?;
    if ips.is_empty() || (!private && ips.iter().any(|a| !public_ip(a.ip()))) {
        return Err("DNS resolved to a prohibited/private address".into());
    }
    Ok(ips)
}
pub fn client(url: &Url, timeout: Duration, private: bool) -> Result<Client, String> {
    if private {
        // Caller may grant this only for the exact user-configured SearXNG
        // endpoint, never for discovered URLs or redirects.
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Invalid self-hosted search endpoint".into());
        }
    } else {
        validate_url(url)?;
    }
    let start = Instant::now();
    let ips = resolve(url, timeout, private)?;
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(
            timeout
                .saturating_sub(start.elapsed())
                .max(Duration::from_millis(1)),
        )
        .connect_timeout(timeout.min(Duration::from_secs(5)))
        .user_agent("RECA-Research/1.0")
        .resolve_to_addrs(url.host_str().unwrap(), &ips)
        .build()
        .map_err(|_| "Could not create safe HTTP client".into())
}
#[derive(Debug)]
pub struct Download {
    pub bytes: Vec<u8>,
    pub url: String,
    pub content_type: String,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub not_modified: bool,
}
pub fn bounded(mut response: Response, max: usize) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err("Download exceeds configured byte limit".into());
    }
    let mut bytes = Vec::new();
    response
        .by_ref()
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Download failed or timed out")?;
    if bytes.len() > max {
        return Err("Download exceeds configured byte limit".into());
    }
    Ok(bytes)
}
pub fn retry_after(response: &Response) -> Option<u64> {
    let value = response.headers().get(header::RETRY_AFTER)?.to_str().ok()?;
    value.parse().ok().or_else(|| {
        httpdate::parse_http_date(value)
            .ok()
            .and_then(|date| date.duration_since(std::time::SystemTime::now()).ok())
            .map(|d| d.as_secs())
    })
}
pub fn get(
    url: &str,
    timeout: Duration,
    max: usize,
    etag: Option<&str>,
    modified: Option<&str>,
) -> Result<Download, String> {
    get_with(url, timeout, max, etag, modified, |url, remaining| {
        client(url, remaining, false)
    })
}
fn get_with(
    url: &str,
    timeout: Duration,
    max: usize,
    etag: Option<&str>,
    modified: Option<&str>,
    mut make_client: impl FnMut(&Url, Duration) -> Result<Client, String>,
) -> Result<Download, String> {
    let mut url = Url::parse(url).map_err(|_| "Invalid URL")?;
    let deadline = Instant::now() + timeout;
    for _ in 0..=4 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Page request timed out".into());
        }
        validate_url(&url)?;
        let mut request = make_client(&url, remaining)?.get(url.clone()).header(
            header::ACCEPT,
            "text/html,text/plain,application/pdf;q=0.9,application/json;q=0.8",
        );
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(modified) = modified {
            request = request.header(header::IF_MODIFIED_SINCE, modified);
        }
        let response = request
            .send()
            .map_err(|_| "Page request failed or timed out")?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(Download {
                bytes: vec![],
                url: url.into(),
                content_type: String::new(),
                etag: None,
                modified: None,
                not_modified: true,
            });
        }
        if status.is_redirection() {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("Redirect has no Location")?;
            let next = url.join(location).map_err(|_| "Invalid redirect")?;
            validate_url(&next)?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Err("HTTPS downgrade redirect blocked".into());
            }
            url = next;
            continue;
        }
        if !status.is_success() {
            return Err(format!(
                "Page returned HTTP {status}{}",
                retry_after(&response)
                    .map(|s| format!("; retry after {s}s (no automatic retry)"))
                    .unwrap_or_default()
            ));
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let modified = response
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        return Ok(Download {
            bytes: bounded(response, max)?,
            url: url.into(),
            content_type,
            etag,
            modified,
            not_modified: false,
        });
    }
    Err("Too many redirects".into())
}

#[cfg(test)]
pub fn get_fixture(
    url: &str,
    addr: SocketAddr,
    max: usize,
    etag: Option<&str>,
) -> Result<Download, String> {
    get_with(
        url,
        Duration::from_secs(2),
        max,
        etag,
        None,
        |url, remaining| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(remaining)
                .resolve(url.host_str().unwrap(), addr)
                .build()
                .map_err(|e| e.to_string())
        },
    )
}

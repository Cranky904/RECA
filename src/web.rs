//! Downloads from the public internet. Friends on Discord can choose what
//! gets fetched, so nothing here ever reaches this computer or the home
//! network: every host (redirects included) must resolve to public addresses
//! only, and curl is pinned to exactly the address that was checked.

use anyhow::{Context, Result, bail};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    process::Stdio,
};
use tokio::process::Command;

const MAX_REDIRECTS: usize = 5;
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

/// Whether an address belongs to the public internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => is_public_v4(ip),
            None => is_public_v6(ip),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b)) // Carrier-grade NAT, Tailscale.
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    // Global unicast, minus documentation and the tunnels that embed IPv4.
    (0x2000..0x4000).contains(&a) && a != 0x2002 && !(a == 0x2001 && (b == 0 || b == 0xdb8))
}

/// The host and port of an http(s) URL. Deliberately strict (no user names,
/// IPv6 literals or odd characters), so no other parser reads it differently.
fn host(url: &str) -> Result<(String, u16)> {
    let (rest, default_port) = if let Some(rest) = url.strip_prefix("https://") {
        (rest, 443)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (rest, 80)
    } else {
        bail!("only http(s) links work");
    };
    if !url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        bail!("the link contains characters that need percent-encoding");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, port.parse().context("the link has an invalid port")?),
        None => (authority, default_port),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        bail!("the link has an invalid host");
    }
    Ok((host.to_owned(), port))
}

/// Resolves a URL's host and refuses it unless every address is public.
/// Returns the host, port and an address to connect to.
pub async fn public_address(url: &str) -> Result<(String, u16, IpAddr)> {
    let (host, port) = host(url)?;
    let addresses: Vec<IpAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .with_context(|| format!("looking up {host}"))?
        .map(|address| address.ip())
        .collect();
    if !addresses.iter().all(|ip| is_public(*ip)) {
        bail!("{host} is not on the public internet");
    }
    // IPv4 first: it works on every connection.
    let address = addresses
        .iter()
        .find(|ip| ip.is_ipv4())
        .or(addresses.first())
        .with_context(|| format!("{host} has no address"))?;
    Ok((host, port, *address))
}

/// Downloads `url` to `target` and returns its content type.
pub async fn download(url: &str, target: &Path, max_bytes: u64) -> Result<String> {
    let mut url = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        if !url.starts_with("https://") {
            bail!("only https links can be downloaded");
        }
        let (host, port, ip) = public_address(&url).await?;
        let output = Command::new("curl")
            .args([
                "-q",
                "--silent",
                "--show-error",
                "--globoff",
                "--proto",
                "=https",
            ])
            .args(["--max-redirs", "0", "--noproxy", "*"])
            // At least 1 MB/s for the largest file allowed.
            .args(["--max-time", &(30 + max_bytes / 1_000_000).to_string()])
            .args(["--max-filesize", &max_bytes.to_string()])
            .args(["--resolve", &format!("{host}:{port}:{ip}")])
            .args(["--user-agent", USER_AGENT])
            .args([
                "--write-out",
                "%{http_code}\n%{content_type}\n%{redirect_url}",
            ])
            .arg("--output")
            .arg(target)
            .args(["--url", &url])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .context("could not run curl")?;
        if output.status.code() == Some(63) {
            bail!("the file is larger than {} MB", max_bytes / 1_000_000);
        }
        if !output.status.success() {
            bail!(
                "the download failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let report = String::from_utf8_lossy(&output.stdout);
        let mut report = report.lines();
        let status: u16 = report.next().unwrap_or_default().parse().unwrap_or(0);
        let content_type = report.next().unwrap_or_default().trim().to_lowercase();
        let redirect = report.next().unwrap_or_default().trim();
        match status {
            200..=299 => return Ok(content_type),
            300..=399 if !redirect.is_empty() => url = redirect.to_owned(),
            _ => bail!("the server answered with HTTP {status}"),
        }
    }
    bail!("the link redirects too many times")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_pass() {
        for private in [
            "127.0.0.1",
            "10.0.0.5",
            "192.168.1.1",
            "172.16.3.4",
            "169.254.169.254",
            "100.100.100.100",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.1.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in ["1.1.1.1", "162.159.128.233", "2606:4700::1111"] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn hosts_are_read_strictly() {
        assert_eq!(host("https://a.b/c?d#e").unwrap(), ("a.b".into(), 443));
        assert_eq!(host("http://a.b:81").unwrap(), ("a.b".into(), 81));
        for bad in [
            "file:///etc/passwd",
            "https://user@127.0.0.1/",
            "https://a.b\\@127.0.0.1/",
            "https://[::1]/",
            "https:///x",
            "https://a b/",
        ] {
            assert!(host(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn local_addresses_are_refused_in_any_spelling() {
        for url in [
            "https://127.0.0.1/",
            "https://localhost/",
            "https://127.1/x.png",
        ] {
            assert!(public_address(url).await.is_err(), "{url}");
        }
    }
}

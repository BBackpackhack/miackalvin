//! SSRF-safe outbound HTTP fetching. Every server-side fetch of a user-supplied
//! URL (link previews, GIF provider media, bot interaction URLs) must use
//! [`safe_get`]: it resolves DNS itself, rejects private/loopback/link-local/
//! multicast/reserved addresses, pins the connection to the vetted IP, caps
//! response size, and re-validates each redirect hop.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64) // CGNAT 100.64/10
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0/24
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // benchmarking
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // unique local
                || (seg[0] & 0xffc0) == 0xfe80 // link local
                || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation
                || (seg[0] == 0x0064 && seg[1] == 0xff9b)) // NAT64
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid url")]
    InvalidUrl,
    #[error("blocked destination")]
    Blocked,
    #[error("too many redirects")]
    Redirects,
    #[error("response too large")]
    TooLarge,
    #[error("http status {0}")]
    Status(u16),
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("dns failed")]
    Dns,
}

pub struct Fetched {
    pub final_url: url::Url,
    pub content_type: Option<String>,
    pub body: bytes::Bytes,
}

/// GET `url` safely. `allow_private` exists only for tests.
pub async fn safe_get(
    url: &str,
    max_bytes: u64,
    timeout: Duration,
    allow_private: bool,
) -> Result<Fetched, FetchError> {
    let mut current = url::Url::parse(url).map_err(|_| FetchError::InvalidUrl)?;
    for _hop in 0..5 {
        if !matches!(current.scheme(), "http" | "https")
            || current.username() != ""
            || current.password().is_some()
        {
            return Err(FetchError::InvalidUrl);
        }
        let host = current
            .host_str()
            .ok_or(FetchError::InvalidUrl)?
            .to_string();
        let port = current
            .port_or_known_default()
            .ok_or(FetchError::InvalidUrl)?;
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| FetchError::Dns)?
            .collect();
        let addr = addrs
            .into_iter()
            .find(|a| allow_private || is_public_ip(a.ip()))
            .ok_or(FetchError::Blocked)?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .resolve(&host, addr)
            .user_agent(concat!(
                "Miackalvin/",
                env!("CARGO_PKG_VERSION"),
                " (link preview bot)"
            ))
            .build()?;
        let mut resp = client.get(current.clone()).send().await?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(FetchError::InvalidUrl)?;
            current = current.join(loc).map_err(|_| FetchError::InvalidUrl)?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(FetchError::Status(resp.status().as_u16()));
        }
        if resp.content_length().is_some_and(|l| l > max_bytes) {
            return Err(FetchError::TooLarge);
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() as u64 > max_bytes {
                return Err(FetchError::TooLarge);
            }
        }
        return Ok(Fetched {
            final_url: current,
            content_type,
            body: body.into(),
        });
    }
    Err(FetchError::Redirects)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_internal_addresses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn rejects_bad_schemes_and_private() {
        assert!(matches!(
            safe_get("file:///etc/passwd", 10, Duration::from_secs(1), false).await,
            Err(FetchError::InvalidUrl)
        ));
        assert!(matches!(
            safe_get("http://127.0.0.1:1/", 10, Duration::from_secs(1), false).await,
            Err(FetchError::Blocked)
        ));
        assert!(matches!(
            safe_get(
                "http://user:pw@example.com/",
                10,
                Duration::from_secs(1),
                false
            )
            .await,
            Err(FetchError::InvalidUrl)
        ));
    }
}

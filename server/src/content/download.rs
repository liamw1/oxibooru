use crate::api::context::Context;
use crate::api::error::ApiResult;
use crate::config::{Action, Config};
use crate::content::upload::UploadToken;
use crate::filesystem;
use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderValue, REFERER};
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tracing::warn;
use url::{Host, Url};

#[derive(Debug, Error)]
pub enum UrlValidationError {
    #[error("Address not allowed")]
    ForbiddenAddress,
    #[error("Port not allowed")]
    ForbiddenPort,
    #[error("Only https URLs are allowed")]
    ForbiddenScheme,
    #[error("URL has no host")]
    MissingHost,
}

pub fn create_client(config: &Config) -> reqwest::Result<Client> {
    // Some websites expect a user-agent
    const FAKE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:135.0) Gecko/20100101 Firefox/135.0";

    let max_redirects = config.limits.max_download_redirects;
    let download_timeout = Duration::from_mins(config.limits.download_timeout_minutes);
    let connect_timeout = Duration::from_secs(config.limits.download_connect_timeout_seconds);
    Client::builder()
        .user_agent(FAKE_USER_AGENT)
        .no_proxy() // Ignore HTTP_PROXY/HTTPS_PROXY etc. A configured proxy would make connections bypass PublicOnlyResolver entirely.
        .dns_resolver(Arc::new(PublicOnlyResolver))
        .redirect(Policy::custom(move |attempt| {
            if attempt.previous().len() > max_redirects {
                return attempt.error("too many redirects");
            }
            // Redirect targets must also be https and not literal private IPs.
            match validate_url(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(_) => attempt.error("redirect to disallowed URL"),
            }
        }))
        .timeout(download_timeout)
        .connect_timeout(connect_timeout)
        .build()
}

/// Attempts to download file at the specified `url`.
/// If successful, the file is saved in the temporary uploads directory
/// and a content token is returned.
pub async fn from_url(ctx: &Context, url: Url) -> ApiResult<UploadToken> {
    ctx.verify_privilege(Action::UploadUseDownloader)?;

    validate_url(&url)?;

    let mut response = ctx.downloader.get(url.clone()).send().await?;
    if response.status() == StatusCode::FORBIDDEN {
        let mut headers = HeaderMap::new();
        headers.insert(REFERER, HeaderValue::from_str(url.as_str())?);
        response = ctx.downloader.get(url).headers(headers).send().await?;
    }
    let response = response.error_for_status()?;
    filesystem::save_uploaded_file(ctx, response.bytes_stream()).await
}

/// DNS resolver that filters out non-public addresses.
/// Because filtering happens *inside* resolution, redirect hops are
/// protected too, and DNS rebinding can't bypass the check.
struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|addr| ip_is_public(addr.ip()))
                .collect();
            if addrs.is_empty() {
                warn!(host = name.as_str(), "DNS resolved to no public addresses");
                Err("no public addresses resolved".into())
            } else {
                Ok(Box::new(addrs.into_iter()) as Box<dyn Iterator<Item = SocketAddr> + Send>)
            }
        })
    }
}

fn ipv4_is_public(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_multicast()
        // Deprecated 6to4 relay anycast
        || matches!(ip.octets(), [192, 88, 99, _])
        // Everything past here can be replaced with `!ip.is_global()` when it stablizes (TODO)
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || o[0] >= 240                                // Reserved
        || o[0] == 0                                  // On Linux 0.x.x.x can reach localhost
        || o[0] == 198 && (o[1] & 0xfe) == 18         // Benchmarking
        || o[0] == 192 && o[1] == 0 && o[2] == 0      // IETF protocol assignments
        || o[0] == 100 && (o[1] & 0b1100_0000) == 64) // CGNAT
}

fn ipv6_is_public(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4() {
        return ipv4_is_public(v4);
    }
    let seg = ip.segments();
    !(ip.is_multicast()
        // Deprecated site-local
        || (seg[0] & 0xffc0) == 0xfec0
        // Everything past here can be replaced with `!ip.is_global()` when it stablizes (TODO)
        || ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_unique_local()
        || ip.is_unicast_link_local()
        // IPv4-IPv6 Translat. (`64:ff9b:1::/48`)
        || matches!(ip.segments(), [0x64, 0xff9b, 1, ..])
        // Discard-Only Address Block (`100::/64`)
        || matches!(ip.segments(), [0x100, 0, 0, 0, ..])
        // IETF Protocol Assignments (`2001::/23`)
        || (matches!(ip.segments(), [0x2001, b, ..] if b < 0x200)
            && !(
                // Port Control Protocol Anycast (`2001:1::1`)
                u128::from_be_bytes(ip.octets()) == 0x2001_0001_0000_0000_0000_0000_0000_0001
                // Traversal Using Relays around NAT Anycast (`2001:1::2`)
                || u128::from_be_bytes(ip.octets()) == 0x2001_0001_0000_0000_0000_0000_0000_0002
                // AMT (`2001:3::/32`)
                || matches!(ip.segments(), [0x2001, 3, ..])
                // AS112-v6 (`2001:4:112::/48`)
                || matches!(ip.segments(), [0x2001, 4, 0x112, ..])
                // ORCHIDv2 (`2001:20::/28`)
                // Drone Remote ID Protocol Entity Tags (DETs) Prefix (`2001:30::/28`)`
                || matches!(ip.segments(), [0x2001, b, ..] if (0x20..=0x3F).contains(&b))
            ))
        // 6to4 (`2002::/16`) – it's not explicitly documented as globally reachable,
        // IANA says N/A.
        || matches!(ip.segments(), [0x2002, ..])
        // Segment Routing (SRv6) SIDs (`5f00::/16`)
        || matches!(ip.segments(), [0x5f00, ..]))
}

fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_is_public(v4),
        IpAddr::V6(v6) => ipv6_is_public(v6),
    }
}

/// Rejects non-https schemes, disallowed ports, and literal IPs in
/// private ranges (literal IPs never hit the DNS resolver).
fn validate_url(url: &Url) -> Result<(), UrlValidationError> {
    if url.scheme() != "https" {
        return Err(UrlValidationError::ForbiddenScheme);
    }
    if !matches!(url.port(), None | Some(443)) {
        return Err(UrlValidationError::ForbiddenPort);
    }
    match url.host() {
        Some(Host::Ipv4(ip)) if !ipv4_is_public(ip) => Err(UrlValidationError::ForbiddenAddress),
        Some(Host::Ipv6(ip)) if !ipv6_is_public(ip) => Err(UrlValidationError::ForbiddenAddress),
        Some(_) => Ok(()),
        None => Err(UrlValidationError::MissingHost),
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::config;
    use axum::extract::Path;
    use axum::response::Redirect;
    use axum::{Router, routing};
    use tokio::net::TcpListener;

    fn create_test_client(max_redirects: usize) -> Client {
        let mut config = config::test_config(None);
        config.limits.max_download_redirects = max_redirects;
        create_client(&config).expect("Client must be constructible")
    }

    async fn start_server() -> std::io::Result<SocketAddr> {
        let router = Router::new()
            .route("/", routing::get(|| async {}))
            .route("/redirect/{*url}", routing::get(|Path(url): Path<String>| async move { Redirect::to(&url) }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(address)
    }

    #[test]
    fn url_validation() {
        let validate = |url: &str| validate_url(&Url::parse(url).expect("Test URL must be valid"));

        for url in [
            "https://example.com/image.png",
            "https://example.com:443",
            "https://1.1.1.1",
            "https://[2606:4700:4700::1111]",
        ] {
            assert!(validate(url).is_ok(), "{url}");
        }

        for url in [
            "https://0.0.0.0",
            "https://10.0.0.1",
            "https://100.64.0.1",
            "https://127.0.0.1",
            "https://2130706433", // 127.0.0.1 as an integer
            "https://169.254.169.254",
            "https://172.16.0.1",
            "https://192.168.0.1",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://[fc00::1]",
            "https://[fe80::1]",
        ] {
            assert!(matches!(validate(url), Err(UrlValidationError::ForbiddenAddress)), "{url}");
        }

        assert!(matches!(validate("http://example.com"), Err(UrlValidationError::ForbiddenScheme)));
        assert!(matches!(validate("https://example.com:8443"), Err(UrlValidationError::ForbiddenPort)));
    }

    #[tokio::test]
    async fn redirects() -> std::io::Result<()> {
        const MAX_REDIRECTS: usize = 5;

        let address = start_server().await?;
        let is_refused = async |max_redirects: usize, target: &str| {
            let url = format!("http://{address}/redirect/{target}");
            let result = create_test_client(max_redirects).get(url).send().await;
            result.expect_err(target).is_redirect()
        };

        for target in [
            "http://localhost",
            "https://localhost:8443",
            "https://127.0.0.1",
            "https://[::1]",
        ] {
            assert!(is_refused(MAX_REDIRECTS, target).await, "{target}");
        }

        // This redirect is allowed, but fails afterwards when resolving `localhost`
        assert!(!is_refused(MAX_REDIRECTS, "https://localhost").await);
        assert!(is_refused(0, "https://localhost").await);
        Ok(())
    }

    #[tokio::test]
    async fn private_hostnames() -> std::io::Result<()> {
        let address = start_server().await?;
        let client = create_test_client(0);

        let by_ip = client.get(format!("http://{address}")).send().await;
        assert!(by_ip.is_ok_and(|response| response.status().is_success()));

        let by_hostname = client.get(format!("http://localhost:{}", address.port())).send().await;
        assert!(by_hostname.is_err());
        Ok(())
    }
}

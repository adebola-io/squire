//! Host-mediated HTTP egress for WASM Plugins.
//!
//! The guest supplies an absolute URL and its own headers (including any
//! credentials it read through `squire:plugin/secrets`). The host builds a
//! `wreq` request with redirects disabled, streams the response with hard
//! byte caps, and returns the exact status/body plus an accurate truncation
//! flag. The invocation deadline bounds the whole operation.

use anyhow::{bail, Context, Result};
use hyper::Uri;
use hyper_util::client::proxy::matcher::Matcher;
use std::{
    sync::{Arc, LazyLock},
    time::Instant,
};
use wreq::{
    header::{HeaderName, HeaderValue},
    tls::trust::CertStore,
    NoProxy, Proxy,
};

/// What plugin HTTPS trusts: wreq's built-in Mozilla roots, which it trusted
/// alone before, plus the machine's own certificates (its platform store, or
/// the `SSL_CERT_FILE` / `SSL_CERT_DIR` it names). A proxy that inspects TLS
/// with its own CA then works for plugins as it does for the rest of Squire,
/// and a bundle that holds only that CA does not cost the public roots.
static TRUSTED_ROOTS: LazyLock<Option<CertStore>> = LazyLock::new(|| {
    let machine = rustls_native_certs::load_native_certs();
    for error in &machine.errors {
        tracing::warn!("Could not load a system CA certificate: {error}");
    }
    CertStore::builder()
        .add_der_certs(webpki_root_certs::TLS_SERVER_ROOT_CERTS)
        .add_der_certs(machine.certs.iter().map(|cert| cert.as_ref()))
        .build()
        .inspect_err(|error| {
            tracing::warn!("Could not add the system CA certificates for plugins: {error}")
        })
        .ok()
});

/// The public-web client uses this resolver to reject private addresses at
/// connection time. All resolved addresses must be public: accepting a mixed
/// answer would allow the transport to choose a private destination.
struct PublicDnsResolver;

impl wreq::dns::Resolve for PublicDnsResolver {
    fn resolve(&self, name: wreq::dns::Name) -> wreq::dns::Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .collect::<Vec<_>>();
            if addresses.is_empty()
                || !addresses
                    .iter()
                    .all(|addr| crate::plugins::is_public_ip(addr.ip()))
            {
                return Err(
                    "public web requests cannot resolve to private or reserved IP addresses".into(),
                );
            }
            Ok::<wreq::dns::Addrs, Box<dyn std::error::Error + Send + Sync>>(Box::new(
                addresses.into_iter(),
            ))
        })
    }
}

fn first_nonempty_env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    })
}

/// Builds matching `hyper_util` and `wreq` proxy configurations from the same
/// environment snapshot so the proxy check and HTTP transport cannot disagree.
fn public_env_proxies() -> Option<(Matcher, Vec<Proxy>)> {
    let no_proxy_raw = first_nonempty_env(&["NO_PROXY", "no_proxy"]);
    let no_proxy = no_proxy_raw.as_deref().and_then(NoProxy::from_string);

    let mut matcher = Matcher::builder();
    if let Some(ref raw) = no_proxy_raw {
        matcher = matcher.no(raw.clone());
    }

    let mut proxies = Vec::new();
    // Register specific scheme proxies before ALL_PROXY so wreq checks them in
    // the same precedence order as curl and hyper_util's Matcher.
    if let Some(raw) = first_nonempty_env(&["HTTP_PROXY", "http_proxy"]) {
        if let Ok(proxy) = Proxy::http(&raw) {
            matcher = matcher.http(raw);
            proxies.push(proxy.no_proxy(no_proxy.clone()));
        }
    }
    if let Some(raw) = first_nonempty_env(&["HTTPS_PROXY", "https_proxy"]) {
        if let Ok(proxy) = Proxy::https(&raw) {
            matcher = matcher.https(raw);
            proxies.push(proxy.no_proxy(no_proxy.clone()));
        }
    }
    if let Some(raw) = first_nonempty_env(&["ALL_PROXY", "all_proxy"]) {
        if let Ok(proxy) = Proxy::all(&raw) {
            matcher = matcher.all(raw);
            proxies.push(proxy.no_proxy(no_proxy));
        }
    }
    if proxies.is_empty() {
        return None;
    }
    Some((matcher.build(), proxies))
}

fn matcher_intercepts(matcher: &Matcher, url: &url::Url) -> bool {
    let Ok(uri) = url.as_str().parse::<Uri>() else {
        return false;
    };
    matcher.intercept(&uri).is_some()
}

/// Through a proxy, the proxy resolves and connects, so the public-address
/// check runs here, before the request, on this machine's own answer for the
/// host. DNS lookup is part of the invocation deadline.
async fn check_public_host(url: &url::Url, deadline: Instant) -> Result<()> {
    tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
        let url::Host::Domain(domain) = url.host().context("public web URL has no host")? else {
            // IP literals were checked by `validate_public_target`.
            return Ok(());
        };
        let port = url.port_or_known_default().unwrap_or(443);
        let addresses = tokio::net::lookup_host((domain, port))
            .await
            .with_context(|| format!("could not resolve {domain}"))?
            .collect::<Vec<_>>();
        if addresses.is_empty()
            || !addresses
                .iter()
                .all(|addr| crate::plugins::is_public_ip(addr.ip()))
        {
            bail!("public web requests cannot resolve to private or reserved IP addresses");
        }
        Ok(())
    })
    .await
    .context("network request exceeded the invocation deadline")??;
    Ok(())
}

fn validate_public_target(url: &url::Url) -> Result<()> {
    anyhow::ensure!(
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
        "public web requests require HTTPS without URL credentials"
    );
    match url.host().context("public web URL has no host")? {
        url::Host::Domain(domain) => {
            anyhow::ensure!(
                domain != "localhost" && !domain.ends_with(".localhost"),
                "public web requests cannot target localhost"
            );
        }
        url::Host::Ipv4(ip) => {
            anyhow::ensure!(
                crate::plugins::is_public_ip(ip.into()),
                "public web requests cannot target private or reserved IP addresses"
            );
        }
        url::Host::Ipv6(ip) => {
            anyhow::ensure!(
                crate::plugins::is_public_ip(ip.into()),
                "public web requests cannot target private or reserved IP addresses"
            );
        }
    }
    Ok(())
}

pub const HARD_MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_REQUEST_BODY_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_PATH_LEN: usize = 2048;
pub const MAX_QUERY_PAIRS: usize = 64;
pub const MAX_HEADER_COUNT: usize = 32;
pub const MAX_HEADER_VALUE_LEN: usize = 8192;

/// Response header bounds: generous for real servers, finite for hostile ones.
pub const MAX_RESPONSE_HEADER_COUNT: usize = 256;
pub const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;

use crate::wasm::squire::plugin::network::{HeaderPair, NetworkRequest, NetworkResponse};

/// A wreq error with its causes. Its own message is only the outer layer
/// ("client error (Connect)"); the reason, such as a certificate this machine
/// does not trust, is in the sources.
fn describe(error: &wreq::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        // Layers often repeat their source's message; say each reason once.
        let cause_text = cause.to_string();
        if !text.ends_with(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// Copies response headers, one pair per value, failing rather than
/// silently dropping some when a server sends more than the bounds allow.
fn response_headers(
    headers: &wreq::header::HeaderMap,
) -> std::result::Result<Vec<HeaderPair>, String> {
    if headers.len() > MAX_RESPONSE_HEADER_COUNT {
        return Err(format!(
            "HTTP response has too many headers (max {MAX_RESPONSE_HEADER_COUNT})"
        ));
    }
    let mut total = 0;
    let mut pairs = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        total += name.as_str().len() + value.len();
        if total > MAX_RESPONSE_HEADER_BYTES {
            return Err(format!(
                "HTTP response headers exceed {MAX_RESPONSE_HEADER_BYTES} bytes"
            ));
        }
        pairs.push(HeaderPair {
            name: name.as_str().to_string(),
            value: String::from_utf8_lossy(value.as_bytes()).into_owned(),
        });
    }
    Ok(pairs)
}

/// Validates a guest-supplied absolute request URL. Parse-only: the URL must
/// parse and include a host. Scheme, credentials, query strings, and fragments
/// are the plugin's business.
pub fn validate_request_url(value: &str) -> Result<url::Url> {
    let url = url::Url::parse(value.trim()).context("request URL is not a valid URL")?;
    if url.host_str().is_none_or(|host| host.is_empty()) {
        bail!("request URL must include a host");
    }
    Ok(url)
}

/// Builds the final request URL from a guest-supplied absolute URL and query
/// pairs.
pub fn build_request_url(url: &str, query: &[(String, String)]) -> Result<url::Url> {
    let mut parsed = validate_request_url(url)?;
    if parsed.path().len() > MAX_PATH_LEN {
        bail!("request URL path is too long (max {MAX_PATH_LEN})");
    }
    if query.len() > MAX_QUERY_PAIRS {
        bail!("too many query parameters (max {MAX_QUERY_PAIRS})");
    }
    for (name, value) in query {
        if name.is_empty() || name.len() > 2048 {
            bail!("invalid query parameter name");
        }
        if value.len() > 4096 {
            bail!("query parameter value is too long");
        }
        if name.bytes().any(|b| b < 0x20 || b == 0x7f)
            || value.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            bail!("query parameters must not contain control characters");
        }
    }
    {
        let mut pairs = parsed.query_pairs_mut();
        for (name, value) in query {
            pairs.append_pair(name, value);
        }
    }
    Ok(parsed)
}

/// Parses guest headers once. Invalid names/values are rejected by the header
/// types themselves; the count and value length are bounded first.
fn build_headers(headers: &[(String, String)]) -> Result<Vec<(HeaderName, HeaderValue)>> {
    if headers.len() > MAX_HEADER_COUNT {
        bail!("too many headers (max {MAX_HEADER_COUNT})");
    }
    let mut parsed = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        if value.len() > MAX_HEADER_VALUE_LEN {
            bail!("header `{name}` value is too long");
        }
        let name = HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("invalid header name `{name}`"))?;
        let value = HeaderValue::from_str(value)
            .with_context(|| format!("invalid header `{name}` value"))?;
        parsed.push((name, value));
    }
    Ok(parsed)
}

/// The transport and URL checks are selected together at construction.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NetworkPolicy {
    Unrestricted,
    PublicWeb,
}

#[derive(Clone)]
pub struct NetworkClient {
    /// Unrestricted client for `NetworkPolicy::Unrestricted`, or the
    /// direct-only `PublicDnsResolver` pool for `NetworkPolicy::PublicWeb`.
    client: wreq::Client,
    /// Proxy-backed pool for `NetworkPolicy::PublicWeb` URLs intercepted by
    /// the environment's proxy settings.
    public_proxied: Option<(Arc<Matcher>, wreq::Client)>,
    policy: NetworkPolicy,
}

impl NetworkClient {
    pub fn new(policy: NetworkPolicy, profile: wreq_util::Profile) -> Result<Self> {
        let build_client = || {
            let mut builder = wreq::Client::builder()
                .redirect(wreq::redirect::Policy::none())
                .emulation(
                    wreq_util::Emulation::builder()
                        .profile(profile)
                        .platform(wreq_util::Platform::MacOS)
                        .http2(true)
                        .headers(false)
                        .build(),
                );
            if let Some(roots) = TRUSTED_ROOTS.as_ref() {
                builder = builder.tls_cert_store(roots.clone());
            }
            builder
        };
        if policy == NetworkPolicy::PublicWeb {
            // Direct requests must resolve the destination through the public
            // resolver. Keep this pool separate from any proxy-capable client.
            let client = build_client()
                .dns_resolver(Arc::new(PublicDnsResolver))
                .no_proxy()
                .build()
                .context("failed to build public-web HTTP client")?;
            let public_proxied = if let Some((matcher, proxies)) = public_env_proxies() {
                let mut builder = build_client().no_proxy();
                for proxy in proxies {
                    builder = builder.proxy(proxy);
                }
                let proxied_client = builder
                    .build()
                    .context("failed to build proxied public-web HTTP client")?;
                Some((Arc::new(matcher), proxied_client))
            } else {
                None
            };
            return Ok(Self {
                client,
                public_proxied,
                policy,
            });
        }
        let client = build_client()
            .build()
            .context("failed to build plugin HTTP client")?;
        Ok(Self {
            client,
            public_proxied: None,
            policy,
        })
    }

    /// Executes one network call. Redirects are disabled, the response body is
    /// streamed with a hard cap, and the exact status, headers and bytes are
    /// returned.
    pub async fn execute(
        &self,
        request: &NetworkRequest,
        deadline: Instant,
    ) -> std::result::Result<NetworkResponse, String> {
        const DEADLINE: &str = "network request exceeded the invocation deadline";
        let query = request
            .query
            .iter()
            .map(|pair| (pair.name.clone(), pair.value.clone()))
            .collect::<Vec<_>>();
        let headers = request
            .headers
            .iter()
            .map(|pair| (pair.name.clone(), pair.value.clone()))
            .collect::<Vec<_>>();
        let url = build_request_url(&request.url, &query).map_err(|error| format!("{error:#}"))?;
        let proxied_client = if self.policy == NetworkPolicy::PublicWeb {
            validate_public_target(&url).map_err(|error| format!("{error:#}"))?;
            let matched = self
                .public_proxied
                .as_ref()
                .filter(|(matcher, _)| matcher_intercepts(matcher, &url))
                .map(|(_, client)| client);
            if matched.is_some() {
                check_public_host(&url, deadline)
                    .await
                    .map_err(|error| format!("{error:#}"))?;
            }
            matched
        } else {
            None
        };
        let headers = build_headers(&headers).map_err(|error| format!("{error:#}"))?;
        if let Some(body) = &request.body {
            if body.len() > MAX_REQUEST_BODY_BYTES {
                return Err(format!(
                    "request body exceeds the limit of {MAX_REQUEST_BODY_BYTES} bytes"
                ));
            }
        }

        let timeout = deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Err(DEADLINE.to_string());
        }
        let cap = (request.max_response_bytes as usize).clamp(1, HARD_MAX_RESPONSE_BYTES);

        let client = proxied_client.unwrap_or(&self.client);
        let mut builder = client
            .request(
                request
                    .method
                    .parse::<wreq::Method>()
                    .map_err(|_| format!("invalid HTTP method `{}`", request.method))?,
                url.as_str(),
            )
            .timeout(timeout);
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }

        let response = tokio::time::timeout(timeout, builder.send())
            .await
            .map_err(|_| DEADLINE.to_string())?
            .map_err(|error| format!("HTTP request failed: {}", describe(&error)))?;
        let status = response.status().as_u16();
        let response_headers = response_headers(response.headers())?;

        // Stream with a hard cap. One byte past the cap marks truncation; the
        // remainder is discarded without being returned.
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let mut body = Vec::new();
        let mut truncated = false;
        use futures_util::StreamExt;
        let mut stream = response.bytes_stream();
        loop {
            let next = tokio::time::timeout(remaining(), stream.next())
                .await
                .map_err(|_| DEADLINE.to_string())?;
            match next {
                None => break,
                Some(Err(error)) => {
                    return Err(format!(
                        "HTTP response transfer failed: {}",
                        describe(&error)
                    ));
                }
                Some(Ok(chunk)) => {
                    if body.len() + chunk.len() <= cap {
                        body.extend_from_slice(&chunk);
                    } else {
                        let room = cap.saturating_sub(body.len());
                        body.extend_from_slice(&chunk[..room]);
                        truncated = true;
                        break;
                    }
                }
            }
        }
        Ok(NetworkResponse {
            status,
            headers: response_headers,
            body,
            truncated,
        })
    }
}

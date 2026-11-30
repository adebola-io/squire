//! Outbound WebSocket connections to the hosted service.
//!
//! The HTTP clients follow the environment's proxy settings, but a WebSocket
//! opened with `connect_async` connects directly. On a machine whose only way
//! out is a proxy (cloud sandboxes, many servers and corporate networks), the
//! device registered over HTTP and then never connected: the relay socket and
//! the controller's tunnel socket could not reach the service.
//!
//! These sockets use the same `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` /
//! `NO_PROXY` rules as the HTTP clients (hyper-util's matcher, which reqwest
//! also uses), open an HTTP CONNECT tunnel through the proxy, and run TLS and
//! the WebSocket handshake over it.
//!
//! They also trust the same certificates as the HTTP clients: the platform's
//! verifier, which on Linux reads the system store and `SSL_CERT_FILE` /
//! `SSL_CERT_DIR`. A proxy that inspects TLS with its own CA then works for
//! the sockets exactly when it works for HTTP.

use std::{
    error::Error as StdError,
    future::poll_fn,
    io,
    sync::{Arc, LazyLock},
};

use hyper::Uri;
use hyper_util::client::{
    legacy::connect::{proxy::Tunnel, HttpConnector},
    proxy::matcher::{Intercept, Matcher},
};
use rustls::ClientConfig;
use rustls_platform_verifier::ConfigVerifierExt;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    client_async_tls_with_config, connect_async_tls_with_config,
    tungstenite::{
        client::IntoClientRequest,
        handshake::client::{Request, Response},
        protocol::WebSocketConfig,
        Error as WsError,
    },
    Connector, MaybeTlsStream, WebSocketStream,
};
use tower::Service;

/// Builds a WebSocket upgrade request to `path` on the hosted service using a
/// bearer token already obtained from `account`.
pub(crate) fn ws_request(
    account: &crate::account::AccountManager,
    path: &str,
    token: &str,
) -> anyhow::Result<Request> {
    let mut url = account.endpoint(path)?;
    url.set_scheme(if url.scheme() == "https" { "wss" } else { "ws" })
        .ok();
    let mut request = url.as_str().into_client_request()?;
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {token}")
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid authorization header"))?,
    );
    Ok(request)
}

/// Builds a WebSocket upgrade request to `path` on the hosted service,
/// authenticated with this installation's bearer token.
pub(crate) async fn authed_request(
    account: &crate::account::AccountManager,
    path: &str,
) -> anyhow::Result<Request> {
    ws_request(account, path, &account.access_token().await?)
}

/// Proxy settings come from the environment Squire started in, read once.
static PROXY: LazyLock<Matcher> = LazyLock::new(Matcher::from_env);

/// TLS settings with the platform's verifier, built once.
static TLS: LazyLock<Result<Arc<ClientConfig>, rustls::Error>> =
    LazyLock::new(|| ClientConfig::with_platform_verifier().map(Arc::new));

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

type BoxError = Box<dyn StdError + Send + Sync>;

/// Connects a WebSocket to the hosted service, through the environment's
/// proxy when it applies to the URL and directly otherwise. A proxy failure is
/// an I/O error, so callers retry it like any network failure; only a response
/// from the service itself is a `WsError::Http`.
pub(crate) async fn connect(
    request: Request,
    config: WebSocketConfig,
) -> Result<(Socket, Response), WsError> {
    let tls = tls()?;
    let Some(proxy) = proxy_for(request.uri()) else {
        // Disable Nagle's algorithm so small interactive inputs, ACKs, and yamux
        // window updates never stall 40-100 ms behind TCP Delayed ACK.
        return connect_async_tls_with_config(request, Some(config), true, Some(tls)).await;
    };
    let stream = tunnel(&proxy, request.uri()).await.map_err(|error| {
        WsError::Io(io::Error::other(format!(
            "Could not connect through the proxy at {}: {error}",
            proxy_host(&proxy)
        )))
    })?;
    let _ = stream.set_nodelay(true);
    client_async_tls_with_config(request, stream, Some(config), Some(tls)).await
}

fn tls() -> Result<Connector, WsError> {
    match &*TLS {
        Ok(config) => Ok(Connector::Rustls(config.clone())),
        Err(error) => Err(WsError::Io(io::Error::other(format!(
            "Could not load this machine's TLS certificates: {error}"
        )))),
    }
}

/// The proxy for a `ws`/`wss` URL, asked as the `http`/`https` URL it
/// upgrades from: proxy settings name only those schemes.
fn proxy_for(uri: &Uri) -> Option<Intercept> {
    let scheme = match uri.scheme_str()? {
        "wss" => "https",
        "ws" => "http",
        _ => return None,
    };
    let authority = uri.authority()?;
    let target: Uri = format!("{scheme}://{authority}/").parse().ok()?;
    PROXY.intercept(&target)
}

/// A TCP connection to `target` through the proxy's CONNECT tunnel.
async fn tunnel(proxy: &Intercept, target: &Uri) -> Result<TcpStream, BoxError> {
    let mut connector = Tunnel::new(proxy.uri().clone(), HttpConnector::new());
    if let Some(auth) = proxy.basic_auth() {
        connector = connector.with_auth(auth.clone());
    }
    let host = target.host().ok_or("the service URL has no host")?;
    let port = target
        .port_u16()
        .unwrap_or(if target.scheme_str() == Some("ws") {
            80
        } else {
            443
        });
    let destination: Uri = format!("https://{host}:{port}").parse()?;
    poll_fn(|cx| connector.poll_ready(cx)).await?;
    let connection = connector.call(destination).await?;
    Ok(connection.into_inner())
}

/// The proxy's host and port, without any credentials, for messages.
fn proxy_host(proxy: &Intercept) -> String {
    let uri = proxy.uri();
    match (uri.host(), uri.port_u16()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        _ => "the configured proxy".to_string(),
    }
}

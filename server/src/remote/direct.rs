//! Direct peer-to-peer QUIC tunnel upgrade (bypasses the Cloudflare relay).
//!
//! Signaling (`POST /desktop/remote/direct-offer`) rides inside the already
//! mutually-authenticated `Noise_KK` relay tunnel. Both sides:
//!   1. Bind an ephemeral UDP socket and discover candidates (LAN IP + STUN
//!      reflexive public `ip:port` via RFC 5389 Binding Request).
//!   2. Generate an ephemeral Ed25519 self-signed X.509 certificate and
//!      exchange its SHA-256 fingerprint + a 16-byte UDP hole-punch token over
//!      the authenticated Noise tunnel.
//!   3. Exchange authenticated 21-byte UDP hole-punch packets so both NATs /
//!      cloud firewalls open symmetrically.
//!   4. Upgrade that exact UDP socket into a mutually-pinned TLS 1.3 QUIC
//!      connection (`quinn` + BBR congestion control), serving the same
//!      `desktop::tunnel_router` streams directly `Cloud VM <-> MacBook`.
//!
//! If UDP is blocked or symmetric NAT prevents direct reachability, this fails
//! quietly in ~2.5 s and the existing Cloudflare relay tunnel keeps running
//! with zero interruption.

use crate::{
    desktop::{self, Tunnelled},
    remote::pairing_string::PublicKey,
    state::AppState,
    util::{decode_hex, hex, json_error},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::{extract::State, http::StatusCode, response::IntoResponse, Extension, Json};
use hyper_util::rt::TokioIo;
use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    Endpoint, EndpointConfig, TransportConfig,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::aws_lc_rs as rustls_aws_lc,
    server::danger::{ClientCertVerified, ClientCertVerifier},
    CertificateError, DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{lookup_host, UdpSocket},
    sync::Semaphore,
    task::JoinSet,
    time::{interval, timeout, Instant},
};
use tokio_util::sync::CancellationToken;

/// Path mounted ONLY on `desktop::tunnel_router` for direct P2P signaling.
pub(crate) const DIRECT_OFFER_PATH: &str = "/desktop/remote/direct-offer";

const ALPN: &[u8] = b"squire-direct/1";
const SNI: &str = "squire.direct";
const PUNCH_MAGIC: &[u8; 4] = b"SQP1";
const PUNCH_CLIENT_REQ: u8 = 1;
const PUNCH_SERVER_REQ: u8 = 2;
const PUNCH_SERVER_ACK: u8 = 3;
const PUNCH_LEN: usize = 21;
const PUNCH_TIMEOUT: Duration = Duration::from_millis(2500);
const PUNCH_INTERVAL: Duration = Duration::from_millis(80);
const QUIC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const STUN_TIMEOUT: Duration = Duration::from_millis(700);
const STUN_MAGIC: u32 = 0x2112_A442;
const STUN_SERVERS: [&str; 2] = ["stun.cloudflare.com:3478", "stun.l.google.com:19302"];
const MAX_CANDIDATES: usize = 12;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DirectOffer {
    pub(crate) candidates: Vec<SocketAddr>,
    pub(crate) cert_sha256: String,
    pub(crate) punch_token: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DirectAnswer {
    pub(crate) candidates: Vec<SocketAddr>,
    pub(crate) cert_sha256: String,
}

/// Combined bidirectional QUIC stream implementing `tokio::io::{AsyncRead, AsyncWrite}`
/// so `hyper` serves/forwards HTTP/1.1 + WebSocket upgrades identically to `yamux::Stream`.
pub(crate) struct QuicBiStream {
    send: quinn::SendStream,
    recv: quinn::RecvStream,
}

impl QuicBiStream {
    pub(crate) fn new(send: quinn::SendStream, recv: quinn::RecvStream) -> Self {
        Self { send, recv }
    }
}

impl AsyncRead for QuicBiStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

impl AsyncWrite for QuicBiStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        <quinn::SendStream as AsyncWrite>::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        <quinn::SendStream as AsyncWrite>::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        <quinn::SendStream as AsyncWrite>::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

pub(crate) fn disabled() -> bool {
    if std::env::var("SQUIRE_DISABLE_DIRECT_P2P").as_deref() == Ok("1") {
        return true;
    }
    // Skip unsolicited UDP STUN/hole-punching when the environment routes traffic through a proxy.
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|var| std::env::var_os(var).is_some_and(|val| !val.is_empty()))
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn filter_candidates(candidates: Vec<SocketAddr>) -> Vec<SocketAddr> {
    candidates
        .into_iter()
        .filter(|addr| is_usable_candidate(*addr))
        .take(MAX_CANDIDATES)
        .collect()
}

fn into_quinn_endpoint(
    sock: UdpSocket,
    server_cfg: Option<quinn::ServerConfig>,
) -> Result<Endpoint> {
    let std_sock = sock.into_std()?;
    std_sock.set_nonblocking(true)?;
    Ok(Endpoint::new(
        EndpointConfig::default(),
        server_cfg,
        std_sock,
        Arc::new(quinn::TokioRuntime),
    )?)
}

// ---------------------------------------------------------------------------
// Target side: Axum handler on `tunnel_router` + background QUIC server
// ---------------------------------------------------------------------------

pub(crate) async fn handle_offer(
    State(state): State<AppState>,
    Extension(tunnelled): Extension<Tunnelled>,
    Json(offer): Json<DirectOffer>,
) -> impl IntoResponse {
    if disabled() {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "direct_disabled");
    }
    if tunnelled.cancel.is_cancelled() {
        return json_error(StatusCode::FORBIDDEN, "tunnel_revoked");
    }
    let Some(client_sha) = decode_hex::<32>(&offer.cert_sha256) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_cert_sha256");
    };
    let Some(token) = decode_hex::<16>(&offer.punch_token) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_punch_token");
    };
    let client_candidates = filter_candidates(offer.candidates);
    if client_candidates.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "no_candidates");
    }
    if tunnelled
        .direct_busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return json_error(StatusCode::TOO_MANY_REQUESTS, "direct_busy");
    }
    let busy_guard = BusyGuard(tunnelled.direct_busy.clone());

    let Ok(sock) = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).await else {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "udp_bind_failed");
    };
    let candidates = discover_candidates(&sock).await;
    if candidates.is_empty() {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "no_local_candidates");
    }
    let Ok(identity) = EphemeralIdentity::generate() else {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "cert_generation_failed");
    };
    let cert_sha256 = hex(&identity.sha256);

    tokio::spawn(async move {
        let _busy_guard = busy_guard;
        if let Err(error) = serve_direct_peer(
            state,
            tunnelled.controller,
            tunnelled.cancel,
            sock,
            identity,
            client_sha,
            token,
            client_candidates,
        )
        .await
        {
            tracing::debug!("Direct P2P QUIC server attempt ended: {error:#}");
        }
    });

    Json(DirectAnswer {
        candidates,
        cert_sha256,
    })
    .into_response()
}

#[allow(clippy::too_many_arguments)]
async fn serve_direct_peer(
    state: AppState,
    controller: PublicKey,
    cancel: CancellationToken,
    sock: UdpSocket,
    identity: EphemeralIdentity,
    client_sha: [u8; 32],
    token: [u8; 16],
    client_candidates: Vec<SocketAddr>,
) -> Result<()> {
    let peer_addr = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        res = punch(&sock, &token, &client_candidates, true) => res?,
    };
    let endpoint = into_quinn_endpoint(sock, Some(build_server_config(identity, client_sha)?))?;
    let conn = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            endpoint.close(0u32.into(), b"revoked");
            return Ok(());
        }
        res = async {
            let incoming = timeout(QUIC_HANDSHAKE_TIMEOUT, endpoint.accept())
                .await
                .context("direct QUIC accept timed out")?
                .context("direct QUIC endpoint closed")?;
            timeout(QUIC_HANDSHAKE_TIMEOUT, incoming)
                .await
                .context("direct QUIC handshake timed out")?
                .map_err(anyhow::Error::from)
        } => res?,
    };

    tracing::info!(
        "Direct P2P QUIC accepted from {peer_addr} (actual {}, rtt={}ms)",
        conn.remote_address(),
        conn.rtt().as_millis()
    );

    let router = desktop::tunnel_router(state, controller, cancel.clone(), false);
    let slots = Arc::new(Semaphore::new(crate::remote::tunnel::MAX_STREAMS));
    let mut tasks = JoinSet::new();
    let mut revoked = false;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                tracing::info!("Direct P2P QUIC session revoked");
                revoked = true;
                break;
            }
            stream = conn.accept_bi() => match stream {
                Ok((send, recv)) => {
                    if let Ok(permit) = slots.clone().try_acquire_owned() {
                        let router = router.clone();
                        let stream_cancel = cancel.clone();
                        tasks.spawn(async move {
                            let _permit = permit;
                            let service = hyper_util::service::TowerToHyperService::new(router);
                            let io = TokioIo::new(QuicBiStream::new(send, recv));
                            let fut = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, service)
                                .with_upgrades();
                            tokio::select! {
                                biased;
                                () = stream_cancel.cancelled() => {}
                                res = fut => {
                                    if let Err(error) = res {
                                        tracing::debug!("Direct QUIC stream ended: {error:#}");
                                    }
                                }
                            }
                        });
                    }
                }
                Err(error) => {
                    tracing::info!("Direct P2P QUIC session closed: {error}");
                    break;
                }
            },
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    tasks.abort_all();
    let reason: &[u8] = if revoked { b"revoked" } else { b"done" };
    conn.close(0u32.into(), reason);
    endpoint.close(0u32.into(), reason);
    Ok(())
}

// ---------------------------------------------------------------------------
// Controller side: punch + connect QUIC client
// ---------------------------------------------------------------------------

pub(crate) struct PreparedClient {
    sock: UdpSocket,
    identity: EphemeralIdentity,
    token: [u8; 16],
    pub(crate) offer: DirectOffer,
}

impl PreparedClient {
    pub(crate) async fn prepare() -> Result<Self> {
        let sock = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).await?;
        let candidates = discover_candidates(&sock).await;
        ensure!(
            !candidates.is_empty(),
            "no usable local/STUN UDP candidates"
        );
        let identity = EphemeralIdentity::generate()?;
        let token: [u8; 16] = rand::random();
        let offer = DirectOffer {
            candidates,
            cert_sha256: hex(&identity.sha256),
            punch_token: hex(&token),
        };
        Ok(Self {
            sock,
            identity,
            token,
            offer,
        })
    }

    pub(crate) async fn finish(
        self,
        answer: DirectAnswer,
    ) -> Result<(Endpoint, quinn::Connection)> {
        let server_sha =
            decode_hex::<32>(&answer.cert_sha256).context("target returned invalid cert_sha256")?;
        let target_candidates = filter_candidates(answer.candidates);
        ensure!(
            !target_candidates.is_empty(),
            "target returned no UDP candidates"
        );

        let peer_addr = punch(&self.sock, &self.token, &target_candidates, false).await?;

        let mut endpoint = into_quinn_endpoint(self.sock, None)?;
        endpoint.set_default_client_config(build_client_config(self.identity, server_sha)?);

        let conn = timeout(QUIC_HANDSHAKE_TIMEOUT, endpoint.connect(peer_addr, SNI)?)
            .await
            .context("direct QUIC connect timed out")??;
        Ok((endpoint, conn))
    }
}

// ---------------------------------------------------------------------------
// Authenticated UDP hole punching
// ---------------------------------------------------------------------------

fn make_punch_packet(token: &[u8; 16], kind: u8) -> [u8; PUNCH_LEN] {
    let mut pkt = [0u8; PUNCH_LEN];
    pkt[..4].copy_from_slice(PUNCH_MAGIC);
    pkt[4..20].copy_from_slice(token);
    pkt[20] = kind;
    pkt
}

fn parse_punch_packet(buf: &[u8], expected_token: &[u8; 16]) -> Option<u8> {
    if buf.len() != PUNCH_LEN || &buf[..4] != PUNCH_MAGIC {
        return None;
    }
    bool::from(buf[4..20].ct_eq(expected_token.as_slice())).then_some(buf[20])
}

async fn punch(
    sock: &UdpSocket,
    token: &[u8; 16],
    candidates: &[SocketAddr],
    is_server: bool,
) -> Result<SocketAddr> {
    let req = make_punch_packet(
        token,
        if is_server {
            PUNCH_SERVER_REQ
        } else {
            PUNCH_CLIENT_REQ
        },
    );
    let ack = make_punch_packet(token, PUNCH_SERVER_ACK);
    let role = if is_server { "server" } else { "client" };
    let deadline = Instant::now() + PUNCH_TIMEOUT;
    let mut tick = interval(PUNCH_INTERVAL);
    let mut buf = [0u8; 256];
    loop {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            bail!("{role} UDP hole-punch timed out");
        };
        tokio::select! {
            _ = tick.tick() => {
                for &addr in candidates {
                    let _ = sock.send_to(&req, addr).await;
                }
            }
            recv = timeout(rem, sock.recv_from(&mut buf)) => {
                let Ok(Ok((n, src))) = recv else {
                    bail!("{role} UDP hole-punch timed out");
                };
                match (is_server, parse_punch_packet(&buf[..n], token)) {
                    (true, Some(PUNCH_CLIENT_REQ)) => {
                        for _ in 0..3 {
                            let _ = sock.send_to(&ack, src).await;
                        }
                        return Ok(src);
                    }
                    (false, Some(PUNCH_SERVER_ACK)) => return Ok(src),
                    // Server reached us directly (possibly via NAT-mapped port); reply right back.
                    (false, Some(PUNCH_SERVER_REQ)) => {
                        let _ = sock.send_to(&req, src).await;
                    }
                    _ => {}
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Candidate discovery: LAN interface IP + RFC 5389 STUN reflexive IP:port
// ---------------------------------------------------------------------------

fn allow_loopback() -> bool {
    std::env::var("SQUIRE_DIRECT_ALLOW_LOOPBACK").as_deref() == Ok("1")
}

fn is_usable_candidate(addr: SocketAddr) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(ip) => {
            !(ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast())
                && (!ip.is_loopback() || allow_loopback())
        }
        IpAddr::V6(_) => false, // UDP socket is IPv4-bound (0.0.0.0:0).
    }
}

async fn discover_candidates(sock: &UdpSocket) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    let Ok(local) = sock.local_addr() else {
        return out;
    };
    let port = local.port();
    let mut push_unique = |addr: SocketAddr| {
        if !out.contains(&addr) {
            out.push(addr);
        }
    };

    // 1. Optional explicit public IP override (`SQUIRE_DIRECT_ADDR=1.2.3.4` or `1.2.3.4:port`).
    if let Ok(raw) = std::env::var("SQUIRE_DIRECT_ADDR") {
        let trimmed = raw.trim();
        if let Ok(addr) = trimmed.parse::<SocketAddr>() {
            push_unique(addr);
        } else if let Ok(ip) = trimmed.parse::<IpAddr>() {
            push_unique(SocketAddr::new(ip, port));
        }
    }

    // 2. Primary outbound LAN / VPC IPv4 address (no packets transmitted).
    if let Some(ip) = primary_local_ipv4() {
        push_unique(SocketAddr::new(IpAddr::V4(ip), port));
    }

    // 3. Optional loopback candidate for local same-machine benchmarks.
    if allow_loopback() {
        push_unique(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }

    // 4. Public reflexive IP:port via RFC 5389 STUN on the SAME UDP socket.
    if let Some(reflexive) = stun_discover(sock).await {
        push_unique(reflexive);
    }

    out.retain(|addr| is_usable_candidate(*addr));
    out
}

fn primary_local_ipv4() -> Option<Ipv4Addr> {
    let probe = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect(("1.1.1.1", 80)).ok()?;
    match probe.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

async fn stun_discover(sock: &UdpSocket) -> Option<SocketAddr> {
    let lookups = STUN_SERVERS
        .iter()
        .map(|&server| timeout(Duration::from_millis(350), lookup_host(server)));
    let resolved: Vec<SocketAddr> = futures_util::future::join_all(lookups)
        .await
        .into_iter()
        .filter_map(|res| res.ok()?.ok()?.find(|a| a.is_ipv4()))
        .collect();
    if resolved.is_empty() {
        return None;
    }

    let txid: [u8; 12] = rand::random();
    let mut req = [0u8; 20];
    req[0..2].copy_from_slice(&0x0001u16.to_be_bytes()); // Binding Request
    req[4..8].copy_from_slice(&STUN_MAGIC.to_be_bytes());
    req[8..20].copy_from_slice(&txid);

    for &addr in &resolved {
        let _ = sock.send_to(&req, addr).await;
    }

    let deadline = Instant::now() + STUN_TIMEOUT;
    let mut buf = [0u8; 512];
    while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
        match timeout(rem, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, _))) => {
                if let Some(addr) = parse_stun_response(&buf[..n], &txid) {
                    return Some(addr);
                }
            }
            _ => break,
        }
    }
    None
}

fn parse_stun_response(buf: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    if buf.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let magic = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if msg_type != 0x0101 || magic != STUN_MAGIC || &buf[8..20] != txid || buf.len() < 20 + msg_len
    {
        return None;
    }
    let mut offset = 20;
    let end = 20 + msg_len;
    let mut fallback = None;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[offset], buf[offset + 1]]);
        let attr_len = u16::from_be_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
        offset += 4;
        if offset + attr_len > end {
            break;
        }
        let val = &buf[offset..offset + attr_len];
        if matches!(attr_type, 0x0020 | 0x0001) && val.len() >= 8 && val[1] == 0x01 {
            let xor = attr_type == 0x0020;
            let port = u16::from_be_bytes([val[2], val[3]])
                ^ if xor { (STUN_MAGIC >> 16) as u16 } else { 0 };
            let raw_ip = u32::from_be_bytes([val[4], val[5], val[6], val[7]])
                ^ if xor { STUN_MAGIC } else { 0 };
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::from(raw_ip)), port);
            if xor {
                return Some(addr);
            }
            fallback = Some(addr);
        }
        offset += (attr_len + 3) & !3;
    }
    fallback
}

// ---------------------------------------------------------------------------
// QUIC TLS 1.3 config with mutually-pinned ephemeral Ed25519 certificates
// ---------------------------------------------------------------------------

struct EphemeralIdentity {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    sha256: [u8; 32],
}

impl EphemeralIdentity {
    fn generate() -> Result<Self> {
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| anyhow!("failed to generate ephemeral Ed25519 key"))?;
        let keypair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
            .map_err(|_| anyhow!("failed to parse generated Ed25519 key"))?;
        let cert_der = build_ed25519_self_signed_cert(&keypair);
        let sha256: [u8; 32] = Sha256::digest(&cert_der).into();
        Ok(Self {
            cert: CertificateDer::from(cert_der),
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8.as_ref().to_vec())),
            sha256,
        })
    }
}

fn quic_transport_config() -> Arc<TransportConfig> {
    let mut cfg = TransportConfig::default();
    cfg.max_concurrent_bidi_streams((crate::remote::tunnel::MAX_STREAMS as u32).into());
    cfg.max_concurrent_uni_streams(0u32.into());
    cfg.keep_alive_interval(Some(Duration::from_secs(10)));
    cfg.max_idle_timeout(Some(
        Duration::from_secs(30).try_into().expect("idle timeout"),
    ));
    cfg.stream_receive_window((2 * 1024 * 1024u32).into());
    cfg.receive_window((8 * 1024 * 1024u32).into());
    cfg.send_window(8 * 1024 * 1024);
    cfg.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    Arc::new(cfg)
}

fn build_server_config(
    identity: EphemeralIdentity,
    expected_client_sha: [u8; 32],
) -> Result<quinn::ServerConfig> {
    let provider = Arc::new(rustls_aws_lc::default_provider());
    let verifier = Arc::new(PinnedVerifier::new(expected_client_sha, provider.clone()));
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert], identity.key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    server.transport_config(quic_transport_config());
    Ok(server)
}

fn build_client_config(
    identity: EphemeralIdentity,
    expected_server_sha: [u8; 32],
) -> Result<quinn::ClientConfig> {
    let provider = Arc::new(rustls_aws_lc::default_provider());
    let verifier = Arc::new(PinnedVerifier::new(expected_server_sha, provider.clone()));
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert], identity.key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut client = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    client.transport_config(quic_transport_config());
    Ok(client)
}

#[derive(Debug)]
struct PinnedVerifier {
    expected: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl PinnedVerifier {
    fn new(expected: [u8; 32], provider: Arc<rustls::crypto::CryptoProvider>) -> Self {
        Self { expected, provider }
    }

    fn verify_pin(&self, end_entity: &CertificateDer<'_>) -> std::result::Result<(), TlsError> {
        let actual: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if bool::from(actual.ct_eq(&self.expected)) {
            Ok(())
        } else {
            Err(TlsError::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_12(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_13(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        self.verify_pin(end_entity)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        self.verify_12(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        self.verify_13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for PinnedVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> std::result::Result<ClientCertVerified, TlsError> {
        self.verify_pin(end_entity)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        self.verify_12(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        self.verify_13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

// ---------------------------------------------------------------------------
// Minimal RFC 5280 DER encoder for self-signed Ed25519 X.509 v3 certificate
// ---------------------------------------------------------------------------

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    out.push(tag);
    if body.len() < 0x80 {
        out.push(body.len() as u8);
    } else if body.len() <= 0xff {
        out.extend_from_slice(&[0x81, body.len() as u8]);
    } else {
        out.extend_from_slice(&[0x82, (body.len() >> 8) as u8, (body.len() & 0xff) as u8]);
    }
    out.extend_from_slice(body);
    out
}

fn der_seq(parts: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = parts.iter().flat_map(|p| p.iter().copied()).collect();
    der_tlv(0x30, &body)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 1);
    body.push(0x00); // 0 unused bits
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

fn build_ed25519_self_signed_cert(keypair: &Ed25519KeyPair) -> Vec<u8> {
    // OID 1.3.101.112 (id-Ed25519)
    let alg_ed25519 = der_seq(&[vec![0x06, 0x03, 0x2b, 0x65, 0x70]]);
    // [0] EXPLICIT INTEGER 2 (X.509 v3)
    let version = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));
    // Positive random 8-byte serial number
    let mut serial_bytes = rand::random::<[u8; 8]>();
    serial_bytes[0] = (serial_bytes[0] & 0x7f) | 0x01;
    let serial = der_tlv(0x02, &serial_bytes);
    // CN=squire
    let cn_atv = der_seq(&[vec![0x06, 0x03, 0x55, 0x04, 0x03], der_tlv(0x0c, b"squire")]);
    let name = der_seq(&[der_tlv(0x31, &cn_atv)]);
    // Validity: 2020-01-01 to 2099-12-31
    let validity = der_seq(&[
        der_tlv(0x17, b"200101000000Z"),
        der_tlv(0x18, b"20991231235959Z"),
    ]);
    // SubjectPublicKeyInfo
    let spki = der_seq(&[
        alg_ed25519.clone(),
        der_bit_string(keypair.public_key().as_ref()),
    ]);
    // [3] EXPLICIT Extensions: SAN dNSName "squire.direct"
    let san_seq = der_seq(&[der_tlv(0x82, SNI.as_bytes())]);
    let san_ext = der_seq(&[
        vec![0x06, 0x03, 0x55, 0x1d, 0x11], // OID 2.5.29.17 (subjectAltName)
        der_tlv(0x04, &san_seq),
    ]);
    let extensions = der_tlv(0xa3, &der_seq(&[san_ext]));

    let tbs = der_seq(&[
        version,
        serial,
        alg_ed25519.clone(),
        name.clone(),
        validity,
        name,
        spki,
        extensions,
    ]);
    let sig = keypair.sign(&tbs);
    der_seq(&[tbs, alg_ed25519, der_bit_string(sig.as_ref())])
}

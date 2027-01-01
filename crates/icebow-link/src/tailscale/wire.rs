//! Mutual TLS 1.3 (Ed25519 `host.key` / `device.key`) + `yamux` stream multiplexer over a TCP
//! stream (either from `icebow-tsnet` or direct OS Tailscale TCP).

use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use futures_util::future::poll_fn;
use iroh::{EndpointId, SecretKey};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::ring,
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf},
    sync::{mpsc, oneshot, watch},
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt};

const TSNET_ALPN: &[u8] = b"icebow/link/1";

const ED25519_OID: &str = "1.3.101.112";
const PKCS8_ED25519_PREFIX: [u8; 16] =
    [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const CLOSE_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_MAX_STREAMS: usize = 256;
const MAX_CONN_RECV_WINDOW: usize = DEFAULT_MAX_STREAMS * 256 * 1024;
const INBOUND_CHANNEL_CAP: usize = DEFAULT_MAX_STREAMS;

static NEXT_TSNET_CONN_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct CloseSignal {
    closed: AtomicBool,
    wakers: Mutex<Vec<Waker>>,
}

impl CloseSignal {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn register(&self, waker: &Waker) {
        if self.is_closed() {
            waker.wake_by_ref();
            return;
        }
        let mut list = self.wakers.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_closed() {
            drop(list);
            waker.wake_by_ref();
            return;
        }
        if !list.iter().any(|w| w.will_wake(waker)) {
            list.push(waker.clone());
        }
    }

    fn trigger(&self) {
        self.closed.store(true, Ordering::Release);
        let list = std::mem::take(&mut *self.wakers.lock().unwrap_or_else(|e| e.into_inner()));
        for waker in list {
            waker.wake();
        }
    }
}

fn ed25519_pkcs8_der(key: &SecretKey) -> Vec<u8> {
    let mut der = Vec::with_capacity(48);
    der.extend_from_slice(&PKCS8_ED25519_PREFIX);
    der.extend_from_slice(&key.to_bytes());
    der
}

fn self_signed_identity(key: &SecretKey) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>)> {
    let pk8 = ed25519_pkcs8_der(key);
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pk8.clone()));
    let key_pair =
        rcgen::KeyPair::from_der_and_sign_algo(&key_der, &rcgen::PKCS_ED25519).context("build Ed25519 key pair")?;
    let mut params = rcgen::CertificateParams::new(vec!["icebow.invalid".to_owned()])?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    let cert = params.self_signed(&key_pair).context("self-sign Ed25519 cert")?;
    Ok((cert.der().clone(), PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pk8))))
}

fn extract_ed25519_pubkey(cert: &CertificateDer<'_>) -> std::result::Result<EndpointId, RustlsError> {
    let (rem, parsed) = x509_parser::parse_x509_certificate(cert.as_ref())
        .map_err(|_| RustlsError::InvalidCertificate(CertificateError::BadEncoding))?;
    if !rem.is_empty() {
        return Err(RustlsError::InvalidCertificate(CertificateError::BadEncoding));
    }
    let spki = parsed.public_key();
    if spki.algorithm.algorithm.to_id_string() != ED25519_OID
        || spki.algorithm.parameters.is_some()
        || spki.subject_public_key.unused_bits != 0
    {
        return Err(RustlsError::InvalidCertificate(CertificateError::BadEncoding));
    }
    let bytes: [u8; 32] = spki
        .subject_public_key
        .data
        .as_ref()
        .try_into()
        .map_err(|_| RustlsError::InvalidCertificate(CertificateError::BadEncoding))?;
    EndpointId::from_bytes(&bytes).map_err(|_| RustlsError::InvalidCertificate(CertificateError::BadEncoding))
}

#[derive(Debug)]
struct IcebowServerVerifier {
    expected: EndpointId,
}

impl ServerCertVerifier for IcebowServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, RustlsError> {
        let actual = extract_ed25519_pubkey(end_entity)?;
        if actual != self.expected {
            return Err(RustlsError::InvalidCertificate(CertificateError::NotValidForName));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::PeerIncompatible(rustls::PeerIncompatible::Tls12NotOffered))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        if dss.scheme != SignatureScheme::ED25519 {
            return Err(RustlsError::PeerIncompatible(rustls::PeerIncompatible::NoSignatureSchemesInCommon));
        }
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct IcebowClientVerifier;

impl ClientCertVerifier for IcebowClientVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, RustlsError> {
        let _ = extract_ed25519_pubkey(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::PeerIncompatible(rustls::PeerIncompatible::Tls12NotOffered))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        if dss.scheme != SignatureScheme::ED25519 {
            return Err(RustlsError::PeerIncompatible(rustls::PeerIncompatible::NoSignatureSchemesInCommon));
        }
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

pub(crate) struct TsnetSend {
    inner: WriteHalf<Compat<yamux::Stream>>,
}

impl TsnetSend {
    pub(crate) async fn finish(&mut self) -> Result<()> {
        self.inner.shutdown().await?;
        Ok(())
    }
}

impl AsyncWrite for TsnetSend {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(crate) struct TsnetRecv {
    inner: ReadHalf<Compat<yamux::Stream>>,
    close_signal: Arc<CloseSignal>,
}

impl TsnetRecv {
    pub(crate) fn stop(&mut self) {}
}

impl AsyncRead for TsnetRecv {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.close_signal.is_closed() {
            return Poll::Ready(Ok(()));
        }
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(res) => Poll::Ready(res),
            Poll::Pending => {
                self.close_signal.register(cx.waker());
                if self.close_signal.is_closed() { Poll::Ready(Ok(())) } else { Poll::Pending }
            }
        }
    }
}

struct TsnetConnInner {
    id: u64,
    remote_id: EndpointId,
    #[allow(dead_code)]
    remote_label: Option<String>,
    open_tx: mpsc::Sender<oneshot::Sender<Result<yamux::Stream>>>,
    incoming_rx: tokio::sync::Mutex<mpsc::Receiver<yamux::Stream>>,
    close_tx: mpsc::Sender<String>,
    closed_tx: watch::Sender<Option<String>>,
    closed_rx: watch::Receiver<Option<String>>,
    close_signal: Arc<CloseSignal>,
}

impl Drop for TsnetConnInner {
    fn drop(&mut self) {
        self.closed_tx.send_if_modified(|cur| {
            if cur.is_none() {
                *cur = Some("dropped".to_owned());
                true
            } else {
                false
            }
        });
        self.close_signal.trigger();
        let _ = self.close_tx.try_send("dropped".to_owned());
    }
}

#[derive(Clone)]
pub(crate) struct TsnetConn {
    inner: Arc<TsnetConnInner>,
}

impl TsnetConn {
    pub(crate) fn id(&self) -> u64 {
        self.inner.id
    }

    pub(crate) fn remote_id(&self) -> EndpointId {
        self.inner.remote_id
    }

    pub(crate) fn close(&self, reason: &[u8]) {
        let text = String::from_utf8_lossy(reason).into_owned();
        self.inner.closed_tx.send_if_modified(|cur| {
            if cur.is_none() {
                *cur = Some(text.clone());
                true
            } else {
                false
            }
        });
        self.inner.close_signal.trigger();
        let _ = self.inner.close_tx.try_send(text);
    }

    pub(crate) fn close_reason(&self) -> Option<String> {
        self.inner.closed_rx.borrow().clone()
    }

    /// Becomes why this connection ended, once it has. It does not keep the connection.
    pub(crate) fn ends(&self) -> watch::Receiver<Option<String>> {
        self.inner.closed_rx.clone()
    }

    pub(crate) async fn closed(&self) {
        let mut rx = self.ends();
        while rx.borrow().is_none() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    pub(crate) async fn open_bi(&self) -> Result<(TsnetSend, TsnetRecv)> {
        if self.inner.close_signal.is_closed() {
            bail!("tsnet connection closed");
        }
        let (tx, rx) = oneshot::channel();
        self.inner.open_tx.send(tx).await.map_err(|_| anyhow::anyhow!("tsnet connection closed"))?;
        let stream = rx.await.map_err(|_| anyhow::anyhow!("tsnet connection closed"))??;
        Ok(split_yamux_stream(stream, self.inner.close_signal.clone()))
    }

    pub(crate) async fn accept_bi(&self) -> Result<(TsnetSend, TsnetRecv)> {
        let mut rx = self.inner.incoming_rx.lock().await;
        let stream = rx.recv().await.ok_or_else(|| anyhow::anyhow!("tsnet connection closed"))?;
        Ok(split_yamux_stream(stream, self.inner.close_signal.clone()))
    }
}

fn split_yamux_stream(stream: yamux::Stream, close_signal: Arc<CloseSignal>) -> (TsnetSend, TsnetRecv) {
    let (read, write) = tokio::io::split(stream.compat());
    (TsnetSend { inner: write }, TsnetRecv { inner: read, close_signal })
}

fn spawn_yamux<S>(
    stream: S,
    mode: yamux::Mode,
    remote_id: EndpointId,
    remote_label: Option<String>,
    max_streams: usize,
) -> TsnetConn
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut cfg = yamux::Config::default();
    cfg.set_max_num_streams(max_streams);
    cfg.set_max_connection_receive_window(Some(MAX_CONN_RECV_WINDOW));
    cfg.set_read_after_close(true);

    let mut conn = yamux::Connection::new(stream.compat(), cfg, mode);
    let (open_tx, mut open_rx) = mpsc::channel::<oneshot::Sender<Result<yamux::Stream>>>(64);
    let (incoming_tx, incoming_rx) = mpsc::channel::<yamux::Stream>(INBOUND_CHANNEL_CAP);
    let (close_tx, mut close_rx) = mpsc::channel::<String>(1);
    let (closed_tx, closed_rx) = watch::channel::<Option<String>>(None);
    let close_signal = Arc::new(CloseSignal::default());

    let task_closed_tx = closed_tx.clone();
    let task_signal = close_signal.clone();
    tokio::spawn(async move {
        let mut pending_opens: VecDeque<oneshot::Sender<Result<yamux::Stream>>> = VecDeque::new();
        let mut closing = false;
        let mut close_reason = String::from("closed");
        let mut close_deadline: Option<Pin<Box<tokio::time::Sleep>>> = None;

        let _ = poll_fn(|cx| {
            if !closing {
                match close_rx.poll_recv(cx) {
                    Poll::Ready(Some(reason)) => {
                        closing = true;
                        close_reason = reason;
                        close_deadline = Some(Box::pin(tokio::time::sleep(CLOSE_GRACE)));
                    }
                    Poll::Ready(None) => {
                        closing = true;
                        close_reason = "dropped".to_owned();
                        close_deadline = Some(Box::pin(tokio::time::sleep(CLOSE_GRACE)));
                    }
                    Poll::Pending => {}
                }
            }

            if closing {
                while let Some(reply) = pending_opens.pop_front() {
                    let _ = reply.send(Err(anyhow::anyhow!("connection closing")));
                }
                while let Poll::Ready(Some(reply)) = open_rx.poll_recv(cx) {
                    let _ = reply.send(Err(anyhow::anyhow!("connection closing")));
                }
                if conn.poll_close(cx).is_ready() {
                    return Poll::Ready(());
                }
                if let Some(deadline) = close_deadline.as_mut()
                    && deadline.as_mut().poll(cx).is_ready()
                {
                    return Poll::Ready(());
                }
                return Poll::Pending;
            }

            // Drain outbound stream open requests.
            while let Poll::Ready(req) = open_rx.poll_recv(cx) {
                match req {
                    Some(reply) => pending_opens.push_back(reply),
                    None => break,
                }
            }

            // Drive outbound stream creation while requests are queued.
            while !pending_opens.is_empty() {
                match conn.poll_new_outbound(cx) {
                    Poll::Ready(Ok(stream)) => {
                        if let Some(reply) = pending_opens.pop_front() {
                            let _ = reply.send(Ok(stream));
                        }
                    }
                    Poll::Ready(Err(err)) => {
                        close_reason = format!("yamux error: {err}");
                        while let Some(reply) = pending_opens.pop_front() {
                            let _ = reply.send(Err(anyhow::anyhow!("{err}")));
                        }
                        return Poll::Ready(());
                    }
                    Poll::Pending => break,
                }
            }

            // Continuously poll inbound frames so window updates, pings, and new streams progress.
            loop {
                match conn.poll_next_inbound(cx) {
                    Poll::Ready(Some(Ok(stream))) => {
                        if incoming_tx.try_send(stream).is_err() {
                            // Channel full or closed; drop excess stream cleanly.
                        }
                    }
                    Poll::Ready(Some(Err(err))) => {
                        close_reason = format!("yamux error: {err}");
                        while let Some(reply) = pending_opens.pop_front() {
                            let _ = reply.send(Err(anyhow::anyhow!("{err}")));
                        }
                        return Poll::Ready(());
                    }
                    Poll::Ready(None) => {
                        close_reason = "peer closed".to_owned();
                        while let Some(reply) = pending_opens.pop_front() {
                            let _ = reply.send(Err(anyhow::anyhow!("peer closed")));
                        }
                        return Poll::Ready(());
                    }
                    Poll::Pending => break,
                }
            }

            Poll::Pending
        })
        .await;

        task_signal.trigger();
        task_closed_tx.send_if_modified(|cur| {
            if cur.is_none() {
                *cur = Some(close_reason.clone());
                true
            } else {
                false
            }
        });
    });

    TsnetConn {
        inner: Arc::new(TsnetConnInner {
            id: NEXT_TSNET_CONN_ID.fetch_add(1, Ordering::Relaxed),
            remote_id,
            remote_label,
            open_tx,
            incoming_rx: tokio::sync::Mutex::new(incoming_rx),
            close_tx,
            closed_tx,
            closed_rx,
            close_signal,
        }),
    }
}

/// Performs mutual TLS 1.3 (client role) pinned to `expected_host` and starts a `yamux` client session.
pub(crate) async fn connect_mtls_yamux<S>(
    stream: S,
    local_key: &SecretKey,
    expected_host: EndpointId,
    remote_label: Option<String>,
) -> Result<TsnetConn>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let _ = ring::default_provider().install_default();
    let (cert, key_der) = self_signed_identity(local_key)?;
    let mut cfg = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(IcebowServerVerifier { expected: expected_host }))
        .with_client_auth_cert(vec![cert], key_der)?;
    cfg.alpn_protocols = vec![TSNET_ALPN.to_vec()];

    let connector = TlsConnector::from(Arc::new(cfg));
    let server_name = ServerName::try_from("icebow.invalid".to_owned()).expect("static DNS name");
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, connector.connect(server_name, stream))
        .await
        .context("tsnet TLS handshake timed out")?
        .context("tsnet TLS handshake failed")?;
    if tls.get_ref().1.alpn_protocol() != Some(TSNET_ALPN) {
        bail!("tsnet server did not negotiate expected ALPN");
    }

    Ok(spawn_yamux(tls, yamux::Mode::Client, expected_host, remote_label, DEFAULT_MAX_STREAMS))
}

/// Performs mutual TLS 1.3 (server role) accepting any valid Ed25519 client certificate (so
/// `Open::Pair` works before trust is established) and starts a `yamux` server session.
pub(crate) async fn accept_mtls_yamux<S>(
    stream: S,
    local_key: &SecretKey,
    remote_label: Option<String>,
) -> Result<TsnetConn>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let _ = ring::default_provider().install_default();
    let (cert, key_der) = self_signed_identity(local_key)?;
    let mut cfg = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(IcebowClientVerifier))
        .with_single_cert(vec![cert], key_der)?;
    cfg.alpn_protocols = vec![TSNET_ALPN.to_vec()];

    let acceptor = TlsAcceptor::from(Arc::new(cfg));
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream))
        .await
        .context("tsnet TLS accept timed out")?
        .context("tsnet TLS accept failed")?;
    if tls.get_ref().1.alpn_protocol() != Some(TSNET_ALPN) {
        bail!("tsnet client did not negotiate expected ALPN");
    }

    let peer_certs = tls.get_ref().1.peer_certificates().unwrap_or(&[]);
    let Some(first) = peer_certs.first() else {
        bail!("client presented no certificate");
    };
    let remote_id = extract_ed25519_pubkey(first).context("invalid client Ed25519 certificate")?;
    Ok(spawn_yamux(tls, yamux::Mode::Server, remote_id, remote_label, DEFAULT_MAX_STREAMS))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn mtls_yamux_authenticates_both_ed25519_identities_and_multiplexes() {
        let host_key = SecretKey::generate();
        let device_key = SecretKey::generate();
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);

        let host_pub = host_key.public();
        let device_pub = device_key.public();

        let (client_conn, server_conn) = tokio::try_join!(
            connect_mtls_yamux(client_io, &device_key, host_pub, Some("100.64.0.1:44330".into())),
            accept_mtls_yamux(server_io, &host_key, Some("100.64.0.2:55555".into())),
        )
        .unwrap();

        assert_eq!(client_conn.remote_id(), host_pub);
        assert_eq!(server_conn.remote_id(), device_pub);

        let srv = server_conn.clone();
        let echo_task = tokio::spawn(async move {
            let (mut s, mut r) = srv.accept_bi().await.unwrap();
            let mut buf = Vec::new();
            r.read_to_end(&mut buf).await.unwrap();
            s.write_all(&buf).await.unwrap();
            s.finish().await.unwrap();
        });

        let (mut cs, mut cr) = client_conn.open_bi().await.unwrap();
        cs.write_all(b"hello-yamux-half-close").await.unwrap();
        cs.finish().await.unwrap();

        let mut echoed = Vec::new();
        cr.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(echoed, b"hello-yamux-half-close");
        echo_task.await.unwrap();

        client_conn.close(b"done");
        assert_eq!(client_conn.close_reason().as_deref(), Some("done"));
        tokio::time::timeout(Duration::from_secs(2), server_conn.closed()).await.unwrap();
        assert!(server_conn.close_reason().is_some());
    }

    #[tokio::test]
    async fn local_close_wakes_parked_stream_reader_and_drop_closes_peer() {
        let host_key = SecretKey::generate();
        let device_key = SecretKey::generate();
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);

        let (client_conn, server_conn) = tokio::try_join!(
            connect_mtls_yamux(client_io, &device_key, host_key.public(), None),
            accept_mtls_yamux(server_io, &host_key, None),
        )
        .unwrap();

        let (mut _cs, mut cr) = client_conn.open_bi().await.unwrap();
        let read_task = tokio::spawn(async move {
            let mut buf = [0u8; 16];
            cr.read(&mut buf).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        client_conn.close(b"revoked");
        let n = tokio::time::timeout(Duration::from_secs(2), read_task).await.unwrap().unwrap().unwrap();
        assert_eq!(n, 0, "local close must immediately wake parked TsnetRecv::poll_read with EOF");

        drop(client_conn);
        tokio::time::timeout(Duration::from_secs(2), server_conn.closed()).await.unwrap();
    }

    #[tokio::test]
    async fn mtls_rejects_wrong_host_identity_pin() {
        let real_host = SecretKey::generate();
        let wrong_host = SecretKey::generate();
        let device_key = SecretKey::generate();
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);

        let server = tokio::spawn(async move { accept_mtls_yamux(server_io, &real_host, None).await });
        let client = connect_mtls_yamux(client_io, &device_key, wrong_host.public(), None).await;
        assert!(client.is_err(), "client must reject mismatched HostId certificate");
        let _ = server.await;
    }

    #[tokio::test]
    async fn yamux_inbound_burst_above_32_streams_never_drops_within_window() {
        let host_key = SecretKey::generate();
        let device_key = SecretKey::generate();
        let (client_io, server_io) = tokio::io::duplex(256 * 1024);

        let (client_conn, server_conn) = tokio::try_join!(
            connect_mtls_yamux(client_io, &device_key, host_key.public(), None),
            accept_mtls_yamux(server_io, &host_key, None),
        )
        .unwrap();

        const BURST: usize = 80;
        let mut client_readers = Vec::with_capacity(BURST);
        for idx in 0..BURST {
            let (mut cs, cr) = client_conn.open_bi().await.unwrap();
            cs.write_all(&(idx as u32).to_be_bytes()).await.unwrap();
            cs.finish().await.unwrap();
            client_readers.push((idx as u32, cr));
        }

        // Let the yamux background driver enqueue all 80 inbound streams before server calls accept_bi().
        tokio::time::sleep(Duration::from_millis(30)).await;

        for _ in 0..BURST {
            let (mut ss, mut sr) = tokio::time::timeout(Duration::from_secs(2), server_conn.accept_bi())
                .await
                .expect("inbound stream must not be dropped")
                .unwrap();
            let mut tag = [0u8; 4];
            sr.read_exact(&mut tag).await.unwrap();
            ss.write_all(&tag).await.unwrap();
            ss.finish().await.unwrap();
        }

        for (expected, mut cr) in client_readers {
            let mut echoed = [0u8; 4];
            tokio::time::timeout(Duration::from_secs(2), cr.read_exact(&mut echoed)).await.unwrap().unwrap();
            assert_eq!(u32::from_be_bytes(echoed), expected);
        }

        client_conn.close(b"done");
    }

    #[tokio::test]
    async fn large_payload_above_two_megabytes_streams_cleanly_over_tsnet_yamux() {
        let host_key = SecretKey::generate();
        let device_key = SecretKey::generate();
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);

        let (client_conn, server_conn) = tokio::try_join!(
            connect_mtls_yamux(client_io, &device_key, host_key.public(), None),
            accept_mtls_yamux(server_io, &host_key, None),
        )
        .unwrap();

        let payload: Vec<u8> = (0..(2 * 1024 * 1024 + 4096)).map(|i| (i % 251) as u8).collect();
        let expected = payload.clone();

        let srv = server_conn.clone();
        let sender = tokio::spawn(async move {
            let (mut s, mut r) = srv.accept_bi().await.unwrap();
            let mut req = [0u8; 4];
            r.read_exact(&mut req).await.unwrap();
            assert_eq!(&req, b"snap");
            s.write_all(&payload).await.unwrap();
            s.finish().await.unwrap();
        });

        let (mut cs, mut cr) = client_conn.open_bi().await.unwrap();
        cs.write_all(b"snap").await.unwrap();
        cs.flush().await.unwrap();
        let mut got = Vec::with_capacity(expected.len());
        tokio::time::timeout(Duration::from_secs(5), cr.read_to_end(&mut got))
            .await
            .expect("2+ MiB snapshot transfer must not stall in yamux")
            .unwrap();
        sender.await.unwrap();
        assert_eq!(got.len(), expected.len());
        assert_eq!(got, expected);

        client_conn.close(b"done");
    }
}

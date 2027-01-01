//! Mutual TLS 1.3 between two Ed25519 identities (`host.key`, `device.key`).

use std::{sync::Arc, time::Duration};

use anyhow::{Context as _, Result, bail};
use iroh::{EndpointId, SecretKey};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::ring,
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, TlsConnector, client, server};

const TSNET_ALPN: &[u8] = b"icebow/link/1";

const ED25519_OID: &str = "1.3.101.112";
const PKCS8_ED25519_PREFIX: [u8; 16] =
    [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);

/// Shakes hands as the one that dialed, with `host` and nobody else.
pub(super) async fn connect<S>(stream: S, key: &SecretKey, host: EndpointId) -> Result<client::TlsStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let _ = ring::default_provider().install_default();
    let (cert, key_der) = self_signed_identity(key)?;
    let mut cfg = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(IcebowServerVerifier { expected: host }))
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
    Ok(tls)
}

/// Shakes hands as the host, and tells with whom. Any Ed25519 identity will do, so that `Open::Pair`
/// works before there is trust.
pub(super) async fn accept<S>(stream: S, key: &SecretKey) -> Result<(server::TlsStream<S>, EndpointId)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let _ = ring::default_provider().install_default();
    let (cert, key_der) = self_signed_identity(key)?;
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
    let Some(first) = tls.get_ref().1.peer_certificates().and_then(<[_]>::first) else {
        bail!("client presented no certificate");
    };
    let device = extract_ed25519_pubkey(first).context("invalid client Ed25519 certificate")?;
    Ok((tls, device))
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

fn verify_ed25519(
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
        verify_ed25519(message, cert, dss)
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
        verify_ed25519(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

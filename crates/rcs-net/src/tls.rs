use crate::quic_rate::MediaRateConfig;
use anyhow::{Context, Result};
use quinn::{ClientConfig, ServerConfig, TransportConfig, VarInt};
use rcs_protocol::ALPN_RCS;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::sync::Arc;
use std::time::Duration;

fn low_latency_transport() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(15).try_into().unwrap()));
    transport.keep_alive_interval(Some(Duration::from_secs(3)));
    transport.datagram_receive_buffer_size(Some(8 * 1024 * 1024));
    transport.datagram_send_buffer_size(8 * 1024 * 1024);
    transport.max_concurrent_bidi_streams(VarInt::from_u32(16));
    transport.max_concurrent_uni_streams(VarInt::from_u32(16));
    transport
}

/// How much a client may send before the host has read it, until it proved the password.
const LOGIN_WINDOW: u32 = 64 * 1024;

/// Lifts the limits that hold until a client has proved the password.
pub(crate) fn trust(conn: &quinn::Connection) {
    conn.set_receive_window(VarInt::MAX);
}

/// Generates a self-signed TLS 1.3 server configuration for direct/Tailscale P2P QUIC sessions.
pub fn make_server_config() -> Result<ServerConfig> {
    let cert = rcgen::generate_simple_self_signed(vec![
        "rcs.local".to_string(),
        "localhost".to_string(),
    ])
    .context("generate self-signed certificate")?;

    let cert_der = CertificateDer::from(cert.cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()));

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut server_crypto = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("rustls server protocol versions")?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .context("rustls single cert")?;
    server_crypto.alpn_protocols = vec![ALPN_RCS.to_vec()];

    let quic_crypto = quinn::crypto::rustls::QuicServerConfig::try_from(server_crypto)
        .context("quinn server crypto")?;
    let mut server_config = ServerConfig::with_crypto(Arc::new(quic_crypto));
    // The host sends the media, so its sending rate follows the bandwidth estimate.
    let mut transport = low_latency_transport();
    // Everything a client sends without a login has to fit in little memory. Clients open one
    // stream, and the tools raise that limit themselves. Datagrams only carry reports.
    transport.receive_window(LOGIN_WINDOW.into());
    transport.max_concurrent_bidi_streams(1u32.into());
    transport.max_concurrent_uni_streams(0u32.into());
    transport.datagram_receive_buffer_size(Some(LOGIN_WINDOW as usize));
    transport.congestion_controller_factory(Arc::new(MediaRateConfig::default()));
    server_config.transport_config(Arc::new(transport));
    Ok(server_config)
}

#[derive(Debug)]
struct SkipServerVerification(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for SkipServerVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Builds a QUIC client config (TLS 1.3 encrypted, authenticated via RCS session token in Hello).
pub fn make_client_config() -> Result<ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut client_crypto = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .context("rustls client protocol versions")?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SkipServerVerification(provider)))
        .with_no_client_auth();
    client_crypto.alpn_protocols = vec![ALPN_RCS.to_vec()];

    let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(client_crypto)
        .context("quinn client crypto")?;
    let mut client_config = ClientConfig::new(Arc::new(quic_crypto));
    client_config.transport_config(Arc::new(low_latency_transport()));
    Ok(client_config)
}

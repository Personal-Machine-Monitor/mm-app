//! TLS 1.3 with pinned peers instead of certificate authorities (docs/architecture.md §5).
//!
//! Both verifiers below decide trust by node ID only. They still delegate the handshake
//! signature check to rustls, which proves the peer holds the key in the certificate it showed;
//! without that, anyone could replay a pinned peer's certificate.

use std::fmt;
use std::sync::Arc;

use anyhow::Result;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, CommonState, DigitallySignedStruct, DistinguishedName, Error,
    ServerConfig, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

use crate::pairing::{CERT_NAME, Identity, NodeId};

/// Decides which client node IDs may complete a handshake with the host: pinned peers, plus
/// anyone while a pairing window is open (handlers then restrict those to `/v1/pair`).
pub type Admit = Arc<dyn Fn(&NodeId) -> bool + Send + Sync>;

/// What an agent accepts from the host it dials.
#[derive(Debug, Clone, Copy)]
pub enum Expect {
    Pinned(NodeId),
    /// Pairing only: the SPAKE2 exchange that follows authenticates the peer, and the caller
    /// pins whatever certificate this session showed.
    Pairing,
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn server_config(me: &Identity, admit: Admit) -> Result<Arc<ServerConfig>> {
    let provider = provider();
    let verifier = Arc::new(PinnedClients {
        admit,
        provider: provider.clone(),
    });
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![me.cert.clone()], me.key())?;
    Ok(Arc::new(config))
}

pub fn client_config(me: &Identity, expect: Expect) -> Result<Arc<ClientConfig>> {
    let provider = provider();
    let verifier = Arc::new(PinnedServer {
        expect,
        provider: provider.clone(),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        // not "skip verification": PinnedServer verifies, against a pin instead of a CA
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![me.cert.clone()], me.key())?;
    Ok(Arc::new(config))
}

/// The name a client sends; meaningless here, since servers are pinned by node ID.
pub fn server_name() -> ServerName<'static> {
    ServerName::try_from(CERT_NAME).expect("valid DNS name")
}

/// The node ID of the other side of a completed handshake.
pub fn peer_id(conn: &CommonState) -> Option<NodeId> {
    conn.peer_certificates()?.first().map(NodeId::of)
}

fn not_paired() -> Error {
    Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure)
}

struct PinnedClients {
    admit: Admit,
    provider: Arc<CryptoProvider>,
}

impl fmt::Debug for PinnedClients {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("PinnedClients")
    }
}

impl ClientCertVerifier for PinnedClients {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer,
        _intermediates: &[CertificateDer],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if (self.admit)(&NodeId::of(end_entity)) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(not_paired())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct PinnedServer {
    expect: Expect,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer,
        _intermediates: &[CertificateDer],
        _server_name: &ServerName,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        match self.expect {
            Expect::Pinned(id) if NodeId::of(end_entity) != id => Err(not_paired()),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use rustls::client::ResolvesClientCert;
    use rustls::sign::CertifiedKey;
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;

    fn only(id: NodeId) -> Admit {
        Arc::new(move |peer| *peer == id)
    }

    /// Returns what the server concluded about the client, and whether the client accepted the
    /// server. In TLS 1.3 the client finishes before the server has judged its certificate, so
    /// the server's side is the authoritative result for client checks.
    async fn handshake(
        server: Arc<ServerConfig>,
        client: Arc<ClientConfig>,
    ) -> (Result<NodeId, String>, Result<(), String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_side = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            match TlsAcceptor::from(server).accept(tcp).await {
                Ok(tls) => Ok(peer_id(tls.get_ref().1).unwrap()),
                Err(e) => Err(e.to_string()),
            }
        });
        let tcp = TcpStream::connect(addr).await.unwrap();
        let client_side = match TlsConnector::from(client).connect(server_name(), tcp).await {
            Ok(mut tls) => {
                let _ = tls.read(&mut [0; 1]).await; // let any alert from the server arrive
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        };
        (server_side.await.unwrap(), client_side)
    }

    #[tokio::test]
    async fn a_pinned_client_connects() {
        let (host, agent) = (Identity::ephemeral(), Identity::ephemeral());
        let server = server_config(&host, only(agent.id)).unwrap();
        let client = client_config(&agent, Expect::Pinned(host.id)).unwrap();
        let (server_saw, client_ok) = handshake(server, client).await;
        assert_eq!(server_saw, Ok(agent.id));
        assert_eq!(client_ok, Ok(()));
    }

    #[tokio::test]
    async fn an_unpaired_client_is_refused_during_the_handshake() {
        let (host, agent, stranger) = (
            Identity::ephemeral(),
            Identity::ephemeral(),
            Identity::ephemeral(),
        );
        let server = server_config(&host, only(agent.id)).unwrap();
        let client = client_config(&stranger, Expect::Pinned(host.id)).unwrap();
        let (server_saw, _) = handshake(server, client).await;
        assert!(server_saw.is_err(), "stranger got in: {server_saw:?}");
    }

    #[tokio::test]
    async fn a_client_cannot_impersonate_a_pinned_peer_without_its_key() {
        let (host, victim, attacker) = (
            Identity::ephemeral(),
            Identity::ephemeral(),
            Identity::ephemeral(),
        );
        // the attacker presents the victim's (public) certificate but can only sign with its own key
        let attacker_key = provider()
            .key_provider
            .load_private_key(attacker.key())
            .unwrap();
        let forged = Arc::new(CertifiedKey::new(vec![victim.cert.clone()], attacker_key));

        #[derive(Debug)]
        struct Present(Arc<CertifiedKey>);
        impl ResolvesClientCert for Present {
            fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
                Some(self.0.clone())
            }
            fn has_certs(&self) -> bool {
                true
            }
        }
        let client = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedServer {
                expect: Expect::Pinned(host.id),
                provider: provider(),
            }))
            .with_client_cert_resolver(Arc::new(Present(forged)));

        let server = server_config(&host, only(victim.id)).unwrap();
        let (server_saw, _) = handshake(server, Arc::new(client)).await;
        assert!(
            server_saw.is_err(),
            "impersonation succeeded: {server_saw:?}"
        );
    }

    #[tokio::test]
    async fn an_agent_refuses_a_host_that_is_not_its_pinned_one() {
        let (host, impostor, agent) = (
            Identity::ephemeral(),
            Identity::ephemeral(),
            Identity::ephemeral(),
        );
        let server = server_config(&impostor, Arc::new(|_| true)).unwrap();
        let client = client_config(&agent, Expect::Pinned(host.id)).unwrap();
        let (_, client_ok) = handshake(server, client).await;
        assert!(client_ok.is_err(), "agent accepted the wrong host");
    }

    #[tokio::test]
    async fn pairing_mode_accepts_any_host_and_reports_who_it_was() {
        let (host, agent) = (Identity::ephemeral(), Identity::ephemeral());
        let server = server_config(&host, Arc::new(|_| true)).unwrap();
        let client = client_config(&agent, Expect::Pairing).unwrap();
        let (server_saw, client_ok) = handshake(server, client).await;
        assert_eq!(server_saw, Ok(agent.id));
        assert_eq!(client_ok, Ok(()));
    }
}

//! This node's long-term identity: an Ed25519 key, a self-signed certificate, and the node ID
//! derived from it (docs/architecture.md §5).

use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result};
use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Name in every node certificate. Nothing checks it: peers are pinned by node ID, not by name.
pub const CERT_NAME: &str = "mm-node";

/// SHA-256 of the node's certificate. The certificate is generated once and never reissued, so
/// this is stable for the node's lifetime; every TLS handshake proves the peer holds its key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId([u8; 32]);

impl NodeId {
    pub fn of(cert: &CertificateDer) -> Self {
        let digest = ring::digest::digest(&ring::digest::SHA256, cert.as_ref());
        let mut id = [0; 32];
        id.copy_from_slice(digest.as_ref());
        Self(id)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// For people: `3F2A-9C1E`.
    pub fn short(&self) -> String {
        let b = &self.0;
        format!("{:02X}{:02X}-{:02X}{:02X}", b[0], b[1], b[2], b[3])
    }
}

/// Full lowercase hex: file names, the API, logs that need to be exact.
impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.short())
    }
}

impl FromStr for NodeId {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        anyhow::ensure!(s.len() == 64 && s.is_ascii(), "a node ID is 64 hex digits");
        let mut id = [0; 32];
        for (i, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                .context("a node ID is 64 hex digits")?;
        }
        Ok(Self(id))
    }
}

impl Serialize for NodeId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

pub struct Identity {
    pub id: NodeId,
    pub cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl Identity {
    /// Loads `node.crt`/`node.key` from `dir`, creating them on first run.
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let (cert_path, key_path) = (dir.join("node.crt"), dir.join("node.key"));
        match (cert_path.exists(), key_path.exists()) {
            (true, true) => {
                let cert = fs::read(&cert_path)
                    .with_context(|| format!("can't read {}", cert_path.display()))?;
                let key = fs::read(&key_path)
                    .with_context(|| format!("can't read {}", key_path.display()))?;
                return Self::from_pem(&cert, &key);
            }
            (false, false) => {}
            // never replace half an identity: a new one breaks every pairing, and the missing
            // file may be restorable from a backup
            (has_cert, _) => {
                let (found, missing) = if has_cert {
                    (&cert_path, &key_path)
                } else {
                    (&key_path, &cert_path)
                };
                anyhow::bail!(
                    "{} is missing but {} is there. Restore it from a backup, or delete {} to \
                     start as a new machine (it will need pairing again)",
                    missing.display(),
                    found.display(),
                    found.display()
                );
            }
        }
        let (cert, key) = new_pem()?;
        fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
        write_private(&key_path, key.as_bytes())?;
        fs::write(&cert_path, &cert)?;
        let me = Self::from_pem(cert.as_bytes(), key.as_bytes())?;
        tracing::info!(node = %me.id.short(), "created this node's identity");
        Ok(me)
    }

    fn from_pem(cert: &[u8], key: &[u8]) -> Result<Self> {
        let cert = CertificateDer::from_pem_slice(cert).context("invalid node.crt")?;
        let key = PrivateKeyDer::from_pem_slice(key).context("invalid node.key")?;
        Ok(Self {
            id: NodeId::of(&cert),
            cert,
            key,
        })
    }

    pub fn key(&self) -> PrivateKeyDer<'static> {
        self.key.clone_key()
    }

    /// A throwaway identity for tests.
    #[cfg(test)]
    pub fn ephemeral() -> Self {
        let (cert, key) = new_pem().unwrap();
        Self::from_pem(cert.as_bytes(), key.as_bytes()).unwrap()
    }
}

fn new_pem() -> Result<(String, String)> {
    let key = KeyPair::generate_for(&PKCS_ED25519)?;
    let cert = CertificateParams::new(vec![CERT_NAME.into()])?.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// Owner-only on Unix. On Windows the file inherits the data directory's ACL (LocalService and
/// Administrators; set by `install`). Written beside and renamed into place, so a crash or a
/// full disk leaves the old file whole rather than a torn one.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&tmp)
        .with_context(|| format!("can't write {}", tmp.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path).with_context(|| format!("can't write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_persists_across_restarts() {
        let dir = std::env::temp_dir().join(format!("mm-identity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let first = Identity::load_or_create(&dir).unwrap();
        let again = Identity::load_or_create(&dir).unwrap();
        assert_eq!(first.id, again.id);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("node.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "node.key must be owner-only");
        }
        // half an identity is an error, never a silent new key
        fs::remove_file(dir.join("node.crt")).unwrap();
        assert!(Identity::load_or_create(&dir).is_err());
        assert!(dir.join("node.key").exists(), "the key must survive");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn node_id_round_trips_and_formats() {
        let id = Identity::ephemeral().id;
        assert_eq!(id.to_string().parse::<NodeId>().unwrap(), id);
        assert_eq!(id.short().len(), 9);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<NodeId>(&json).unwrap(), id);
        assert!("not-hex".parse::<NodeId>().is_err());
        assert_ne!(Identity::ephemeral().id, id);
    }
}

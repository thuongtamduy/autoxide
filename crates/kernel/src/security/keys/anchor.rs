//! Checkpoints of the audit chain sent outside the database (design G13 §3.3): `{tenant, sequence, chain_hash, at}`
//! signed with Ed25519 under the tenant's `sign` key (a [`DataKey`](super::DataKey) of kind
//! [`KeyKind::Sign`](super::KeyKind::Sign), wrapped with the installation key). An [`AuditAnchor`] keeps them where
//! whoever can write to the database cannot rewrite them (a write-once bucket, the tenant's own system, a
//! timestamping service): deleting the tail of the chain, or rebuilding it, before a checkpoint then shows.
//!
//! A checkpoint holds no personal data: only a sequence number and hashes.

use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::aead::framed;
use super::store::DataKey;
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::time::{Precision, Timestamp};

/// One signed checkpoint of a tenant's audit chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Checkpoint {
    /// Format of the checkpoint (`autoxide.audit.checkpoint.v1`).
    pub format: String,
    pub tenant: TenantId,
    /// Sequence number of the last chain entry covered.
    pub sequence: i64,
    /// Chain hash of that entry (the empty string for an empty chain).
    pub chain_hash: String,
    /// When the checkpoint was made.
    pub at: Timestamp,
    /// Id of the `sign` key.
    pub key_id: Uuid,
    /// Ed25519 public key, hex.
    pub public_key: String,
    /// Ed25519 signature over the fields above, hex.
    pub signature: String,
}

const FORMAT: &str = "autoxide.audit.checkpoint.v1";

impl Checkpoint {
    /// Signs a checkpoint of (`sequence`, `chain_hash`) of `tenant` with `key` (32 bytes used as the Ed25519 seed).
    pub fn sign(
        tenant: TenantId,
        sequence: i64,
        chain_hash: &str,
        at: Timestamp,
        key: &DataKey,
    ) -> Result<Self, Error> {
        let pair = key_pair(key)?;
        let message = message(tenant, sequence, chain_hash, at, key.id());
        Ok(Checkpoint {
            format: FORMAT.to_owned(),
            tenant,
            sequence,
            chain_hash: chain_hash.to_owned(),
            at,
            key_id: key.id(),
            public_key: hex(pair.public_key().as_ref()),
            signature: hex(pair.sign(&message).as_ref()),
        })
    }

    /// Whether the signature is valid AND made by `key` (the public key derived from it matches): a checkpoint signed
    /// by any other key — someone else's, or one made up — is refused.
    pub fn is_signed_by(&self, key: &DataKey) -> bool {
        let Ok(pair) = key_pair(key) else { return false };
        if self.format != FORMAT || key.id() != self.key_id {
            return false;
        }
        let public = pair.public_key().as_ref();
        if hex(public) != self.public_key {
            return false;
        }
        let Some(signature) = unhex(&self.signature) else { return false };
        let message = message(self.tenant, self.sequence, &self.chain_hash, self.at, self.key_id);
        UnparsedPublicKey::new(&ED25519, public).verify(&message, &signature).is_ok()
    }
}

/// Where checkpoints are kept, outside the database. Implemented by a connector module (`context.provide::<dyn
/// AuditAnchor>(…)`); `audit` also has a built-in directory store. Every method may run on several servers at once.
#[async_trait::async_trait]
pub trait AuditAnchor: Send + Sync + 'static {
    /// Short name for logs and `autoxide doctor` (`directory`, `s3-object-lock`…).
    fn name(&self) -> &'static str;

    /// Stores `checkpoint` for good. Storing a checkpoint again for the same tenant and sequence with the same chain
    /// hash (a retry, or two servers) is not an error, even with another `at` or signature; another chain hash for
    /// the same sequence is.
    async fn publish(&self, checkpoint: &Checkpoint) -> Result<(), Error>;

    /// Every tenant that has at least one checkpoint here (also tenants whose chain is gone from the database).
    async fn tenants(&self) -> Result<Vec<TenantId>, Error>;

    /// Every checkpoint of `tenant`, oldest first (by sequence).
    async fn checkpoints(&self, tenant: TenantId) -> Result<Vec<Checkpoint>, Error>;

    /// The newest checkpoint of `tenant`. The default reads them all.
    async fn latest(&self, tenant: TenantId) -> Result<Option<Checkpoint>, Error> {
        Ok(self.checkpoints(tenant).await?.into_iter().max_by_key(|checkpoint| checkpoint.sequence))
    }
}

fn key_pair(key: &DataKey) -> Result<Ed25519KeyPair, Error> {
    Ed25519KeyPair::from_seed_unchecked(key.bytes())
        .map_err(|_| Error::internal("cannot load an Ed25519 signing key"))
}

fn message(tenant: TenantId, sequence: i64, chain_hash: &str, at: Timestamp, key: Uuid) -> Vec<u8> {
    let at = at.to_rfc3339_opts(Precision::Micros, true);
    framed(&[
        FORMAT.as_bytes(),
        tenant.as_uuid().as_bytes(),
        &sequence.to_be_bytes(),
        chain_hash.as_bytes(),
        at.as_bytes(),
        key.as_bytes(),
    ])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ky_va_kiem_checkpoint() {
        let tenant = TenantId::from_uuid(Uuid::now_v7());
        let key = DataKey::for_tests(Uuid::now_v7(), [7; 32]);
        let other = DataKey::for_tests(Uuid::now_v7(), [8; 32]);
        let at = Timestamp::now();
        let checkpoint = Checkpoint::sign(tenant, 12, "abc", at, &key).unwrap();
        assert!(checkpoint.is_signed_by(&key));
        assert!(!checkpoint.is_signed_by(&other), "khoá khác");
        let json = serde_json::to_string(&checkpoint).unwrap();
        let back: Checkpoint = serde_json::from_str(&json).unwrap();
        assert!(back.is_signed_by(&key), "qua JSON vẫn kiểm được");
        for forged in [
            Checkpoint { sequence: 13, ..checkpoint.clone() },
            Checkpoint { chain_hash: "abd".to_owned(), ..checkpoint.clone() },
            Checkpoint { tenant: TenantId::from_uuid(Uuid::now_v7()), ..checkpoint.clone() },
            Checkpoint { signature: "00".repeat(64), ..checkpoint.clone() },
        ] {
            assert!(!forged.is_signed_by(&key), "{forged:?}");
        }
        // Chữ ký của khoá khác kèm khoá công khai của nó: vẫn bị từ chối vì không phải khoá của khách.
        let made_up = Checkpoint::sign(tenant, 12, "abc", at, &other).unwrap();
        assert!(!Checkpoint { key_id: key.id(), ..made_up }.is_signed_by(&key));
    }
}

//! AES-256-GCM with a list of keys (current first, then older ones) and raw-byte associated data: the
//! building block for wrapping keys with other keys. Stored format `<prefix>:<key_id>:<base64url(nonce ||
//! ciphertext || tag)>`. Unlike [`crate::secret::Sealer`], a value without the prefix is an error, never
//! "old plaintext": a wrapped key is never stored in the clear.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::Error;

/// Encryptor with a current key and older keys (to open what they wrapped).
pub(crate) struct Aead {
    prefix: &'static str,
    // Khoá đầu tiên là khoá hiện tại.
    keys: Vec<(String, LessSafeKey)>,
}

impl std::fmt::Debug for Aead {
    // Không bao giờ in khoá.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ids: Vec<&str> = self.keys.iter().map(|(id, _)| id.as_str()).collect();
        f.debug_struct("Aead").field("prefix", &self.prefix).field("key_ids", &ids).finish()
    }
}

impl Aead {
    /// `prefix` names the format (e.g. `kek:v1`); `current` encrypts, every key in `previous` still opens.
    pub(crate) fn new(
        prefix: &'static str,
        current: &[u8; 32],
        previous: &[[u8; 32]],
    ) -> Result<Self, Error> {
        let mut keys: Vec<(String, LessSafeKey)> = Vec::new();
        for key in std::iter::once(current).chain(previous) {
            let id = key_id(key);
            if keys.iter().any(|(known, _)| *known == id) {
                continue;
            }
            let unbound = UnboundKey::new(&AES_256_GCM, key)
                .map_err(|_| Error::internal("cannot load an encryption key"))?;
            keys.push((id, LessSafeKey::new(unbound)));
        }
        Ok(Aead { prefix, keys })
    }

    /// `key_id` of the current key.
    pub(crate) fn current_key_id(&self) -> &str {
        self.keys.first().map_or("", |(id, _)| id.as_str())
    }

    /// Encrypts `plaintext` bound to `aad` with the current key.
    pub(crate) fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<String, Error> {
        let (id, key) = self.keys.first().ok_or_else(|| Error::internal("no encryption key"))?;
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce)
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        let mut data = plaintext.to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut data,
        )
        .map_err(|_| Error::internal("cannot encrypt the value"))?;
        let mut packed = nonce.to_vec();
        packed.extend_from_slice(&data);
        Ok(format!("{}:{id}:{}", self.prefix, URL_SAFE_NO_PAD.encode(packed)))
    }

    /// Opens a value made by [`seal`](Self::seal) with the same `aad`. `None` when the value names a key
    /// this encryptor does not hold; `Err` when the value is malformed or was changed, copied or bound
    /// to other data.
    pub(crate) fn open(&self, aad: &[u8], sealed: &str) -> Result<Option<Zeroizing<Vec<u8>>>, ()> {
        let rest = sealed.strip_prefix(self.prefix).and_then(|rest| rest.strip_prefix(':'));
        let (id, packed) = rest.and_then(|rest| rest.split_once(':')).ok_or(())?;
        let Some(key) = self.keys.iter().find(|(known, _)| known == id).map(|(_, key)| key) else {
            return Ok(None);
        };
        let packed = URL_SAFE_NO_PAD.decode(packed).map_err(|_| ())?;
        if packed.len() < NONCE_LEN {
            return Err(());
        }
        let (nonce, data) = packed.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| ())?;
        let mut data = Zeroizing::new(data.to_vec());
        let length =
            key.open_in_place(nonce, Aad::from(aad), data.as_mut_slice()).map_err(|_| ())?.len();
        data.truncate(length);
        Ok(Some(data))
    }

    /// Whether `sealed` was made with the current key.
    pub(crate) fn is_current(&self, sealed: &str) -> bool {
        sealed.starts_with(&format!("{}:{}:", self.prefix, self.current_key_id()))
    }
}

/// The first 8 hex characters of the key's SHA-256: tells keys apart without revealing them.
pub(crate) fn key_id(key: &[u8]) -> String {
    Sha256::digest(key).iter().take(4).map(|byte| format!("{byte:02x}")).collect()
}

/// Builds associated data from parts, each prefixed with its length as 4 bytes (big-endian): two different
/// lists of parts never give the same bytes.
pub(crate) fn framed(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        let length = u32::try_from(part.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_hoa_mo_lai_aad_khac_khoa_la() {
        let aead = Aead::new("kek:v1", &[1; 32], &[]).unwrap();
        let sealed = aead.seal(b"a", b"secret").unwrap();
        assert!(sealed.starts_with(&format!("kek:v1:{}:", aead.current_key_id())));
        assert_eq!(aead.open(b"a", &sealed).unwrap().unwrap().as_slice(), b"secret");
        assert!(aead.open(b"b", &sealed).is_err(), "aad khác");
        assert!(aead.open(b"a", "secret").is_err(), "không có tiền tố: lỗi, không phải bản rõ");
        assert!(aead.open(b"a", &sealed.replacen("kek:v1", "other:v1", 1)).is_err());
        let other = Aead::new("kek:v1", &[2; 32], &[]).unwrap();
        assert!(other.open(b"a", &sealed).unwrap().is_none(), "khoá lạ");
        let rotated = Aead::new("kek:v1", &[2; 32], &[[1; 32]]).unwrap();
        assert_eq!(rotated.open(b"a", &sealed).unwrap().unwrap().as_slice(), b"secret");
        assert!(!rotated.is_current(&sealed));
        assert!(aead.is_current(&sealed));
        assert!(!format!("{aead:?}").contains("secret"));
    }

    #[test]
    fn khung_co_do_dai_khong_dung_do() {
        assert_ne!(framed(&[b"ab", b"c"]), framed(&[b"a", b"bc"]));
        assert_eq!(framed(&[b"ab"]), vec![0, 0, 0, 2, b'a', b'b']);
    }
}

//! The kernel's shared signing key: one master key, from which a separate key is derived for each
//! purpose.
//!
//! - If `AUTOXIDE_SECRET_KEY` is set, the master key is that value.
//! - If not set, the kernel **generates one once and stores it in the database** (table `kernel_secrets` of the
//!   internal module `kernel`): after a restart, or when several servers share one database, the same key is
//!   still used, and the installer has nothing to configure. The key travels with `autoxide backup`.
//! - Modules do not use the master key directly: [`SecretKey::derive`] with a purpose label (e.g.
//!   `autoxide/antispam/form-token/v1`) yields a separate 32-byte key; leaking the key of one purpose does not
//!   leak another.
//! - Nothing long-lived may depend on this key (changing the key makes every token signed with it unusable):
//!   unsubscribe links in emails use a random token whose hash is stored.
//!
//! - Secrets a module needs to read back (TOTP secrets, webhook signing secrets, ...) are encrypted at rest
//!   with a [`Sealer`] ([`SecretKey::sealer`]), in a column the module declares sealed
//!   ([`Manifest::sealed`](crate::module::Manifest::sealed)). Key rotation: put the new key in
//!   `AUTOXIDE_SECRET_KEY`, the old key in `AUTOXIDE_SECRET_KEY_PREVIOUS`, run `autoxide secrets reseal` (it encrypts
//!   every declared column again and reports whether a stored value still needs the old key), then drop the old key.
//! - A keyed hash kept for later lookups (a blind index) is made with [`SecretKey::derive_for`] and looked up with every
//!   key of [`SecretKey::verification_keys_for`]: rows hashed before a rotation stay findable while the old key is
//!   kept. Hashes carry no key id, so the report cannot count them: keep the old key as long as such rows must match.
//! - Old master keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`, and the key the kernel generated earlier in the database
//!   once `AUTOXIDE_SECRET_KEY` is set) keep opening what they sealed and verifying what they signed
//!   ([`SecretKey::verification_keys`]) until the data is encrypted again.
//! - Once `autoxide secrets reseal` succeeds, every old master key is marked retired: a process whose current key
//!   is retired refuses every use of it (`kernel.secret_key_retired`), so a server restarted with the old key does not
//!   seal with it again. `autoxide secrets reinstate-key` returns to a retired key on purpose
//!   ([`SecretKey::reinstate_current`]).
//! - Once `AUTOXIDE_SECRET_KEY` is set, `autoxide secrets remove-generated-key` removes the generated key from the
//!   database when no encrypted value needs it any more ([`SecretKey::retire_stored_key`]); without `AUTOXIDE_SECRET_KEY` every use of the key then fails
//!   (`kernel.secret_key_required`) instead of generating a new key.
//!
//! A module gets the key at startup: `let key = context.require::<SecretKey>()?;`.

use crate::time::Timestamp;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

use crate::config::{ConfigReader, Invalid, Setting};
use crate::database::Database;
use crate::error::Error;

pub use super::seal::{Plaintext, Sealer, is_sealed};
pub(crate) use reseal::SealedColumn;

/// Minimum length of `AUTOXIDE_SECRET_KEY`.
const MIN_LENGTH: usize = 32;

/// Name of the row that holds the master key in `kernel_secrets`.
const SIGNING_KEY: &str = "signing_key";

/// Name of the row that records that the generated master key was removed (`retire_stored_key`): without
/// `AUTOXIDE_SECRET_KEY` the kernel then refuses to generate a new key, which could open nothing stored.
const SIGNING_KEY_RETIRED: &str = "signing_key_retired";

pub(crate) mod reseal;
mod retire;
mod retired;

pub(crate) const SECRET_KEY: Setting = Setting::new(
    "AUTOXIDE_SECRET_KEY",
    "Root key of the server: signs short-lived tokens of every module (form tokens, anti-spam \
     challenges), keys stored hashes and encrypts stored secrets. At least 32 characters, random: \
     generate one with `openssl rand -base64 48`, set the same value on every server and keep a \
     copy apart from the database backups. Required in production (AUTOXIDE_HTTP_PUBLIC_URL \
     starting with `https://`, or AUTOXIDE_TENANCY_MODE=multi): the server does not start \
     without it. On a development server it may stay unset: one is then generated once and kept \
     in the database; once this is set, `secrets reseal` removes that one when nothing \
     needs it. Changing it invalidates tokens already handed out (they live minutes, not days) \
     unless the old value stays in AUTOXIDE_SECRET_KEY_PREVIOUS.",
)
.stable()
.secret()
.with_example("change-me-to-a-long-random-value-from-openssl-rand");

pub(crate) const SECRET_KEY_PREVIOUS: Setting = Setting::new(
    "AUTOXIDE_SECRET_KEY_PREVIOUS",
    "Old values of AUTOXIDE_SECRET_KEY, separated by commas, while rotating the key: secrets stored \
     encrypted with an old key stay readable, and links and tokens signed with it stay valid, until \
     `secrets reseal` encrypts the secrets again with the current one. Remove an old key once \
     that command reports that no stored value needs it.",
).stable()
.secret();

/// Reads `AUTOXIDE_SECRET_KEY_PREVIOUS` (optional): a comma-separated list.
pub(crate) fn read_previous(reader: &mut ConfigReader<'_>) -> Result<Vec<Vec<u8>>, Invalid> {
    let raw = reader.optional_with(&SECRET_KEY_PREVIOUS, |raw| {
        let keys: Vec<Vec<u8>> = raw
            .split(',')
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(|key| key.as_bytes().to_vec())
            .collect();
        if keys.iter().any(|key| key.len() < MIN_LENGTH) {
            Err(format!("every key must be at least {MIN_LENGTH} characters long"))
        } else {
            Ok(keys)
        }
    })?;
    Ok(raw.unwrap_or_default())
}

/// Sample value of `.env.example` (and any value that starts like it): copying the sample as is means no real
/// key is set, since anyone reading the repo knows it.
const PLACEHOLDER_PREFIX: &str = "change-me";

/// Reads `AUTOXIDE_SECRET_KEY` (optional).
pub(crate) fn read_setting(reader: &mut ConfigReader<'_>) -> Result<Option<Vec<u8>>, Invalid> {
    reader.optional_with(&SECRET_KEY, |raw| {
        if raw.trim().to_ascii_lowercase().starts_with(PLACEHOLDER_PREFIX) {
            Err("is still the example value; generate a key with `openssl rand -base64 48`"
                .to_owned())
        } else if raw.len() < MIN_LENGTH {
            Err(format!(
                "must be at least {MIN_LENGTH} characters long; generate one with `openssl rand -base64 48`"
            ))
        } else {
            Ok(raw.as_bytes().to_vec())
        }
    })
}

/// Shared signing key. Cheap to clone: every clone shares one master key (the database is read at most
/// once).
#[derive(Clone)]
pub struct SecretKey {
    database: Database,
    configured: Option<Arc<Vec<u8>>>,
    /// Old master keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`): only to open secrets encrypted with them.
    previous: Arc<Vec<Vec<u8>>>,
    sealer: Arc<OnceCell<Sealer>>,
    // `OnceCell` của tokio: lần gọi đầu đọc (hoặc sinh) khoá gốc, các lần sau và các lời gọi
    // chạy cùng lúc dùng lại kết quả đó.
    master: Arc<OnceCell<Vec<u8>>>,
    // Mọi khoá gốc cũ (`AUTOXIDE_SECRET_KEY_PREVIOUS` + khoá từng sinh trong database khi đã cấu hình), đọc database
    // một lần cho cả tiến trình: `verification_keys` nằm trên đường nóng (kiểm token mỗi request), không được
    // thêm một truy vấn mỗi lần gọi. Khoá lưu bị gỡ thì tiến trình đang chạy vẫn giữ tới khi khởi động lại.
    old_masters: Arc<OnceCell<Vec<Vec<u8>>>>,
    // Khoá gốc hiện tại đã bị `secrets reseal` đánh dấu nghỉ chưa: đọc một lần mỗi tiến trình (mọi `SecretKey` dựng
    // từ cùng `KeyConfig` dùng chung ô này), ở lần dùng khoá đầu hay lúc `serve` kiểm trước khi mở port.
    current_checked: Arc<OnceCell<()>>,
}

impl std::fmt::Debug for SecretKey {
    // Không bao giờ in khoá.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretKey")
            .field("configured", &self.configured.is_some())
            .finish_non_exhaustive()
    }
}

impl SecretKey {
    /// The program's key: `configured` (the value of `AUTOXIDE_SECRET_KEY`), or the key stored in the
    /// database. The database must already have run the `kernel` module's migrations.
    pub fn new(database: Database, configured: Option<Vec<u8>>) -> Self {
        SecretKey {
            database,
            configured: configured.map(Arc::new),
            previous: Arc::new(Vec::new()),
            sealer: Arc::new(OnceCell::new()),
            master: Arc::new(OnceCell::new()),
            old_masters: Arc::new(OnceCell::new()),
            current_checked: Arc::new(OnceCell::new()),
        }
    }

    /// Adds old master keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`) to open secrets encrypted with them.
    pub fn with_previous(mut self, previous: Vec<Vec<u8>>) -> Self {
        self.previous = Arc::new(previous);
        self
    }

    /// Secret encryptor: the current key is derived from the master key; old keys are derived from
    /// `AUTOXIDE_SECRET_KEY_PREVIOUS` and, when `AUTOXIDE_SECRET_KEY` is set, from the master key the kernel
    /// generated earlier in the database, so setting the environment variable for the first time does not
    /// lose any secret.
    pub async fn sealer(&self) -> Result<Sealer, Error> {
        let sealer = self
            .sealer
            .get_or_try_init(|| async {
                let (current, previous) = self.key_ring(super::seal::PURPOSE).await?;
                Sealer::new(current, previous)
            })
            .await?;
        Ok(sealer.clone())
    }

    /// The key derived for `purpose` from the current master key, and the keys derived for it from every old
    /// master key (`AUTOXIDE_SECRET_KEY_PREVIOUS` and, when `AUTOXIDE_SECRET_KEY` is set, the key the kernel
    /// generated earlier in the database): what encrypts, and what may still open.
    pub(crate) async fn key_ring(&self, purpose: &str) -> Result<([u8; 32], Vec<[u8; 32]>), Error> {
        let current = self.derive(purpose).await?;
        let mut previous: Vec<[u8; 32]> = Vec::new();
        for old in self.old_masters().await? {
            previous.push(derive_from(old, purpose)?);
        }
        Ok((current, previous))
    }

    /// Keys that verify a value signed or keyed for `purpose` (an HMAC tag, a short-lived token, a keyed hash):
    /// the key of [`derive`](Self::derive) first, then the keys derived for it from every old master key
    /// (`AUTOXIDE_SECRET_KEY_PREVIOUS` and, when `AUTOXIDE_SECRET_KEY` is set, the key the kernel generated
    /// earlier in the database). Sign with the first; accept a value any of them verifies, so values made before
    /// a key rotation stay valid until the old key is removed.
    pub async fn verification_keys(&self, purpose: &str) -> Result<Vec<[u8; 32]>, Error> {
        let (current, previous) = self.key_ring(purpose).await?;
        Ok(std::iter::once(current).chain(previous).collect())
    }

    /// Like [`verification_keys`](Self::verification_keys), for purpose `purpose` **of tenant `tenant`**: the
    /// first key is the one of [`derive_for`](Self::derive_for).
    pub async fn verification_keys_for(
        &self,
        tenant: crate::tenancy::TenantId,
        purpose: &str,
    ) -> Result<Vec<[u8; 32]>, Error> {
        let label = tenant_label(tenant, purpose);
        self.verification_keys(&label).await
    }

    /// Old master keys, current one left out: `AUTOXIDE_SECRET_KEY_PREVIOUS`, then the key stored in the
    /// database when `AUTOXIDE_SECRET_KEY` is set. Read once per process.
    async fn old_masters(&self) -> Result<&[Vec<u8>], Error> {
        let old = self
            .old_masters
            .get_or_try_init(|| async {
                let mut old: Vec<Vec<u8>> = self.previous.iter().cloned().collect();
                if let Some(configured) = &self.configured
                    && let Some(stored) = read_key(self.database.fresh_connection()).await?
                    && stored.as_slice() != configured.as_slice()
                {
                    old.push(stored);
                }
                Ok::<_, Error>(old)
            })
            .await?;
        Ok(old.as_slice())
    }

    /// Whether a master key the kernel generated is still stored in the database (table `kernel_secrets`).
    /// With `AUTOXIDE_SECRET_KEY` set, it is an old key that a copy of the database still carries: remove it with
    /// `autoxide secrets remove-generated-key` once nothing needs it.
    pub async fn has_stored_key(&self) -> Result<bool, Error> {
        Ok(read_key(self.database.read()).await?.is_some())
    }

    /// Whether the master key the kernel generated was removed from the database after `AUTOXIDE_SECRET_KEY`
    /// replaced it: without `AUTOXIDE_SECRET_KEY`, every use of the key then fails (`kernel.secret_key_required`).
    pub async fn stored_key_removed(&self) -> Result<bool, Error> {
        Ok(read_named(self.database.read(), SIGNING_KEY_RETIRED).await?.is_some())
    }

    /// `true` when the master key comes from `AUTOXIDE_SECRET_KEY`; `false` when the kernel generated it
    /// itself and keeps it in the database (anyone with a copy of the database has the key).
    pub fn is_configured(&self) -> bool {
        self.configured.is_some()
    }

    /// A separate 32-byte key for purpose `purpose`: the HMAC-SHA256 of the label under the master key. The
    /// same master key and the same label always give the same key.
    pub async fn derive(&self, purpose: &str) -> Result<[u8; 32], Error> {
        derive_from(self.master().await?, purpose)
    }

    /// A separate 32-byte key for purpose `purpose` **of tenant `tenant`**: a token signed with this
    /// tenant's key and carried to another tenant cannot be opened. The default tenant uses exactly the key of
    /// [`derive`](Self::derive), so a single-tenant installation changes no key on upgrade.
    pub async fn derive_for(
        &self,
        tenant: crate::tenancy::TenantId,
        purpose: &str,
    ) -> Result<[u8; 32], Error> {
        derive_from(self.master().await?, &tenant_label(tenant, purpose))
    }

    /// The current master key, refused with `kernel.secret_key_retired` when `autoxide secrets reseal` retired it.
    async fn master(&self) -> Result<&[u8], Error> {
        let master = self.master_unchecked().await?;
        self.current_checked
            .get_or_try_init(|| retired::refuse_if_retired(&self.database, master))
            .await?;
        Ok(master)
    }

    /// The master key, without the retired-mark check (to lift its mark).
    async fn master_unchecked(&self) -> Result<&[u8], Error> {
        if let Some(configured) = &self.configured {
            return Ok(configured.as_slice());
        }
        let master = self.master.get_or_try_init(|| stored_key(&self.database)).await?;
        Ok(master.as_slice())
    }
}

/// Key configuration as read (`AUTOXIDE_SECRET_KEY`, `AUTOXIDE_SECRET_KEY_PREVIOUS`), shared between the
/// `kernel` module (reads it at `configure`) and `Migrator` (data upgrades need the program's exact key).
/// Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct KeyConfig(Arc<std::sync::RwLock<Keys>>);

/// The configured master key (if any) and the old master keys.
#[derive(Default)]
struct Keys {
    configured: Option<Vec<u8>>,
    previous: Vec<Vec<u8>>,
    // Kết quả kiểm "khoá hiện tại đã nghỉ chưa", chung cho mọi `SecretKey` của tiến trình: `serve` kiểm một lần trước
    // khi mở port, sổ database / migrator dùng lại kết quả, không tự đọc lại sau đó.
    checked: Arc<OnceCell<()>>,
}

impl std::fmt::Debug for KeyConfig {
    // Không bao giờ in khoá.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyConfig")
    }
}

impl KeyConfig {
    pub(crate) fn set(&self, configured: Option<Vec<u8>>, previous: Vec<Vec<u8>>) {
        // Khoá hỏng (một luồng panic khi đang giữ) vẫn ghi được dữ liệu bên trong.
        let mut keys = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *keys = Keys { configured, previous, checked: Arc::new(OnceCell::new()) };
    }

    /// Whether `AUTOXIDE_SECRET_KEY` is set (if not, the master key is generated and stored in the database).
    pub(crate) fn is_configured(&self) -> bool {
        let keys = self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        keys.configured.is_some()
    }

    /// SHA-256 of the configured master key, first 8 hex characters (`None` when not configured).
    pub(crate) fn fingerprint(&self) -> Option<String> {
        let keys = self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        keys.configured.as_ref().map(|key| {
            Sha256::digest(key).iter().take(4).map(|byte| format!("{byte:02x}")).collect()
        })
    }

    /// The program's `SecretKey` on `database`.
    pub(crate) fn key_for(&self, database: &Database) -> SecretKey {
        let keys = self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut key = SecretKey::new(database.clone(), keys.configured.clone())
            .with_previous(keys.previous.clone());
        key.current_checked = keys.checked.clone();
        key
    }
}

/// Derivation label of `purpose` for tenant `tenant`: `purpose` itself for the default tenant.
fn tenant_label(tenant: crate::tenancy::TenantId, purpose: &str) -> std::borrow::Cow<'_, str> {
    if tenant == crate::tenancy::DEFAULT_TENANT {
        return std::borrow::Cow::Borrowed(purpose);
    }
    // Byte 0 ngăn cách: không ghép (mục đích, khách) khác nhau thành cùng một nhãn.
    std::borrow::Cow::Owned(format!("{purpose}\0tenant\0{tenant}"))
}

/// HMAC-SHA256 of label `purpose` under the master key `master`.
fn derive_from(master: &[u8], purpose: &str) -> Result<[u8; 32], Error> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(master)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    mac.update(purpose.as_bytes());
    Ok(mac.finalize().into_bytes().into())
}

/// The master key stored in the database; if absent, generates it and stores it. Two servers generating at the
/// first startup at the same time: `ON CONFLICT DO NOTHING` keeps the earlier writer's key, and both read back
/// the same key.
async fn stored_key(database: &Database) -> Result<Vec<u8>, Error> {
    if let Some(found) = read_key(database.write()).await? {
        return Ok(found);
    }
    if read_named(database.write(), SIGNING_KEY_RETIRED).await?.is_some() {
        return Err(retired_key_required());
    }
    let fresh = random_token(48)?;
    let insert = Query::insert()
        .into_table(Alias::new("kernel_secrets"))
        .columns([Alias::new("name"), Alias::new("value"), Alias::new("created_at")])
        .values_panic([SIGNING_KEY.into(), fresh.into(), Timestamp::now().into()])
        .on_conflict(OnConflict::column(Alias::new("name")).do_nothing().to_owned())
        .to_owned();
    let connection = database.write();
    connection.execute(&insert).await?;
    let stored = read_key(connection).await?;
    let stored = stored.ok_or_else(|| Error::internal("the signing key could not be stored"))?;
    tracing::info!(
        "generated the signing key and stored it in the database (AUTOXIDE_SECRET_KEY is not set)"
    );
    Ok(stored)
}

async fn read_key<C: ConnectionTrait>(connection: &C) -> Result<Option<Vec<u8>>, Error> {
    read_named(connection, SIGNING_KEY).await
}

/// The value of row `name` of `kernel_secrets`.
async fn read_named<C: ConnectionTrait>(
    connection: &C,
    name: &str,
) -> Result<Option<Vec<u8>>, Error> {
    let select = Query::select()
        .column(Alias::new("value"))
        .from(Alias::new("kernel_secrets"))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    let row = connection.query_one(&select).await?;
    match row {
        Some(row) => Ok(Some(row.try_get::<String>("", "value")?.into_bytes())),
        None => Ok(None),
    }
}

/// `AUTOXIDE_SECRET_KEY` is unset on an installation whose generated key was removed after it was set.
fn retired_key_required() -> Error {
    // Lỗi cấu hình người vận hành phải sửa, gọi lại không tự khỏi: 500 (như lỗi thiếu khoá của `security::keys`).
    Error::new(
        crate::error::ErrorKind::Internal,
        "kernel.secret_key_required",
        "AUTOXIDE_SECRET_KEY is not set, and the key generated earlier was removed from the database after \
         AUTOXIDE_SECRET_KEY replaced it: set AUTOXIDE_SECRET_KEY to the key this installation uses.",
    )
}

/// `bytes` random bytes from the operating system's random number generator, encoded as base64url.
pub fn random_token(bytes: usize) -> Result<String, Error> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer)
        .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
    Ok(URL_SAFE_NO_PAD.encode(buffer))
}

/// SHA-256 of `text`, encoded as base64url (43 characters). For storing random tokens: the database keeps only
/// the hash, so a leaked table cannot use the tokens. Argon2 is not needed: a 256-bit random token cannot be
/// guessed the way a password can.
pub fn sha256(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

/// HMAC-SHA256 of `data` with `key`: what many providers sign a webhook with.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    // HMAC nhận khoá dài bất kỳ: `new_from_slice` không lỗi được; nhánh lỗi trả chữ ký của khoá rỗng
    // để không cần `unwrap`.
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| <Hmac<Sha256> as KeyInit>::new(&Default::default()));
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Compares two byte strings in time independent of the position of the first difference (for signatures, API keys).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigSource;

    fn read(value: &str) -> Result<Option<Vec<u8>>, String> {
        let source = ConfigSource::from_pairs([("AUTOXIDE_SECRET_KEY", value)]);
        let mut reader = ConfigReader::new(&source);
        let key = read_setting(&mut reader);
        reader.finish(key).map(|(key, _)| key).map_err(|errors| errors.to_string())
    }

    #[test]
    fn tu_choi_gia_tri_mau_cua_env_example() {
        let error = read("change-me-to-a-long-random-value-from-openssl-rand").unwrap_err();
        assert!(error.contains("example value"), "{error}");
        assert!(read("Change-Me-please-0123456789abcdef0123456789").is_err());
        assert!(read("too-short").unwrap_err().contains("at least 32"));
        let good = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
        assert_eq!(read(good).unwrap(), Some(good.as_bytes().to_vec()));
    }

    #[test]
    fn hmac_theo_vector_rfc_4231() {
        // RFC 4231, test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn so_sanh_thoi_gian_hang() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}

// Thử phá hàm so chữ ký.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn so_sanh_thoi_gian_hang_giong_so_sanh_thuong(
            a in proptest::collection::vec(any::<u8>(), 0..64),
            b in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            prop_assert_eq!(constant_time_eq(&a, &b), a == b);
            prop_assert!(constant_time_eq(&a, &a.clone()));
        }

        #[test]
        fn hex_dai_gap_doi_va_chi_co_chu_thuong(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let text = hex(&bytes);
            prop_assert_eq!(text.len(), bytes.len() * 2);
            prop_assert!(text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        }
    }
}

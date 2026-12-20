//! The default key provider: the installation key (KEK) is derived from the master key
//! (`AUTOXIDE_SECRET_KEY`), and each tenant key is a random 32-byte key kept in a **key store** — a directory
//! outside the database and outside the database's backups (`AUTOXIDE_KEY_STORE`), one file per tenant, wrapped
//! with the KEK.
//!
//! A tenant key file is never overwritten: it is written to a new temporary file (created exclusively), flushed to
//! disk, then hard-linked to its final name — when another process created the file first, the link fails and
//! the existing key is used. Only rotating the KEK replaces a file, after checking that the new content holds the
//! same key, and only while the file still holds what was read: replacing and destroying (tenant deleted) take the
//! store's lock (`flock` on `.lock`, across processes), so `keys rotate-kek` never brings back a key a deletion just
//! destroyed. Files are `0600`, the directory `0700` (Unix).

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::aead::{Aead, framed};
use super::errors;
use super::provider::{KeyCheck, KeyProvider, WrapKey};
use crate::error::Error;
use crate::tenancy::TenantId;

/// Derivation label of the KEK under the master key.
pub(crate) const KEK_PURPOSE: &str = "autoxide/kernel/kek/v1";
/// Format of values wrapped with the KEK.
const KEK_FORMAT: &str = "kek:v1";
/// Format of values wrapped with a tenant key.
const TENANT_FORMAT: &str = "tk:v1";
/// Name of this provider, recorded with each tenant key in `kernel_tenant_keys`.
pub(crate) const LOCAL_PROVIDER: &str = "local";

/// The start of every value wrapped with the KEK `kek` (`kek:v1:<key_id>:`): finds what still needs that key.
pub(crate) fn kek_marker(kek: &[u8; 32]) -> String {
    format!("{KEK_FORMAT}:{}:", super::aead::key_id(kek))
}

/// Unwrapped tenant key, shared between callers; zeroed when the last copy is dropped.
type TenantKey = Arc<Zeroizing<[u8; 32]>>;

/// Default provider: KEK from the master key, tenant keys in a directory.
pub struct LocalKeyProvider {
    store: Option<PathBuf>,
    kek: Aead,
    // Khoá của khách đã mở trong tiến trình này. Khoá không đổi theo id khách (file không bao giờ bị ghi đè), nên
    // giữ tới khi tiến trình dừng hay khoá bị huỷ.
    opened: Mutex<HashMap<TenantId, TenantKey>>,
}

impl std::fmt::Debug for LocalKeyProvider {
    // Không bao giờ in khoá.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalKeyProvider")
            .field("store", &self.store)
            .field("kek", &self.kek)
            .finish_non_exhaustive()
    }
}

impl LocalKeyProvider {
    /// A provider whose KEK is `current` (older KEKs in `previous` still open) and whose tenant keys live in
    /// `store` (`None`: no key store, tenant keys unavailable).
    pub(crate) fn new(
        store: Option<PathBuf>,
        current: &[u8; 32],
        previous: &[[u8; 32]],
    ) -> Result<Self, Error> {
        Ok(LocalKeyProvider {
            store,
            kek: Aead::new(KEK_FORMAT, current, previous)?,
            opened: Mutex::new(HashMap::new()),
        })
    }

    /// The key store directory, if configured.
    pub fn store(&self) -> Option<&Path> {
        self.store.as_deref()
    }

    fn store_or_error(&self) -> Result<&Path, Error> {
        self.store.as_deref().ok_or_else(errors::key_store_not_configured)
    }

    fn cached(&self, tenant: TenantId) -> Option<TenantKey> {
        lock(&self.opened).get(&tenant).cloned()
    }

    /// Reads and opens the key file of `tenant`; `None` when there is no file.
    async fn load(&self, tenant: TenantId) -> Result<Option<TenantKey>, Error> {
        if let Some(key) = self.cached(tenant) {
            return Ok(Some(key));
        }
        let path = self.store_or_error()?.join(file_name(tenant));
        let content = blocking(move || match std::fs::read_to_string(&path) {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        })
        .await?;
        let Some(content) = content else { return Ok(None) };
        let key = self.open_file(tenant, &content)?;
        lock(&self.opened).insert(tenant, key.clone());
        Ok(Some(key))
    }

    fn open_file(&self, tenant: TenantId, content: &str) -> Result<TenantKey, Error> {
        let opened = self.kek.open(&file_aad(tenant), content.trim()).map_err(|()| {
            Error::internal(format!(
                "the key file of tenant {tenant} in the key store is damaged or belongs to another tenant"
            ))
        })?;
        let opened = opened.ok_or_else(|| {
            Error::internal(format!(
                "the key file of tenant {tenant} was wrapped with an installation key that is not \
                 configured: put the old AUTOXIDE_SECRET_KEY in AUTOXIDE_SECRET_KEY_PREVIOUS"
            ))
        })?;
        let bytes: [u8; 32] = opened
            .as_slice()
            .try_into()
            .map_err(|_| Error::internal(format!("the key file of tenant {tenant} is damaged")))?;
        Ok(Arc::new(Zeroizing::new(bytes)))
    }

    async fn tenant_key(&self, tenant: TenantId) -> Result<TenantKey, Error> {
        self.load(tenant).await?.ok_or_else(|| errors::tenant_key_missing(tenant))
    }

    fn tenant_aead(key: &[u8; 32]) -> Result<Aead, Error> {
        Aead::new(TENANT_FORMAT, key, &[])
    }
}

#[async_trait::async_trait]
impl KeyProvider for LocalKeyProvider {
    fn name(&self) -> &'static str {
        LOCAL_PROVIDER
    }

    async fn create_tenant_key(&self, tenant: TenantId) -> Result<KeyCheck, Error> {
        if let Some(key) = self.load(tenant).await? {
            return Ok(check_value(&key));
        }
        let store = self.store_or_error()?.to_path_buf();
        let mut fresh = Zeroizing::new([0u8; 32]);
        getrandom::fill(fresh.as_mut_slice())
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        let content = self.kek.seal(&file_aad(tenant), fresh.as_slice())?;
        let created = blocking(move || create_new(&store, &file_name(tenant), &content)).await?;
        if created {
            tracing::info!(tenant_id = %tenant, "tenant key created in the key store");
        }
        // Có thể tiến trình khác đã tạo trước: luôn đọc lại file đang nằm trên đĩa.
        lock(&self.opened).remove(&tenant);
        let key = self.tenant_key(tenant).await?;
        Ok(check_value(&key))
    }

    async fn tenant_key_check(&self, tenant: TenantId) -> Result<Option<KeyCheck>, Error> {
        // Đọc lại file, không dùng cache: doctor phải thấy file đã mất hay bị thay trong lúc máy chủ đang chạy.
        lock(&self.opened).remove(&tenant);
        Ok(self.load(tenant).await?.map(|key| check_value(&key)))
    }

    async fn wrap(&self, with: WrapKey, aad: &[u8], key: &[u8]) -> Result<String, Error> {
        match with {
            WrapKey::Installation => self.kek.seal(aad, key),
            WrapKey::Tenant(tenant) => {
                let tenant_key = self.tenant_key(tenant).await?;
                Self::tenant_aead(&tenant_key)?.seal(aad, key)
            }
        }
    }

    async fn unwrap(
        &self,
        with: WrapKey,
        aad: &[u8],
        wrapped: &str,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let opened = match with {
            WrapKey::Installation => self.kek.open(aad, wrapped),
            WrapKey::Tenant(tenant) => {
                let tenant_key = self.tenant_key(tenant).await?;
                Self::tenant_aead(&tenant_key)?.open(aad, wrapped)
            }
        };
        match opened {
            Ok(Some(key)) => Ok(key),
            Ok(None) => Err(Error::internal(
                "a data key was wrapped with an installation key that is not configured: put the \
                 old AUTOXIDE_SECRET_KEY in AUTOXIDE_SECRET_KEY_PREVIOUS",
            )),
            Err(()) => Err(super::errors::data_key_unreadable()),
        }
    }

    fn needs_rewrap(&self, with: WrapKey, wrapped: &str) -> bool {
        // Khoá của khách không bao giờ xoay tại chỗ (xoay là tạo DEK mới), chỉ KEK có bản cũ.
        with == WrapKey::Installation && !self.kek.is_current(wrapped)
    }

    async fn destroy_tenant_key(&self, tenant: TenantId) -> Result<(), Error> {
        // Không có kho khoá thì không có khoá nào của khách để huỷ.
        let Some(store) = self.store.clone() else { return Ok(()) };
        lock(&self.opened).remove(&tenant);
        blocking(move || {
            if !store.exists() {
                return Ok(());
            }
            // Khoá của kho: lệnh `keys rotate-kek` (tiến trình khác) không thay file này cùng lúc.
            locked(&store, || {
                match std::fs::remove_file(store.join(file_name(tenant))) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error),
                }
                sync_dir(&store)
            })
        })
        .await?;
        tracing::warn!(tenant_id = %tenant, "tenant key destroyed in the key store");
        Ok(())
    }

    async fn rewrap_tenant_keys(&self) -> Result<u64, Error> {
        let Some(store) = self.store.clone() else { return Ok(0) };
        let listed = store.clone();
        let names = blocking(move || {
            let mut names = Vec::new();
            match std::fs::read_dir(&listed) {
                Ok(entries) => {
                    for entry in entries {
                        names.push(entry?.file_name().to_string_lossy().into_owned());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            Ok(names)
        })
        .await?;
        let mut count = 0;
        for name in names {
            let Some(tenant) = tenant_of_file(&name) else { continue };
            let path = store.join(&name);
            let read = path.clone();
            // File vừa bị huỷ (khách bị xoá) sau khi liệt kê: không còn gì để bọc lại.
            let content = blocking(move || match std::fs::read_to_string(read) {
                Ok(content) => Ok(Some(content)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            })
            .await?;
            let Some(content) = content else { continue };
            if self.kek.is_current(content.trim()) {
                continue;
            }
            let key = self.open_file(tenant, &content)?;
            let fresh = self.kek.seal(&file_aad(tenant), key.as_slice())?;
            // Kiểm lại trước khi đè: nội dung mới mở ra đúng khoá cũ (cùng dấu vân tay).
            let reopened = self.open_file(tenant, &fresh)?;
            if !check_value(&reopened).matches(&check_value(&key)) {
                return Err(Error::internal("re-wrapping a tenant key changed the key"));
            }
            let dir = store.clone();
            // Chỉ thay khi file còn đúng nội dung đã đọc: khách vừa bị xoá (file đã huỷ) thì không tạo lại.
            if blocking(move || replace_if_unchanged(&dir, &name, &content, &fresh)).await? {
                count += 1;
            }
        }
        Ok(count)
    }
}

/// Check value of a tenant key: the first 8 bytes of `HMAC-SHA256(key, "autoxide.kcv.v1")`, as hex.
pub(crate) fn check_value(key: &[u8; 32]) -> KeyCheck {
    // `new_from_slice` chỉ lỗi với độ dài khoá không hợp lệ; HMAC nhận mọi độ dài nên không xảy ra.
    let digest = match <Hmac<Sha256> as KeyInit>::new_from_slice(key) {
        Ok(mut mac) => {
            mac.update(b"autoxide.kcv.v1");
            mac.finalize().into_bytes().to_vec()
        }
        Err(_) => Vec::new(),
    };
    KeyCheck::new(digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect::<String>())
}

/// Name of the key store file of tenant `tenant`.
pub(crate) fn file_name(tenant: TenantId) -> String {
    format!("tenant-{}.key", tenant.as_uuid())
}

fn tenant_of_file(name: &str) -> Option<TenantId> {
    let id = name.strip_prefix("tenant-")?.strip_suffix(".key")?;
    uuid::Uuid::parse_str(id).ok().map(TenantId::from_uuid)
}

fn file_aad(tenant: TenantId) -> Vec<u8> {
    framed(&[b"autoxide.tenant_key.v1", tenant.as_uuid().as_bytes()])
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // Khoá hỏng (một luồng panic khi đang giữ) vẫn dùng được dữ liệu bên trong.
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs blocking file work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Error::internal(format!("key store task: {error}")))?
        .map_err(|error| Error::internal(format!("key store: {error}")))
}

/// Creates the directory `dir` (`0700`) if missing.
fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes `content` to a new temporary file in `dir` and flushes it to disk.
fn write_temporary(dir: &Path, name: &str, content: &str) -> std::io::Result<PathBuf> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(std::io::Error::other)?;
    let suffix: String = suffix.iter().map(|byte| format!("{byte:02x}")).collect();
    let temporary = dir.join(format!(".{name}.{suffix}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    Ok(temporary)
}

/// Creates `dir/name` with `content` unless it exists; `true` when this call created it.
fn create_new(dir: &Path, name: &str, content: &str) -> std::io::Result<bool> {
    ensure_dir(dir)?;
    let temporary = write_temporary(dir, name, content)?;
    // `hard_link` không bao giờ ghi đè: tên đích đã có thì lỗi `AlreadyExists`.
    let linked = std::fs::hard_link(&temporary, dir.join(name));
    let removed = std::fs::remove_file(&temporary);
    sync_dir(dir)?;
    removed?;
    match linked {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Name of the key store's lock file.
const LOCK_FILE: &str = ".lock";

/// Runs `work` holding the key store's lock: an exclusive `flock` on `dir/.lock`, held by one process at a time.
fn locked<T>(dir: &Path, work: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(dir.join(LOCK_FILE))?;
    // Chặn tới khi tiến trình khác nhả khoá; khoá tự nhả khi `file` bị drop (kể cả khi `work` lỗi).
    file.lock()?;
    let result = work();
    drop(file);
    result
}

/// Replaces `dir/name` with `content` in one step (rotating the KEK only), unless the file no longer holds
/// `expected` (destroyed or changed meanwhile); `true` when replaced.
fn replace_if_unchanged(
    dir: &Path,
    name: &str,
    expected: &str,
    content: &str,
) -> std::io::Result<bool> {
    locked(dir, || {
        let path = dir.join(name);
        match std::fs::read_to_string(&path) {
            Ok(current) if current == expected => {}
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
        let temporary = write_temporary(dir, name, content)?;
        std::fs::rename(&temporary, &path)?;
        sync_dir(dir)?;
        Ok(true)
    })
}

/// Flushes the directory entry list to disk (Unix; elsewhere nothing to do).
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Problems with the key store's permissions (Unix): permission bits in `mask` (`0o077`: the directory must be
/// `0700`, the files `0600`; `0o007`: only "other users" bits) must be off.
pub(crate) fn permission_problems(store: &Path, mask: u32) -> std::io::Result<Vec<String>> {
    let mut problems = Vec::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(store)?.permissions().mode() & 0o777;
        if mode & mask != 0 {
            problems.push(format!("the directory is {mode:o}, expected 700"));
        }
        for entry in std::fs::read_dir(store)? {
            let entry = entry?;
            let mode = entry.metadata()?.permissions().mode() & 0o777;
            if mode & mask != 0 {
                problems.push(format!(
                    "{} is {mode:o}, expected 600",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (store, mask);
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Thư mục tạm, xoá khi hết test.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn store() -> (Scratch, PathBuf) {
        let dir = std::env::temp_dir().join(format!("autoxide-keys-{}", uuid::Uuid::now_v7()));
        let store = dir.join("keys");
        (Scratch(dir), store)
    }

    fn tenant() -> TenantId {
        TenantId::from_uuid(uuid::Uuid::now_v7())
    }

    #[tokio::test]
    async fn tao_khoa_khong_bao_gio_ghi_de() {
        let (_dir, path) = store();
        let provider = LocalKeyProvider::new(Some(path.clone()), &[1; 32], &[]).unwrap();
        let tenant = tenant();
        assert_eq!(provider.tenant_key_check(tenant).await.unwrap(), None);
        let first = provider.create_tenant_key(tenant).await.unwrap();
        assert_eq!(first.as_str().len(), 16);
        // Tiến trình khác (không có cache) tạo lại: nhận đúng khoá đã có.
        let other = LocalKeyProvider::new(Some(path.clone()), &[1; 32], &[]).unwrap();
        assert!(other.create_tenant_key(tenant).await.unwrap().matches(&first));
        let content = std::fs::read_to_string(path.join(file_name(tenant))).unwrap();
        assert!(content.starts_with("kek:v1:"), "file bọc bằng KEK");
        #[cfg(unix)]
        assert!(permission_problems(&path, 0o077).unwrap().is_empty());
        // Không file tạm nào sót lại.
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn boc_mo_theo_khach_va_huy_khoa() {
        let (_dir, path) = store();
        let provider = LocalKeyProvider::new(Some(path), &[1; 32], &[]).unwrap();
        let (a, b) = (tenant(), tenant());
        provider.create_tenant_key(a).await.unwrap();
        provider.create_tenant_key(b).await.unwrap();
        let wrapped = provider.wrap(WrapKey::Tenant(a), b"aad", b"dek").await.unwrap();
        assert!(wrapped.starts_with("tk:v1:"));
        let opened = provider.unwrap(WrapKey::Tenant(a), b"aad", &wrapped).await.unwrap();
        assert_eq!(opened.as_slice(), b"dek");
        let unreadable = provider.unwrap(WrapKey::Tenant(b), b"aad", &wrapped).await.unwrap_err();
        // Lỗi phía máy chủ người vận hành phải sửa: 500 có mã ổn định (không phải 503 "thử lại sau").
        assert_eq!(unreadable.kind().status(), 500, "{unreadable:?}");
        assert!(provider.unwrap(WrapKey::Installation, b"aad", &wrapped).await.is_err());
        provider.destroy_tenant_key(a).await.unwrap();
        let error = provider.unwrap(WrapKey::Tenant(a), b"aad", &wrapped).await.unwrap_err();
        assert_eq!(error.code(), "db.tenant_key_missing");
        assert_eq!(error.kind().status(), 500);
        // Huỷ lần nữa vô hại.
        provider.destroy_tenant_key(a).await.unwrap();
    }

    #[tokio::test]
    async fn khong_co_kho_khoa_thi_bao_ro() {
        let provider = LocalKeyProvider::new(None, &[1; 32], &[]).unwrap();
        let error = provider.create_tenant_key(tenant()).await.unwrap_err();
        assert_eq!(error.code(), "kernel.key_store_not_configured");
        assert_eq!(error.kind().status(), 500);
        provider.destroy_tenant_key(tenant()).await.unwrap();
        // KEK vẫn bọc được khoá của bản cài.
        let wrapped = provider.wrap(WrapKey::Installation, b"x", b"k").await.unwrap();
        assert!(wrapped.starts_with("kek:v1:"));
        assert!(!format!("{provider:?}").contains("[1"));
    }

    #[tokio::test]
    async fn xoay_kek_boc_lai_file_giu_nguyen_khoa() {
        let (_dir, path) = store();
        let old = LocalKeyProvider::new(Some(path.clone()), &[1; 32], &[]).unwrap();
        let tenant = tenant();
        let check = old.create_tenant_key(tenant).await.unwrap();
        let installation = old.wrap(WrapKey::Installation, b"x", b"k").await.unwrap();
        // KEK mới chưa có khoá cũ: không mở được file.
        let lost = LocalKeyProvider::new(Some(path.clone()), &[2; 32], &[]).unwrap();
        assert!(lost.tenant_key_check(tenant).await.is_err());
        let rotated = LocalKeyProvider::new(Some(path.clone()), &[2; 32], &[[1; 32]]).unwrap();
        assert!(rotated.needs_rewrap(WrapKey::Installation, &installation));
        assert_eq!(rotated.rewrap_tenant_keys().await.unwrap(), 1);
        assert_eq!(rotated.rewrap_tenant_keys().await.unwrap(), 0, "chạy lại vô hại");
        let fresh = LocalKeyProvider::new(Some(path), &[2; 32], &[]).unwrap();
        assert!(fresh.tenant_key_check(tenant).await.unwrap().unwrap().matches(&check));
    }

    #[test]
    fn xoay_kek_khong_tao_lai_file_khoa_vua_huy() {
        let (_dir, path) = store();
        ensure_dir(&path).unwrap();
        let name = file_name(tenant());
        assert!(create_new(&path, &name, "kek:v1:old").unwrap());
        // `keys rotate-kek` đã đọc file, rồi lệnh xoá khách huỷ khoá trước khi nó kịp thay file.
        std::fs::remove_file(path.join(&name)).unwrap();
        assert!(!replace_if_unchanged(&path, &name, "kek:v1:old", "kek:v1:new").unwrap());
        assert!(!path.join(&name).exists(), "a destroyed tenant key came back");
        // File đổi nội dung giữa chừng: cũng không đè.
        assert!(create_new(&path, &name, "kek:v1:other").unwrap());
        assert!(!replace_if_unchanged(&path, &name, "kek:v1:old", "kek:v1:new").unwrap());
        assert_eq!(std::fs::read_to_string(path.join(&name)).unwrap(), "kek:v1:other");
        assert!(replace_if_unchanged(&path, &name, "kek:v1:other", "kek:v1:new").unwrap());
        assert_eq!(std::fs::read_to_string(path.join(&name)).unwrap(), "kek:v1:new");
    }

    // Xoay KEK và xoá khách chạy cùng lúc nhiều lần: khoá đã huỷ không bao giờ quay lại.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn xoay_kek_dong_thoi_voi_huy_khoa() {
        let (_dir, path) = store();
        for _ in 0..30 {
            let old = LocalKeyProvider::new(Some(path.clone()), &[1; 32], &[]).unwrap();
            let tenant = tenant();
            old.create_tenant_key(tenant).await.unwrap();
            let rotated = LocalKeyProvider::new(Some(path.clone()), &[2; 32], &[[1; 32]]).unwrap();
            let (rewrapped, destroyed) =
                tokio::join!(rotated.rewrap_tenant_keys(), old.destroy_tenant_key(tenant));
            rewrapped.unwrap();
            destroyed.unwrap();
            assert!(!path.join(file_name(tenant)).exists(), "a destroyed tenant key came back");
        }
    }

    #[test]
    fn ten_file_doc_lai_duoc() {
        let tenant = tenant();
        assert_eq!(tenant_of_file(&file_name(tenant)), Some(tenant));
        assert_eq!(tenant_of_file(".tenant-x.key.tmp"), None);
    }
}

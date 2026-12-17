//! [`DataKeys`]: the data keys of each tenant, kept wrapped in `kernel_data_keys` and opened through the
//! [`KeyProvider`]. A caller asks for the active key of a (tenant, purpose, kind) — created on first use in a
//! short transaction of its own — or for every key, retired ones included, to verify old data.
//!
//! The provider is never called inside a write transaction: callers fetch keys before `BEGIN`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Order, Query};
use tokio::sync::OnceCell;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::aead::framed;
use super::errors;
use super::local::{KEK_PURPOSE, LocalKeyProvider};
use super::provider::{KeyCheck, KeyProvider, WrapKey};
use super::schema::{DATA_KEYS, TENANT_KEYS};
use super::sealing::Sealing;
use crate::database::Database;
use crate::error::Error;
use crate::secret::SecretKey;
use crate::tenancy::TenantId;
use crate::time::Timestamp;

/// What a data key is for. Decides which key wraps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyKind {
    /// Encrypts fields; wrapped with the tenant key.
    Data,
    /// Keys the audit hash chain (HMAC); wrapped with the installation key, so the chain stays verifiable
    /// after the tenant key is destroyed.
    Chain,
    /// Signs checkpoints (Ed25519 seed); wrapped with the installation key.
    Sign,
    /// Names the locks of blind-index lookups; wrapped with the tenant key, never generated again.
    Lock,
    /// Computes blind indexes; wrapped with the tenant key.
    Index,
}

impl KeyKind {
    /// Name stored in `kernel_data_keys.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            KeyKind::Data => "data",
            KeyKind::Chain => "chain",
            KeyKind::Sign => "sign",
            KeyKind::Lock => "lock",
            KeyKind::Index => "index",
        }
    }

    pub(super) fn parse(name: &str) -> Option<Self> {
        [KeyKind::Data, KeyKind::Chain, KeyKind::Sign, KeyKind::Lock, KeyKind::Index]
            .into_iter()
            .find(|kind| kind.as_str() == name)
    }

    pub(crate) fn wrapped_with(self, tenant: TenantId) -> WrapKey {
        match self {
            KeyKind::Chain | KeyKind::Sign => WrapKey::Installation,
            KeyKind::Data | KeyKind::Lock | KeyKind::Index => WrapKey::Tenant(tenant),
        }
    }
}

/// An opened data key. `Debug` never shows the key.
#[derive(Clone)]
pub struct DataKey {
    id: Uuid,
    key: Arc<Zeroizing<[u8; 32]>>,
    retired: bool,
    retired_sequence: Option<i64>,
}

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataKey")
            .field("id", &self.id)
            .field("retired", &self.retired)
            .field("retired_sequence", &self.retired_sequence)
            .finish()
    }
}

impl DataKey {
    /// The key's id (stored next to what it protects).
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The key itself (32 bytes).
    pub fn bytes(&self) -> &[u8; 32] {
        &self.key
    }

    /// A retired key only opens or verifies old data; it never protects new data.
    pub fn is_retired(&self) -> bool {
        self.retired
    }

    /// For a key retired at a known position (see [`DataKeys::retire`]): the last sequence number it may have
    /// protected. `None` for an active key, or a key retired without a position.
    pub fn retired_sequence(&self) -> Option<i64> {
        self.retired_sequence
    }

    /// A key with fixed bytes, for unit tests of code that takes a key.
    #[cfg(test)]
    pub(crate) fn for_tests(id: Uuid, bytes: [u8; 32]) -> Self {
        DataKey { id, key: Arc::new(Zeroizing::new(bytes)), retired: false, retired_sequence: None }
    }
}

/// The tenant key as the database recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TenantKeyState {
    /// `autoxide keys init` has not run for the tenant.
    None,
    /// Recorded, and the provider holds exactly that key.
    Ready,
    /// Recorded, but the provider has no key or another key: data under it cannot be read.
    Missing,
    /// Destroyed on purpose (tenant deleted).
    Destroyed,
}

/// Counts of a tenant's data keys, for `autoxide keys status`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyCount {
    pub purpose: String,
    pub kind: String,
    pub active: u64,
    pub retired: u64,
}

/// The data keys of every tenant. Cheap to clone; one per process.
#[derive(Clone)]
pub struct DataKeys(pub(super) Arc<Inner>);

pub(super) struct Inner {
    secret: SecretKey,
    store: Option<PathBuf>,
    provider: OnceCell<Arc<dyn KeyProvider>>,
    // Khoá đã mở, theo (id, khách, purpose, loại) — đúng phần AAD đã kiểm khi mở: dòng khoá bị chuyển sang khách khác
    // không lấy được khoá từ cache. Nội dung không đổi, nên giữ được tới khi tiến trình dừng.
    // Kèm cách bọc mà dòng khai (đang hoạt động / đã nghỉ tới số thứ tự nào) và chính giá trị đã bọc: dòng bị sửa trong
    // database (kể cả sửa về một cách bọc đã từng thấy) thì không lấy được khoá đã mở trước đó.
    pub(super) opened: Mutex<HashMap<(Uuid, ActiveSlot, Sealing, String), OpenedKey>>,
    // Khách đã đối chiếu khoá của kho với dấu vân tay trong database trong tiến trình này.
    pub(super) verified: Mutex<HashSet<TenantId>>,
    // Khoá đang hoạt động, giữ [`ACTIVE_TTL`]: đường ghi (mỗi event của audit) không phải hỏi database mỗi lần.
    pub(super) active: Mutex<HashMap<ActiveSlot, (DataKey, Instant)>>,
}

/// An opened key, shared; zeroed when the last copy is dropped.
pub(super) type OpenedKey = Arc<Zeroizing<[u8; 32]>>;

/// (tenant, purpose, kind) of an active key.
pub(super) type ActiveSlot = (TenantId, String, KeyKind);

/// How long a server keeps using the active key it read: after another server rotates a key, this one may still
/// protect new data with the retired key for that long (it stays usable to open and verify).
pub const ACTIVE_TTL: Duration = Duration::from_secs(60);

impl std::fmt::Debug for DataKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataKeys").field("store", &self.0.store).finish_non_exhaustive()
    }
}

/// The keys of ONE tenant, on the database that tenant's data lives on: what a module uses (it never holds a raw
/// database, and it never names another tenant to a handle it was given). Get one with [`DataKeys::for_tenant`]
/// (the tenant a request or job works on), [`DataKeys::in_sweep`] (a tenant found while sweeping every tenant of a
/// database), [`DataKeys::relocation_source`] / [`DataKeys::relocation_target`] (a split / merge).
#[derive(Clone, Debug)]
pub struct DataKeysOn {
    pub(super) keys: DataKeys,
    pub(super) database: Database,
    pub(super) tenant: TenantId,
}

impl DataKeysOn {
    // Mọi cách dựng đi qua đây: khoá gắn với đúng một khách — module không truyền id khách nào khác vào lời gọi sau đó.
    pub(crate) fn bound(keys: &DataKeys, database: &Database, tenant: TenantId) -> Self {
        DataKeysOn { keys: keys.clone(), database: database.clone(), tenant }
    }

    /// The tenant these keys belong to.
    pub fn tenant(&self) -> TenantId {
        self.tenant
    }

    /// The active key of (`purpose`, `kind`) of this tenant; created when there is none. See [`DataKeys::active`].
    pub async fn active(&self, purpose: &str, kind: KeyKind) -> Result<DataKey, Error> {
        self.keys.active(&self.database, self.tenant, purpose, kind).await
    }

    /// Every key of (`purpose`, `kind`) of this tenant, retired ones included. See [`DataKeys::all`].
    pub async fn all(&self, purpose: &str, kind: KeyKind) -> Result<Vec<DataKey>, Error> {
        self.keys.all(&self.database, self.tenant, purpose, kind).await
    }

    /// Retires the active key of (`purpose`, `kind`) of this tenant. See [`DataKeys::retire`].
    pub async fn retire(
        &self,
        purpose: &str,
        kind: KeyKind,
        last_sequence: Option<i64>,
    ) -> Result<u64, Error> {
        self.keys.retire(&self.database, self.tenant, purpose, kind, last_sequence).await
    }

    /// Retires the active key of (`purpose`, `kind`) of this tenant and creates a new one. See [`DataKeys::rotate`].
    pub async fn rotate(
        &self,
        purpose: &str,
        kind: KeyKind,
        last_sequence: Option<i64>,
    ) -> Result<DataKey, Error> {
        self.keys.rotate(&self.database, self.tenant, purpose, kind, last_sequence).await
    }
}

/// Upper bound of the cache of opened keys; past it the cache starts over (keys are opened again on demand).
const CACHE_LIMIT: usize = 10_000;

impl DataKeys {
    /// Keys with the default provider: KEK derived from `secret`, tenant keys in `store` (`None`: only keys
    /// wrapped with the installation key are available). The kernel publishes one for the program; build
    /// another only in tests and data upgrades.
    pub fn new(secret: SecretKey, store: Option<PathBuf>) -> Self {
        DataKeys(Arc::new(Inner {
            secret,
            store,
            provider: OnceCell::new(),
            opened: Mutex::new(HashMap::new()),
            verified: Mutex::new(HashSet::new()),
            active: Mutex::new(HashMap::new()),
        }))
    }

    /// The keys of `tenant`, on its database.
    pub fn for_tenant(&self, tenant: &crate::tenancy::TenantContext) -> DataKeysOn {
        DataKeysOn::bound(self, tenant.database(), tenant.id())
    }

    /// The keys of `tenant` on the database `sweep` reads: for a job, a check or a data upgrade that already
    /// sweeps every tenant of that database under a declared reason (`JobContext::sweep_all_tenants`,
    /// `UpgradeContext::sweep_all_tenants`, `DatabaseSweep::all_tenants`) and found rows of `tenant` there.
    pub fn in_sweep(&self, sweep: &crate::db::AllTenants<'_>, tenant: TenantId) -> DataKeysOn {
        DataKeysOn::bound(self, sweep.database, tenant)
    }

    /// The keys of the tenant whose data leaves in a split / merge, on its database.
    pub fn relocation_source(
        &self,
        context: &crate::data::tenancy::relocate::RelocationContext,
    ) -> DataKeysOn {
        DataKeysOn::bound(self, context.source(), context.source_tenant())
    }

    /// The keys of the tenant that receives the data in a split / merge, on its database.
    pub fn relocation_target(
        &self,
        context: &crate::data::tenancy::relocate::RelocationContext,
    ) -> DataKeysOn {
        DataKeysOn::bound(self, context.target(), context.target_tenant())
    }

    /// The key store directory of the default provider, if configured.
    pub fn store(&self) -> Option<&std::path::Path> {
        self.0.store.as_deref()
    }

    /// The key provider (the default one is built on first use: it needs the master key).
    pub async fn provider(&self) -> Result<&Arc<dyn KeyProvider>, Error> {
        self.0
            .provider
            .get_or_try_init(|| async {
                let (current, previous) = self.0.secret.key_ring(KEK_PURPOSE).await?;
                let local = LocalKeyProvider::new(self.0.store.clone(), &current, &previous)?;
                Ok::<Arc<dyn KeyProvider>, Error>(Arc::new(local))
            })
            .await
    }

    /// The active key of (`tenant`, `purpose`, `kind`) on `database`; created when there is none. Two servers
    /// creating at the same time get the same key.
    pub async fn active(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
    ) -> Result<DataKey, Error> {
        check_purpose(purpose)?;
        let slot = (tenant, purpose.to_owned(), kind);
        if let Some((key, read_at)) = lock(&self.0.active).get(&slot)
            && read_at.elapsed() < ACTIVE_TTL
        {
            return Ok(key.clone());
        }
        let key = match self.read_active(database, tenant, purpose, kind).await? {
            Some(key) => key,
            None => self.create(database, tenant, purpose, kind, None).await?,
        };
        let mut active = lock(&self.0.active);
        if active.len() >= CACHE_LIMIT {
            active.clear();
        }
        active.insert(slot, (key.clone(), Instant::now()));
        Ok(key)
    }

    /// Every key of (`tenant`, `purpose`, `kind`), retired ones included, oldest first: to open or verify
    /// what older keys protected.
    pub async fn all(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
    ) -> Result<Vec<DataKey>, Error> {
        check_purpose(purpose)?;
        let rows = database.write().query_all(&select(tenant, purpose, kind, false)).await?;
        let mut keys = Vec::with_capacity(rows.len());
        for row in rows {
            keys.push(self.open_row(database, tenant, purpose, kind, &row).await?);
        }
        Ok(keys)
    }

    /// Retires the active key of (`tenant`, `purpose`, `kind`) and creates a new one; returns the new key.
    /// `last_sequence`: as for [`retire`](Self::retire).
    pub async fn rotate(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
        last_sequence: Option<i64>,
    ) -> Result<DataKey, Error> {
        check_purpose(purpose)?;
        lock(&self.0.active).remove(&(tenant, purpose.to_owned(), kind));
        self.create(database, tenant, purpose, kind, Some(last_sequence)).await
    }

    /// Retires the active key of (`tenant`, `purpose`, `kind`) without creating a new one (the next
    /// [`active`](Self::active) creates one); retired keys still open and verify. Returns how many were retired.
    ///
    /// `last_sequence`: for a key that protects a numbered sequence (an audit chain), the last number it protected —
    /// recorded so a verifier refuses anything it signs past that point (a leaked retired key cannot extend the
    /// sequence); it is sealed into the wrapped key, so editing it in the database makes the key unreadable. Read it
    /// while nothing can append: other servers may keep using the retired key for up to [`ACTIVE_TTL`], so retire a
    /// sequence's key only while no server writes to it (offline, as the audit data upgrade does).
    pub async fn retire(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
        last_sequence: Option<i64>,
    ) -> Result<u64, Error> {
        check_purpose(purpose)?;
        lock(&self.0.active).remove(&(tenant, purpose.to_owned(), kind));
        let mut retired = 0;
        for update in self.retirement(database, tenant, purpose, kind, last_sequence).await? {
            let changed = database.write().execute(&update).await?.rows_affected();
            if changed == 0 {
                return Err(errors::data_key_changed());
            }
            retired += changed;
        }
        Ok(retired)
    }

    /// Creates the key of `tenant` in the provider (if missing) and records its check value on `database`;
    /// never replaces a recorded key. Run by `autoxide keys init`.
    pub async fn init_tenant(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<KeyCheck, Error> {
        let provider = self.provider().await?;
        if let Some((_, check, destroyed)) = read_tenant_key(database, tenant).await? {
            if destroyed {
                return Err(errors::tenant_key_missing(tenant));
            }
            return match provider.tenant_key_check(tenant).await? {
                Some(found) if found.matches(&check) => Ok(check),
                _ => Err(errors::tenant_key_missing(tenant)),
            };
        }
        // Khoá bền trên đĩa (hay đã có trong KMS) trước khi database ghi nhận dấu vân tay.
        let check = provider.create_tenant_key(tenant).await?;
        let insert = Query::insert()
            .into_table(Alias::new(TENANT_KEYS))
            .columns(["tenant_id", "provider", "check_value", "created_at"].map(Alias::new))
            .values([
                tenant.as_uuid().into(),
                provider.name().into(),
                check.as_str().into(),
                Timestamp::now().into(),
            ])
            .map_err(|error| Error::internal(error.to_string()))?
            .on_conflict(OnConflict::column(Alias::new("tenant_id")).do_nothing().to_owned())
            .to_owned();
        database.write().execute(&insert).await?;
        match read_tenant_key(database, tenant).await? {
            Some((_, recorded, false)) if recorded.matches(&check) => Ok(check),
            _ => Err(errors::tenant_key_missing(tenant)),
        }
    }

    /// State of the key of `tenant` (for `autoxide keys status` and `autoxide doctor`).
    pub async fn tenant_key_state(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<TenantKeyState, Error> {
        let Some((_, check, destroyed)) = read_tenant_key(database, tenant).await? else {
            return Ok(TenantKeyState::None);
        };
        if destroyed {
            return Ok(TenantKeyState::Destroyed);
        }
        Ok(match self.provider().await?.tenant_key_check(tenant).await {
            Ok(Some(found)) if found.matches(&check) => TenantKeyState::Ready,
            _ => TenantKeyState::Missing,
        })
    }

    /// Destroys the key of `tenant` (crypto-shredding): data keys it wrapped cannot be opened any more, also
    /// in backups of the database. Keys wrapped with the installation key (the audit chain) stay usable.
    pub async fn destroy_tenant(&self, database: &Database, tenant: TenantId) -> Result<(), Error> {
        self.provider().await?.destroy_tenant_key(tenant).await?;
        let update = Query::update()
            .table(Alias::new(TENANT_KEYS))
            .value(Alias::new("destroyed_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
            .and_where(Expr::col(Alias::new("destroyed_at")).is_null())
            .to_owned();
        database.write().execute(&update).await?;
        lock(&self.0.verified).remove(&tenant);
        lock(&self.0.opened).clear();
        lock(&self.0.active).retain(|(owner, _, _), _| *owner != tenant);
        Ok(())
    }

    /// Counts of the data keys of `tenant`, by purpose and kind.
    pub async fn counts(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<Vec<KeyCount>, Error> {
        let query = Query::select()
            .columns(["purpose", "kind", "retired_at"].map(Alias::new))
            .from(Alias::new(DATA_KEYS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
            .order_by(Alias::new("purpose"), Order::Asc)
            .order_by(Alias::new("kind"), Order::Asc)
            .to_owned();
        let mut counts: Vec<KeyCount> = Vec::new();
        for row in database.read().query_all(&query).await? {
            let purpose: String = row.try_get("", "purpose")?;
            let kind: String = row.try_get("", "kind")?;
            let retired = row.try_get::<Option<Timestamp>>("", "retired_at")?.is_some();
            let entry = match counts.last_mut() {
                Some(last) if last.purpose == purpose && last.kind == kind => last,
                _ => {
                    counts.push(KeyCount { purpose, kind, active: 0, retired: 0 });
                    counts.last_mut().ok_or_else(|| Error::internal("empty key counts"))?
                }
            };
            if retired { entry.retired += 1 } else { entry.active += 1 }
        }
        Ok(counts)
    }

    /// After the installation key was rotated: wraps again every data key on `database` that an old
    /// installation key wrapped; returns how many. Safe to run again.
    pub async fn rewrap(&self, database: &Database) -> Result<u64, Error> {
        let provider = self.provider().await?;
        let query = Query::select()
            .columns(
                [
                    "id",
                    "tenant_id",
                    "purpose",
                    "kind",
                    "sealed_key",
                    "retired_at",
                    "retired_sequence",
                    "wrapped_with",
                ]
                .map(Alias::new),
            )
            .from(Alias::new(DATA_KEYS))
            // tenant-scope: xoay khoá của bản cài chạm khoá của mọi khách trên database này.
            .order_by(Alias::new("id"), Order::Asc)
            .to_owned();
        let mut count = 0;
        for row in database.write().query_all(&query).await? {
            let id: Uuid = row.try_get("", "id")?;
            let tenant = TenantId::from_uuid(row.try_get::<Uuid>("", "tenant_id")?);
            let purpose: String = row.try_get("", "purpose")?;
            let kind_name: String = row.try_get("", "kind")?;
            let sealed: String = row.try_get("", "sealed_key")?;
            let kind = KeyKind::parse(&kind_name)
                .ok_or_else(|| Error::internal(format!("unknown data key kind `{kind_name}`")))?;
            let with = Sealing::wrap_of(&row, kind, tenant)?;
            if !provider.needs_rewrap(with, &sealed) {
                continue;
            }
            // Giữ đúng AAD đã bọc (đang hoạt động / đã nghỉ, kể cả khoá nghỉ kiểu cũ).
            let sealing = Sealing::of_row(&row)?;
            let (key, aad) =
                self.unseal(id, tenant, &purpose, kind, sealing, (with, &sealed)).await?;
            let fresh = provider.wrap(with, &aad, &key).await?;
            let update = Query::update()
                .table(Alias::new(DATA_KEYS))
                .value(Alias::new("sealed_key"), fresh)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("sealed_key")).eq(sealed))
                .to_owned();
            count += database.write().execute(&update).await?.rows_affected();
        }
        Ok(count)
    }

    async fn read_active(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
    ) -> Result<Option<DataKey>, Error> {
        // Kết nối ghi: khoá vừa tạo (ở máy chủ này hay máy khác) phải thấy ngay, kể cả khi đọc qua bản sao.
        let row = database.write().query_one(&select(tenant, purpose, kind, true)).await?;
        match row {
            Some(row) => Ok(Some(self.open_row(database, tenant, purpose, kind, &row).await?)),
            None => Ok(None),
        }
    }

    async fn create(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
        // `Some(last_sequence)`: cho nghỉ khoá đang hoạt động (kèm số thứ tự cuối nếu có) rồi mới tạo.
        retire_current: Option<Option<i64>>,
    ) -> Result<DataKey, Error> {
        let with = kind.wrapped_with(tenant);
        if let WrapKey::Tenant(_) = with {
            self.verify_tenant_key(database, tenant).await?;
        }
        // Bọc lại khoá sắp nghỉ trước transaction (gọi nhà cung cấp khoá ngoài transaction ghi).
        let retiring = match retire_current {
            Some(last_sequence) => {
                self.retirement(database, tenant, purpose, kind, last_sequence).await?
            }
            None => Vec::new(),
        };
        let id = Uuid::now_v7();
        let mut fresh = Zeroizing::new([0u8; 32]);
        getrandom::fill(fresh.as_mut_slice())
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        // Bọc trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi.
        let sealed = self
            .provider()
            .await?
            .wrap(with, &data_key_aad(id, tenant, purpose, kind), fresh.as_slice())
            .await?;
        let insert = Query::insert()
            .into_table(Alias::new(DATA_KEYS))
            .columns(
                ["id", "tenant_id", "purpose", "kind", "sealed_key", "created_at"].map(Alias::new),
            )
            .values([
                id.into(),
                tenant.as_uuid().into(),
                purpose.into(),
                kind.as_str().into(),
                sealed.into(),
                Timestamp::now().into(),
            ])
            .map_err(|error| Error::internal(error.to_string()))?
            .on_conflict(
                OnConflict::columns(["tenant_id", "purpose", "kind"].map(Alias::new))
                    // Kèm vị từ của partial index để cả hai database chọn đúng index.
                    .target_and_where(Expr::col(Alias::new("retired_at")).is_null())
                    .do_nothing()
                    .to_owned(),
            )
            .to_owned();
        // Khoá bọc bằng khoá của khách: câu ĐẦU của transaction cập nhật dòng khoá của khách (không đổi giá trị) và cần
        // nó còn, chưa huỷ. Lượt xoá hẳn khách đánh dấu dòng đó trong câu đầu transaction của nó
        // (`retain::mark_tenant_key_destroyed`): hai bên nối đuôi nhau trên cả hai database (Postgres READ COMMITTED:
        // câu cập nhật chờ khoá dòng rồi xét lại điều kiện trên bản mới nhất), nên không khoá nào được tạo bằng khoá của
        // khách sau khi lượt xoá đã đếm khoá cần giữ. Cùng thứ tự khoá ở hai bên: không deadlock.
        let hold = matches!(with, WrapKey::Tenant(_)).then(|| {
            Query::update()
                .table(Alias::new(TENANT_KEYS))
                .value(Alias::new("tenant_id"), Expr::col(Alias::new("tenant_id")))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
                .and_where(Expr::col(Alias::new("destroyed_at")).is_null())
                .to_owned()
        });
        database
            .write_with_retry(|| {
                let insert = insert.clone();
                let retiring = retiring.clone();
                let hold = hold.clone();
                async move {
                    let transaction = database.begin_write().await?;
                    if let Some(hold) = &hold
                        && transaction.execute(hold).await?.rows_affected() == 0
                    {
                        // Khoá của khách vừa bị huỷ (lượt xoá hẳn khách) hay không còn ghi nhận.
                        lock(&self.0.verified).remove(&tenant);
                        return Err(errors::tenant_key_missing(tenant));
                    }
                    for retire in &retiring {
                        // Dòng vừa đổi (`rotate-kek` bọc lại, máy chủ khác cho nghỉ): không lặng lẽ trả khoá cũ.
                        if transaction.execute(retire).await?.rows_affected() == 0 {
                            return Err(errors::data_key_changed());
                        }
                    }
                    transaction.execute(&insert).await?;
                    transaction.commit().await?;
                    Ok::<(), Error>(())
                }
            })
            .await?;
        // Máy chủ khác có thể đã tạo trước: luôn trả khoá đang hoạt động trong database.
        self.read_active(database, tenant, purpose, kind)
            .await?
            .ok_or_else(|| Error::internal("a data key could not be stored"))
    }

    async fn open_row(
        &self,
        database: &Database,
        tenant: TenantId,
        purpose: &str,
        kind: KeyKind,
        row: &sea_orm::QueryResult,
    ) -> Result<DataKey, Error> {
        let id: Uuid = row.try_get("", "id")?;
        let sealing = Sealing::of_row(row)?;
        let (retired, retired_sequence) = match sealing {
            Sealing::Active => (false, None),
            Sealing::Retired(sequence) => (true, sequence),
        };
        let sealed: String = row.try_get("", "sealed_key")?;
        let slot = (id, (tenant, purpose.to_owned(), kind), sealing, sealed.clone());
        if let Some(key) = lock(&self.0.opened).get(&slot).cloned() {
            return Ok(DataKey { id, key, retired, retired_sequence });
        }
        let with = Sealing::wrap_of(row, kind, tenant)?;
        if let WrapKey::Tenant(_) = with {
            self.verify_tenant_key(database, tenant).await?;
        }
        let (opened, _) = self.unseal(id, tenant, purpose, kind, sealing, (with, &sealed)).await?;
        let bytes: [u8; 32] = opened
            .as_slice()
            .try_into()
            .map_err(|_| Error::internal("a stored data key has the wrong length"))?;
        let key = Arc::new(Zeroizing::new(bytes));
        let mut opened = lock(&self.0.opened);
        if opened.len() >= CACHE_LIMIT {
            opened.clear();
        }
        opened.insert(slot, key.clone());
        Ok(DataKey { id, key, retired, retired_sequence })
    }

    /// The tenant key recorded on `database` must be the one the provider holds; checked once per process.
    pub(super) async fn verify_tenant_key(
        &self,
        database: &Database,
        tenant: TenantId,
    ) -> Result<(), Error> {
        if lock(&self.0.verified).contains(&tenant) {
            return Ok(());
        }
        match self.tenant_key_state(database, tenant).await? {
            TenantKeyState::Ready => {
                lock(&self.0.verified).insert(tenant);
                Ok(())
            }
            TenantKeyState::None => Err(errors::tenant_key_not_initialized(tenant)),
            TenantKeyState::Missing | TenantKeyState::Destroyed => {
                Err(errors::tenant_key_missing(tenant))
            }
        }
    }
}

/// Purpose names: `<module>.<name>`, lowercase letters, digits, `_` and `.`, at most 120 characters.
pub(crate) fn check_purpose(purpose: &str) -> Result<(), Error> {
    let valid = purpose.len() <= 120
        && purpose
            .split_once('.')
            .is_some_and(|(module, rest)| !module.is_empty() && !rest.is_empty())
        && purpose
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.');
    if valid {
        Ok(())
    } else {
        Err(Error::internal(format!("`{purpose}` is not a valid key purpose (`<module>.<name>`)")))
    }
}

/// Associated data of a wrapped data key: id, tenant, purpose and kind. A wrapped key copied to another
/// row, tenant, purpose or kind cannot be opened.
pub(super) fn data_key_aad(id: Uuid, tenant: TenantId, purpose: &str, kind: KeyKind) -> Vec<u8> {
    framed(&[
        b"autoxide.data_key.v1",
        id.as_bytes(),
        tenant.as_uuid().as_bytes(),
        purpose.as_bytes(),
        kind.as_str().as_bytes(),
    ])
}

pub(super) fn select(
    tenant: TenantId,
    purpose: &str,
    kind: KeyKind,
    active_only: bool,
) -> sea_orm::sea_query::SelectStatement {
    let mut query = Query::select();
    query
        .columns(
            ["id", "sealed_key", "retired_at", "retired_sequence", "wrapped_with"].map(Alias::new),
        )
        .from(Alias::new(DATA_KEYS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("purpose")).eq(purpose))
        .and_where(Expr::col(Alias::new("kind")).eq(kind.as_str()))
        .order_by(Alias::new("id"), Order::Asc);
    if active_only {
        query.and_where(Expr::col(Alias::new("retired_at")).is_null());
    }
    query.to_owned()
}

/// (provider, check value, destroyed) of the key of `tenant` recorded on `database`.
async fn read_tenant_key(
    database: &Database,
    tenant: TenantId,
) -> Result<Option<(String, KeyCheck, bool)>, Error> {
    let query = Query::select()
        .columns(["provider", "check_value", "destroyed_at"].map(Alias::new))
        .from(Alias::new(TENANT_KEYS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    let Some(row) = database.write().query_one(&query).await? else { return Ok(None) };
    Ok(Some((
        row.try_get("", "provider")?,
        KeyCheck::new(row.try_get::<String>("", "check_value")?),
        row.try_get::<Option<Timestamp>>("", "destroyed_at")?.is_some(),
    )))
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // Khoá hỏng (một luồng panic khi đang giữ) vẫn dùng được dữ liệu bên trong.
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purpose_hop_le() {
        assert!(check_purpose("audit.chain").is_ok());
        assert!(check_purpose("ledger.payout.account").is_ok());
        for bad in ["audit", ".x", "x.", "Audit.chain", "a b.c", &"a.".repeat(70)] {
            assert!(check_purpose(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn aad_rang_buoc_tung_phan() {
        let (id, tenant) = (Uuid::now_v7(), TenantId::from_uuid(Uuid::now_v7()));
        let base = data_key_aad(id, tenant, "a.b", KeyKind::Chain);
        assert_ne!(base, data_key_aad(Uuid::now_v7(), tenant, "a.b", KeyKind::Chain));
        assert_ne!(
            base,
            data_key_aad(id, TenantId::from_uuid(Uuid::now_v7()), "a.b", KeyKind::Chain)
        );
        assert_ne!(base, data_key_aad(id, tenant, "a.c", KeyKind::Chain));
        assert_ne!(base, data_key_aad(id, tenant, "a.b", KeyKind::Sign));
        for kind in [KeyKind::Data, KeyKind::Chain, KeyKind::Sign, KeyKind::Lock, KeyKind::Index] {
            assert_eq!(KeyKind::parse(kind.as_str()), Some(kind));
        }
    }
}

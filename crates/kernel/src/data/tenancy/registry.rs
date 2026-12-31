//! The register of tenants: who a request, a job or an event is for, and the one database that holds every tenant's data
//! (`DATABASE_URL`), told apart by `tenant_id`.
//!
//! - `single` mode: everything is the default tenant; no extra queries, so the hot path is as in a single-tenant install.
//! - `multi` mode: looks up a tenant by ID / slug / domain through control-plane tables, keeping results in a
//!   cache with a TTL (`AUTOXIDE_TENANCY_CACHE_SECONDS`); when a tenant is edited on this server,
//!   [`DatabaseRegistry::invalidate`] runs at once, and other servers see it after at most the TTL.

use crate::time::Timestamp;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query, SelectStatement};
use sea_orm::{ConnectionTrait, QueryResult};
use uuid::Uuid;

use super::verified_domains::DomainOwner;
use super::{
    DEFAULT_TENANT, TenancyConfig, TenancyMode, TenantContext, TenantId, TenantStatus, errors,
};
use crate::database::Database;
use crate::error::Error;
use crate::module::Slot;
use crate::secret::SecretKey;
use crate::storage::Storage;

/// The tenants of the installation and their database. Cheap to clone (it holds an `Arc` inside).
#[derive(Clone)]
pub struct DatabaseRegistry(Arc<Inner>);

struct Inner {
    mode: TenancyMode,
    config: TenancyConfig,
    control: Database,
    default: TenantContext,
    tenants: Mutex<HashMap<TenantId, (Instant, TenantContext)>>,
    slugs: Mutex<HashMap<String, (Instant, TenantId)>>,
    /// Raised by every [`DatabaseRegistry::invalidate`]: a row read before one is not cached after it
    /// ([`DatabaseRegistry::context_of`]).
    edits: AtomicU64,
    /// Every verified domain → its tenant, for CORS and `tenant_by_domain`: `None` until read, or after a domain
    /// changed on this server.
    verified: super::verified_domains::VerifiedDomains,
    /// The program's root key; the `kernel` module sets it at startup. Shared with every tenant context the registry
    /// builds (`TenantContext::secret`: keyed limiter keys).
    secret: Arc<OnceLock<SecretKey>>,
    /// The file storage (published by the `files` module); filled after every module starts.
    storage: Slot<Option<Arc<dyn Storage>>>,
}

/// A weak handle to a [`DatabaseRegistry`] (see [`watch`]).
//
// `Weak`: con trỏ không tính vào số chủ sở hữu của `Arc`; khi chủ cuối cùng bỏ đi, vùng nhớ được giải phóng và
// `Weak` chỉ còn biết "đã mất". Dùng nó để hỏi "còn ai giữ registry không" mà chính câu hỏi không giữ registry sống.
#[derive(Debug, Clone)]
pub struct RegistryWatch(Weak<Inner>);

impl RegistryWatch {
    /// Something still holds the registry (a clone of it, or a service built on it).
    pub fn is_alive(&self) -> bool {
        self.0.strong_count() > 0
    }
}

/// The registry of the installation on `control`, according to `config`. (A module that needs a registry of its own, in a
/// test, uses [`DatabaseRegistry::single`].)
pub fn registry(control: Database, config: TenancyConfig) -> DatabaseRegistry {
    DatabaseRegistry::build(control, config)
}

/// A handle that does not keep `registry` alive: tells whether anything still holds the registry once the program built
/// on it was dropped. For leak checks in tests.
pub fn watch(registry: &DatabaseRegistry) -> RegistryWatch {
    RegistryWatch(Arc::downgrade(&registry.0))
}

impl std::fmt::Debug for DatabaseRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseRegistry").field("mode", &self.0.mode).finish_non_exhaustive()
    }
}

/// Locks `mutex` even if another thread panicked while holding it: the data inside is only a cache.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DatabaseRegistry {
    /// Registry of `single` mode: every request is the default tenant on `control`. Kernel and test kit only: a
    /// module receives the program's registry (`context.kernel()`), it never builds one (its default tenant is the
    /// platform tenant).
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn single(control: Database) -> Self {
        Self::build(control, TenancyConfig::default())
    }

    fn build(control: Database, config: TenancyConfig) -> Self {
        let secret = Arc::new(OnceLock::new());
        DatabaseRegistry(Arc::new(Inner {
            mode: config.mode,
            default: TenantContext::default_on(control.clone()).with_secret(Arc::clone(&secret)),
            config,
            control,
            tenants: Mutex::default(),
            slugs: Mutex::default(),
            edits: AtomicU64::new(0),
            verified: Default::default(),
            secret,
            storage: Slot::default(),
        }))
    }

    pub fn mode(&self) -> TenancyMode {
        self.0.mode
    }

    pub fn config(&self) -> &TenancyConfig {
        &self.0.config
    }

    /// The database of the installation: the control-plane tables and every tenant's data.
    pub fn control(&self) -> &Database {
        &self.0.control
    }

    /// The default tenant (the platform tenant) on the control database.
    pub fn default_tenant(&self) -> TenantContext {
        self.0.default.clone()
    }

    fn ttl(&self) -> Duration {
        Duration::from_secs(self.0.config.cache_seconds)
    }

    /// The context of tenant `id`. Missing: `tenant_not_found`.
    pub async fn tenant(&self, id: TenantId) -> Result<TenantContext, Error> {
        if self.0.mode == TenancyMode::Single {
            return if id == DEFAULT_TENANT {
                Ok(self.default_tenant())
            } else {
                Err(errors::tenant_not_found(&id.to_string()))
            };
        }
        // Đọc cache ở một câu riêng: khoá được trả ngay, không giữ qua `await` bên dưới.
        let cached = lock(&self.0.tenants).get(&id).cloned();
        if let Some((at, tenant)) = cached
            && at.elapsed() < self.ttl()
        {
            return Ok(tenant);
        }
        // Bản vừa commit, không phải bản sao đọc: khách vừa bị khoá mà bản sao chưa theo kịp thì dòng cũ nằm trong bản nhớ tới hết
        // hạn. Mỗi khách nhiều nhất một câu mỗi hạn bản nhớ.
        let edits = self.edits();
        let select = tenant_select().and_where(tenant_column("id").eq(id.as_uuid())).to_owned();
        let row = self.0.control.fresh_connection().query_one(&select).await?;
        let row = row.ok_or_else(|| errors::tenant_not_found(&id.to_string()))?;
        self.context_of(&row, edits)
    }

    /// Every tenant that still has data (in single-tenant mode: the default tenant), for commands that walk
    /// every tenant (e.g. rebuilding the search index). A tenant whose row cannot be read is skipped, with a log entry.
    // `pub(crate)`: danh sách này mở được `tenant.db()` của mọi khách mà không cần lý do. Module đi qua
    // `TenantDirectory::every_tenant(&REASON)` (lý do khai, có đếm); binary đi qua `host::tenancy::all_tenants`.
    pub(crate) async fn all_tenants(&self) -> Result<Vec<TenantContext>, Error> {
        if self.0.mode == TenancyMode::Single {
            return Ok(vec![self.default_tenant()]);
        }
        let edits = self.edits();
        let select = tenant_select().and_where(tenant_column("status").ne("deleted")).to_owned();
        let rows = self.0.control.fresh_connection().query_all(&select).await?;
        let mut found = Vec::with_capacity(rows.len());
        for row in &rows {
            match self.context_of(row, edits) {
                Ok(tenant) => found.push(tenant),
                Err(error) => tracing::warn!(%error, "a tenant was skipped"),
            }
        }
        Ok(found)
    }

    /// The context of the tenant with short name `slug`.
    pub async fn tenant_by_slug(&self, slug: &str) -> Result<TenantContext, Error> {
        if self.0.mode == TenancyMode::Single {
            return if slug == self.0.default.slug() {
                Ok(self.default_tenant())
            } else {
                Err(errors::tenant_not_found(slug))
            };
        }
        let cached = lock(&self.0.slugs).get(slug).cloned();
        if let Some((at, id)) = cached
            && at.elapsed() < self.ttl()
        {
            return self.tenant(id).await;
        }
        let edits = self.edits();
        let select = tenant_select().and_where(tenant_column("slug").eq(slug)).to_owned();
        let row = self.0.control.fresh_connection().query_one(&select).await?;
        let row = row.ok_or_else(|| errors::tenant_not_found(slug))?;
        self.context_of(&row, edits)
    }

    /// The tenant that owns the verified domain `host`, if any. `single` mode: always `None` (does not read
    /// domains).
    pub async fn tenant_by_domain(&self, host: &str) -> Result<Option<TenantContext>, Error> {
        match self.domain_owner(host).await? {
            Some(owner) => self.tenant(owner.tenant).await.map(Some),
            None => Ok(None),
        }
    }

    /// The tenant that verified domain `host` and the unit the domain is attached to. `single` mode: always `None`.
    pub(crate) async fn domain_owner(&self, host: &str) -> Result<Option<DomainOwner>, Error> {
        if self.0.mode == TenancyMode::Single {
            return Ok(None);
        }
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        // Ảnh chụp mọi tên miền đã xác minh (chung với CORS): `Host` không phải tên miền của ai thì tra bản đồ, không
        // truy vấn và không để lại gì — dội `Host` ngẫu nhiên không đẩy được tên miền thật ra khỏi cache.
        let known = self.0.verified.known(&self.0.control, self.ttl()).await?;
        if let Some(owner) = known.owner(&host) {
            return Ok(Some(owner));
        }
        if known.is_complete() {
            return Ok(None);
        }
        // Quá trần của ảnh chụp (hơn 100 000 tên miền): tên miền ngoài ảnh chụp đọc thẳng database, không cache.
        let select = Query::select()
            .column(Alias::new("tenant_id"))
            .column(Alias::new("org_id"))
            .from(Alias::new("kernel_tenant_domains"))
            .and_where(Expr::col(Alias::new("domain")).eq(host.as_str()))
            .and_where(Expr::col(Alias::new("status")).eq("verified"))
            .to_owned();
        let row = self.0.control.read().query_one(&select).await?;
        row.as_ref().map(DomainOwner::of).transpose()
    }

    /// The tenant that verified domain `domain` (already normalized), from a snapshot of every verified domain
    /// (CORS, `http::cors`; see `verified_domains`): a domain nobody verified costs no query. `single` mode:
    /// always `None`.
    pub(crate) async fn verified_domain_owner(
        &self,
        domain: &str,
    ) -> Result<Option<TenantId>, Error> {
        if self.0.mode == TenancyMode::Single {
            return Ok(None);
        }
        let known = self.0.verified.known(&self.0.control, self.ttl()).await?;
        Ok(known.owner(domain).map(|owner| owner.tenant))
    }

    /// Number of times the verified-domain snapshot was read from the database (tests).
    #[cfg(test)]
    pub(crate) fn verified_domain_reads(&self) -> u64 {
        self.0.verified.reads()
    }

    /// The root key the tenant contexts carry. Set once (the `kernel` module sets it at startup);
    /// later calls are ignored.
    pub(crate) fn use_secret_key(&self, key: SecretKey) {
        let _ = self.0.secret.set(key);
    }

    /// The file storage of the `files` module (`None`: no module publishes one). Set once (`Modules::start_in` sets it after
    /// every module starts); later calls are ignored.
    pub(crate) fn use_storage(&self, shared: Option<Arc<dyn Storage>>) {
        self.0.storage.fill(shared);
    }

    /// Drops the file storage (with the module registry): a module's own storage may hold this registry.
    pub(crate) fn release_storage(&self) {
        self.0.storage.release();
    }

    /// The file storage (configuration of the `files` module), if a module publishes it. The error `shutting_down` (503)
    /// once the program has been dropped: do not treat that as "no files to delete".
    pub fn shared_storage(&self) -> Result<Option<Arc<dyn Storage>>, Error> {
        Ok(self.0.storage.get()?.flatten())
    }

    /// Whether a module publishes a file storage.
    pub(crate) fn has_storage(&self) -> bool {
        self.shared_storage().is_ok_and(|storage| storage.is_some())
    }

    /// Drops the domain `domain` from the cache (after verifying it, revoking it, or changing its tenant or unit on
    /// this server): the next request re-reads the table.
    pub fn invalidate_domain(&self, _domain: &str) {
        // Ảnh chụp đọc lại cả bảng nên không cần biết tên miền nào đổi.
        self.0.verified.invalidate();
    }

    /// Drops tenant `id` from the cache (after editing the tenant on this server).
    pub fn invalidate(&self, id: TenantId) {
        // Trước khi bỏ bản nhớ: lần đọc đang dở thấy số đã đổi thì không chèn lại dòng cũ nó cầm.
        self.0.edits.fetch_add(1, Ordering::SeqCst);
        lock(&self.0.tenants).remove(&id);
        lock(&self.0.slugs).retain(|_, (_, known)| *known != id);
    }

    /// How many times a tenant was edited on this server so far; taken BEFORE reading a row for
    /// [`context_of`](Self::context_of).
    fn edits(&self) -> u64 {
        self.0.edits.load(Ordering::SeqCst)
    }

    /// The context of the tenant in `row`, kept in the cache unless a tenant was edited on this server since `edits` was
    /// taken: the row may be the one from before that edit, and caching it would keep serving a tenant just suspended.
    //
    // Một số chung cho mọi khách: sửa khách hiếm, và lần đọc trùng lúc đó chỉ mất công đọc lại một lần.
    fn context_of(&self, row: &QueryResult, edits: u64) -> Result<TenantContext, Error> {
        let id = TenantId::from_uuid(row.try_get::<Uuid>("", "id")?);
        let slug: String = row.try_get("", "slug")?;
        let name: String = row.try_get("", "name")?;
        let status: String = row.try_get("", "status")?;
        let status = TenantStatus::parse(&status).ok_or_else(|| {
            Error::internal(format!("tenant {id} has an unknown status `{status}`"))
        })?;
        let read_only: bool = row.try_get("", "read_only")?;
        let data_shared_until: Option<Timestamp> = row.try_get("", "data_shared_until")?;
        let tenant = TenantContext::new(id, slug.clone(), name, status, self.0.control.clone())
            .with_read_only(read_only)
            .with_data_shared_until(data_shared_until)
            .with_secret(Arc::clone(&self.0.secret));
        let now = Instant::now();
        // So trong lúc giữ khoá của từng bản nhớ: `invalidate` tăng số rồi mới chờ khoá đó để xoá, nên hoặc thấy số đã đổi ở đây,
        // hoặc dòng vừa chèn bị chính lần xoá đó bỏ đi.
        let mut tenants = lock(&self.0.tenants);
        if self.edits() == edits {
            tenants.insert(id, (now, tenant.clone()));
        }
        drop(tenants);
        let mut slugs = lock(&self.0.slugs);
        if self.edits() == edits {
            slugs.insert(slug, (now, id));
        }
        Ok(tenant)
    }
}

fn tenant_column(column: &'static str) -> Expr {
    Expr::col(Alias::new(column))
}

/// What [`DatabaseRegistry::context_of`] reads of a tenant.
fn tenant_select() -> SelectStatement {
    Query::select()
        .columns(["id", "slug", "name", "status", "read_only", "data_shared_until"].map(Alias::new))
        .from(Alias::new("kernel_tenants"))
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use sea_orm::DatabaseConnection;

    use super::*;
    use crate::config::{Config, ConfigReader, ConfigSource};

    // Khách bị khoá trong lúc một request (hay việc nền: nhật ký request) đang đọc dòng của nó: dòng cũ đọc được không vào lại
    // bản nhớ, nên lần hỏi kế tiếp thấy khách đã khoá, không chờ hết hạn bản nhớ. Tra bằng ID, bằng tên ngắn, và lượt duyệt mọi khách.
    #[tokio::test]
    async fn dong_doc_truoc_luc_khoa_khong_vao_lai_ban_nho() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let app =
                autoxide_testkit::TestApp::builder(test).tenant("acme").build().await.unwrap();
            // Testkit dùng một bản dựng khác của kernel: kiểu khác nhau, chỉ UUID và kết nối SeaORM là chung.
            let write = app.database().write().clone();
            let id = TenantId::from_uuid(app.tenant("acme").await.unwrap().id().as_uuid());
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", test.url()),
                ("AUTOXIDE_TENANCY_MODE", "multi"),
                ("AUTOXIDE_TENANCY_CACHE_SECONDS", "3600"),
            ]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            for way in ["id", "slug", "every tenant"] {
                set_status(&write, id, "active").await;
                let mut database = Database::connect(&config.database).await.unwrap();
                // Ngay khi câu đọc đầu tiên xong (dòng cũ đã nằm trong tay lần đọc) thì có người sửa khách trên máy này.
                let edited: Arc<OnceLock<DatabaseRegistry>> = Arc::default();
                let (seen, once) = (Arc::clone(&edited), AtomicBool::new(false));
                database.observe_statements(Arc::new(move |sql: &str| {
                    if sql.contains("kernel_tenants") && !once.swap(true, Ordering::SeqCst) {
                        seen.get().unwrap().invalidate(id);
                    }
                }));
                let tenants = registry(database, config.tenancy.clone());
                edited.set(tenants.clone()).unwrap();
                let before = match way {
                    "id" => tenants.tenant(id).await.unwrap(),
                    "slug" => tenants.tenant_by_slug("acme").await.unwrap(),
                    _ => {
                        let every = tenants.all_tenants().await.unwrap();
                        every.into_iter().find(|tenant| tenant.id() == id).unwrap()
                    }
                };
                assert_eq!(before.status(), TenantStatus::Active, "{way}");
                set_status(&write, id, "suspended").await;
                let after = tenants.tenant(id).await.unwrap();
                assert_eq!(after.status(), TenantStatus::Suspended, "{way}");
                // Không ai sửa trong lúc đọc: bản nhớ giữ như thường.
                set_status(&write, id, "active").await;
                let kept = tenants.tenant_by_slug("acme").await.unwrap();
                assert_eq!(kept.status(), TenantStatus::Suspended, "{way}");
                edited.get().unwrap().control().clone().close().await.unwrap();
            }
        })
        .await
        .unwrap();
    }

    async fn set_status(write: &DatabaseConnection, id: TenantId, status: &str) {
        let update = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("status"), status)
            .and_where(tenant_column("id").eq(id.as_uuid()))
            .to_owned();
        write.execute(&update).await.unwrap();
    }
}

//! Settings that connect to external services (step 51, A-c10, A-c11): a tenant's own mail server, SMS provider,
//! payment gateway, ... - the `connection` settings group, named `<module>.connection.<kind>.<field>`.
//!
//! - A module reports each use of a connection with [`ConnectionStatus::record`] (last use, last error);
//!   `GET /api/v1/kernel/settings` returns `last_used_at` and `last_error` for each setting of a connection. A use
//!   whose outcome did not change is written at most once a minute per process, so `last_used_at` can lag by up to
//!   a minute; a change (success to error, another error, back to success) is written at once.
//! - A module declares how to test with [`StartContext::contribute::<dyn ConnectionProbe>`](crate::module::StartContext);
//!   `POST /api/v1/kernel/settings/{name}/test` tries it right away (not inside a write transaction, with a
//!   timeout) and records the result like a use.
//!
//! Table `kernel_connection_status` (tenant level): one row per (tenant, connection).

use crate::time::Timestamp;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::ExprTrait as _;
use sea_orm::sea_query::{Alias, Expr, OnConflict, Query as SqlQuery};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::Principal;
use crate::error::Error;
use crate::migration::schema;
use crate::migration::{Index, Plan, Table};
use crate::response::{Data, Problem};
use crate::tenancy::{TenantContext, TenantId};

const TABLE: &str = "kernel_connection_status";
/// A connection test waits at most this long.
const TEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The last error is kept to at most this many characters.
const ERROR_MAX: usize = 500;
/// A use with the same outcome as the last one written is written again only after this long: a busy connection (a
/// mail per order, a webhook per payment) does not write a row per use on the hot path.
const UNCHANGED_EVERY: Duration = Duration::from_secs(60);
/// More connections than this remembered: the stale ones are forgotten (at worst one extra write each).
const REMEMBERED_MAX: usize = 10_000;

/// How to test one of a module's connections.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait ConnectionProbe: Send + Sync {
    /// Connection, `<module>.connection.<kind>`, e.g. `mail.connection.smtp`.
    fn connection(&self) -> &'static str;
    /// Tests the connection of tenant `tenant` (the tenant's settings, or the server's when the tenant has
    /// not set them). Error: a sentence for the administrator to read, containing no secrets.
    async fn test(&self, tenant: &TenantContext) -> Result<(), Error>;
}

/// Registry of every module's connection tests. Cheap to clone.
#[derive(Clone, Default)]
pub struct ConnectionProbes {
    entries: Arc<RwLock<Vec<Arc<dyn ConnectionProbe>>>>,
}

impl ConnectionProbes {
    pub(crate) fn register(
        &self,
        module: &'static str,
        probe: Arc<dyn ConnectionProbe>,
    ) -> Result<(), Error> {
        let connection = probe.connection();
        if !connection.starts_with(&format!("{module}.connection.")) {
            return Err(Error::internal(format!(
                "connection probe `{connection}` of module `{module}` must be named \
                 `{module}.connection.<kind>`"
            )));
        }
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.iter().any(|known| known.connection() == connection) {
            return Err(Error::internal(format!(
                "connection probe `{connection}` is registered twice"
            )));
        }
        entries.push(probe);
        Ok(())
    }

    fn find(&self, connection: &str) -> Option<Arc<dyn ConnectionProbe>> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|probe| probe.connection() == connection)
            .cloned()
    }
}

/// Connection of a setting: `<module>.connection.<kind>` from `<module>.connection.<kind>.<field>`.
pub(crate) fn connection_of(setting: &str) -> Option<&str> {
    let mut dots = setting.match_indices('.').map(|(index, _)| index);
    let (_, second, third) = (dots.next()?, dots.next()?, dots.next()?);
    let connection = &setting[..third];
    (setting[..second].ends_with(".connection")).then_some(connection)
}

/// Last use / error of a connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub last_used_at: Option<Timestamp>,
    pub last_error: Option<String>,
}

/// Records the use of a connection (modules call it after each use). Cheap to clone.
#[derive(Clone, Copy, Default)]
pub struct ConnectionStatus;

impl ConnectionStatus {
    /// Connection `connection` of tenant `tenant` was just used; `error`: the error (containing no secrets),
    /// `None` on success (clears the old error). Never breaks the work in progress: if recording fails it
    /// only logs. The same outcome as the last one this process wrote is written again only after a minute
    /// (`last_used_at` lags by that much at most); a different outcome is written at once.
    pub async fn record(&self, tenant: &TenantContext, connection: &str, error: Option<&str>) {
        let error = error.map(truncate);
        let key = Key::of(tenant, connection);
        if WRITTEN.lock().unwrap_or_else(PoisonError::into_inner).unchanged(
            &key,
            &error,
            Instant::now(),
        ) {
            return;
        }
        save(tenant, key, error).await;
    }

    /// Like [`record`](Self::record) but always written: an administrator who just tested the connection expects
    /// to see the time of the test.
    async fn record_now(tenant: &TenantContext, connection: &str, error: Option<&str>) {
        save(tenant, Key::of(tenant, connection), error.map(truncate)).await;
    }
}

fn truncate(error: &str) -> String {
    error.chars().take(ERROR_MAX).collect()
}

/// Writes the status, then remembers it as the last one written (only when written: a failed write is tried again
/// at the next use).
async fn save(tenant: &TenantContext, key: Key, error: Option<String>) {
    match write(tenant, &key.connection, error.as_deref()).await {
        Ok(()) => {
            WRITTEN.lock().unwrap_or_else(PoisonError::into_inner).remember(
                key,
                error,
                Instant::now(),
            );
        }
        Err(failure) => {
            tracing::warn!(connection = %key.connection, error = %failure, "cannot record a connection's status");
        }
    }
}

/// One connection of one tenant on one opened database ([`Database::instance`](crate::database::Database)): two
/// databases may hold the same tenant ID (the default tenant), and each has its own row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    database: u64,
    tenant: TenantId,
    connection: String,
}

impl Key {
    fn of(tenant: &TenantContext, connection: &str) -> Self {
        Key {
            database: tenant.database().instance(),
            tenant: tenant.id(),
            connection: connection.to_owned(),
        }
    }
}

// Bộ nhớ chung của tiến trình (`static`): `ConnectionStatus` là kiểu rỗng, module tự tạo bằng chữ `ConnectionStatus`,
// nên không có chỗ nào khác giữ trạng thái chung giữa các lần gọi. Mỗi tiến trình nhớ riêng: hai tiến trình xen kẽ
// thì trạng thái trong database có thể trễ tới một phút so với lần dùng mới nhất của tiến trình kia.
static WRITTEN: LazyLock<Mutex<Written>> = LazyLock::new(Mutex::default);

/// The status each connection last had written by this process, and when.
#[derive(Default)]
struct Written(HashMap<Key, (Option<String>, Instant)>);

impl Written {
    /// Whether outcome `error` is the one last written for `key`, less than [`UNCHANGED_EVERY`] before `now`.
    fn unchanged(&self, key: &Key, error: &Option<String>, now: Instant) -> bool {
        self.0.get(key).is_some_and(|(written, at)| {
            written == error && now.saturating_duration_since(*at) < UNCHANGED_EVERY
        })
    }

    fn remember(&mut self, key: Key, error: Option<String>, now: Instant) {
        if self.0.len() >= REMEMBERED_MAX && !self.0.contains_key(&key) {
            self.0.retain(|_, (_, at)| now.saturating_duration_since(*at) < UNCHANGED_EVERY);
            if self.0.len() >= REMEMBERED_MAX {
                self.0.clear();
            }
        }
        self.0.insert(key, (error, now));
    }
}

async fn write(tenant: &TenantContext, connection: &str, error: Option<&str>) -> Result<(), Error> {
    let now = Timestamp::now();
    let insert = SqlQuery::insert()
        .into_table(Alias::new(TABLE))
        .columns(["id", "tenant_id", "connection", "last_used_at", "last_error", "updated_at"])
        .values_panic([
            uuid::Uuid::now_v7().into(),
            tenant.id().as_uuid().into(),
            connection.into(),
            now.into(),
            error.into(),
            now.into(),
        ])
        .on_conflict(
            OnConflict::columns([Alias::new("tenant_id"), Alias::new("connection")])
                .update_columns([
                    Alias::new("last_used_at"),
                    Alias::new("last_error"),
                    Alias::new("updated_at"),
                ])
                .to_owned(),
        )
        .to_owned();
    tenant.database().write().execute(&insert).await?;
    Ok(())
}

/// Status of every connection of tenant `tenant`.
pub(crate) async fn statuses(tenant: &TenantContext) -> Result<HashMap<String, Status>, Error> {
    let select = SqlQuery::select()
        .columns(["connection", "last_used_at", "last_error"])
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .to_owned();
    let mut found = HashMap::new();
    for row in tenant.database().read().query_all(&select).await? {
        found.insert(
            row.try_get("", "connection")?,
            Status {
                last_used_at: row.try_get("", "last_used_at")?,
                last_error: row.try_get("", "last_error")?,
            },
        );
    }
    Ok(found)
}

/// The result of testing a connection.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct ConnectionTest {
    /// The connection tested, `<module>.connection.<kind>`.
    #[schema(example = "mail.connection.smtp")]
    pub connection: String,
    pub ok: bool,
    /// Why it failed, for the administrator.
    pub error: Option<String>,
    pub tested_at: Timestamp,
}

#[derive(Clone)]
pub(crate) struct ConnectionsState {
    pub probes: ConnectionProbes,
}

/// Test a connection.
///
/// Requires `kernel.settings.manage` at the root unit. Tries the partner connection the setting `name` belongs to
/// (e.g. `mail.connection.smtp.url` tests the mail server) with this tenant's settings — or the
/// server's, for the ones not set — and records the result as `last_used_at` / `last_error`.
/// Gives up after 15 seconds.
#[utoipa::path(
    post,
    path = "/settings/{name}/test",
    extensions(("x-permissions" = json!(["kernel.settings.manage"]))),
    operation_id = "test_tenant_connection",
    security(("bearer" = [])),
    params(("name" = String, Path, description = "A setting of the connection, e.g. `mail.connection.smtp.url`.")),
    responses(
        (status = 200, description = "The result, whether the connection works or not.", body = Data<ConnectionTest>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.settings.manage` (`permission_denied`), or holding it only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "The setting belongs to no connection that can be tested; code `kernel.connection_untestable`.", body = Problem),
    )
)]
async fn test_tenant_connection(
    State(state): State<Arc<ConnectionsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(name): Path<String>,
) -> Result<Data<ConnectionTest>, Error> {
    // Ở nút gốc như khi đổi cấu hình đó: bộ thử dùng secret của cả khách và ghi trạng thái kết nối chung.
    principal.require_at_root(&crate::tenancy::SETTINGS_MANAGE)?;
    Ok(Data { data: test(&state.probes, &tenant, &name).await? })
}

/// Tests the connection that setting `name` belongs to, with the settings of tenant `tenant`; records the
/// result like a use. REST and the MCP tool share it.
async fn test(
    probes: &ConnectionProbes,
    tenant: &TenantContext,
    name: &str,
) -> Result<ConnectionTest, Error> {
    let probe =
        connection_of(name).and_then(|connection| probes.find(connection)).ok_or_else(|| {
            Error::not_found(
                "kernel.connection_untestable",
                "Setting `{name}` belongs to no partner connection that can be tested.",
            )
            .with_param("name", name)
        })?;
    let error = match tokio::time::timeout(TEST_TIMEOUT, probe.test(tenant)).await {
        Ok(Ok(())) => None,
        Ok(Err(error)) => Some(error.message()),
        Err(_) => Some("the partner did not answer within 15 seconds".to_owned()),
    };
    ConnectionStatus::record_now(tenant, probe.connection(), error.as_deref()).await;
    Ok(ConnectionTest {
        connection: probe.connection().to_owned(),
        ok: error.is_none(),
        error,
        tested_at: Timestamp::now(),
    })
}

/// Input of `kernel.test_connection`.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TestConnection {
    /// A setting of the connection, e.g. `mail.connection.smtp.url`.
    #[schema(example = "mail.connection.smtp.url")]
    name: String,
}

pub(crate) fn tools(probes: ConnectionProbes) -> Vec<crate::mcp::Tool> {
    vec![
        crate::mcp::Tool::new(
            "test_connection",
            "Test the partner connection a setting belongs to (e.g. `mail.connection.smtp.url` \
             tests the mail server) with the current tenant's settings, and record the result. \
             Answers `ok` and, when it failed, why. Gives up after 15 seconds.",
            move |tenant: TenantContext, principal: Principal, input: TestConnection| {
                let probes = probes.clone();
                async move {
                    principal.require_at_root(&crate::tenancy::SETTINGS_MANAGE)?;
                    test(&probes, &tenant, &input.name).await
                }
            },
        )
        .open_world()
        .requires(crate::tenancy::SETTINGS_MANAGE),
    ]
}

pub(crate) fn routes(state: ConnectionsState) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(test_tenant_connection)).with_state(Arc::new(state))
}

/// Migration that creates the table `kernel_connection_status` (tenant level, every data database).
pub(crate) struct CreateConnectionStatus;

impl crate::migration::Migration for CreateConnectionStatus {
    fn name(&self) -> &'static str {
        "m0026_create_connection_status"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("connection", 128))
                .column(schema::timestamp_with_time_zone_null("last_used_at"))
                .column(schema::string_len_null("last_error", 2000))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        plan.create_index(
            Index::unique("kernel_connection_status_connection")
                .on(TABLE, ["tenant_id", "connection"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::config::{Config, ConfigReader, ConfigSource};
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;

    fn key(database: u64) -> Key {
        Key {
            database,
            tenant: crate::tenancy::DEFAULT_TENANT,
            connection: "mail.connection.smtp".to_owned(),
        }
    }

    #[test]
    fn cung_ket_qua_trong_mot_phut_thi_khong_ghi_lai() {
        let mut written = Written::default();
        let start = Instant::now();
        let error = Some("refused".to_owned());
        assert!(!written.unchanged(&key(1), &None, start), "nothing written yet");
        written.remember(key(1), None, start);
        assert!(written.unchanged(&key(1), &None, start + Duration::from_secs(59)));
        assert!(
            !written.unchanged(&key(1), &None, start + UNCHANGED_EVERY),
            "a minute later: written"
        );
        assert!(!written.unchanged(&key(1), &error, start), "success to error: written at once");
        assert!(!written.unchanged(&key(2), &None, start), "another database: its own row");
        written.remember(key(1), error.clone(), start);
        assert!(written.unchanged(&key(1), &error, start));
        assert!(!written.unchanged(&key(1), &Some("timeout".to_owned()), start), "another error");
        assert!(!written.unchanged(&key(1), &None, start), "error to success");
    }

    #[test]
    fn nho_qua_nhieu_thi_quen_ban_cu() {
        let mut written = Written::default();
        let start = Instant::now();
        for database in 0..u64::try_from(REMEMBERED_MAX).unwrap() {
            written.remember(key(database), None, start);
        }
        let later = start + UNCHANGED_EVERY;
        written.remember(key(u64::MAX), None, later);
        assert_eq!(written.0.len(), 1, "stale entries forgotten");
        assert!(written.unchanged(&key(u64::MAX), &None, later));
    }

    // Database có bảng trạng thái kết nối, đếm câu ghi vào bảng đó.
    async fn counted_database(test: &TestDatabase) -> (TenantContext, Arc<AtomicUsize>) {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let mut database = Database::connect(&config.database).await.unwrap();
        let migrations = vec![
            Box::new(crate::tenancy::schema::CreateTenancy) as Box<dyn crate::migration::Migration>,
            Box::new(CreateConnectionStatus),
        ];
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let writes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&writes);
        database.observe_statements(Arc::new(move |sql: &str| {
            if sql.contains("INSERT") && sql.contains(TABLE) {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        }));
        (TenantContext::default_on(database), writes)
    }

    // Đường nóng: dùng kết nối liên tục với cùng kết quả chỉ ghi một lần mỗi phút; đổi kết quả thì ghi ngay. Một lần
    // mở database khác (test khác, placement khác) với cùng mã khách (khách mặc định) không bị bỏ ghi theo bộ nhớ của
    // lần mở trước.
    #[tokio::test]
    async fn chi_ghi_khi_trang_thai_doi() {
        TestDatabase::run(async |test| {
            let (tenant, writes) = counted_database(test).await;
            let connection = "mail.connection.smtp";
            let status = ConnectionStatus;
            status.record(&tenant, connection, None).await;
            status.record(&tenant, connection, None).await;
            assert_eq!(writes.load(Ordering::SeqCst), 1, "same outcome within a minute");
            status.record(&tenant, connection, Some("refused")).await;
            status.record(&tenant, connection, Some("refused")).await;
            assert_eq!(writes.load(Ordering::SeqCst), 2, "an error is written at once, once");
            status.record(&tenant, connection, Some("timed out")).await;
            assert_eq!(writes.load(Ordering::SeqCst), 3, "another error");
            assert_eq!(
                statuses(&tenant).await.unwrap()[connection].last_error.as_deref(),
                Some("timed out")
            );
            status.record(&tenant, connection, None).await;
            assert_eq!(writes.load(Ordering::SeqCst), 4, "back to success");
            assert_eq!(statuses(&tenant).await.unwrap()[connection].last_error, None);
            // Lần thử của quản trị luôn ghi (họ cần thấy giờ thử).
            ConnectionStatus::record_now(&tenant, connection, None).await;
            assert_eq!(writes.load(Ordering::SeqCst), 5, "an explicit test is always written");

            let (other, other_writes) = counted_database(test).await;
            assert_eq!(other.id(), tenant.id());
            status.record(&other, connection, None).await;
            assert_eq!(
                other_writes.load(Ordering::SeqCst),
                1,
                "another opened database is written"
            );
            assert!(statuses(&other).await.unwrap()[connection].last_used_at.is_some());
        })
        .await
        .unwrap();
    }

    #[test]
    fn ket_noi_cua_cai_dat() {
        assert_eq!(connection_of("mail.connection.smtp.url"), Some("mail.connection.smtp"));
        assert_eq!(connection_of("mail.connection.smtp.api_key"), Some("mail.connection.smtp"));
        assert_eq!(connection_of("kernel.public_url"), None);
        assert_eq!(connection_of("mail.connection.smtp"), None);
    }
}

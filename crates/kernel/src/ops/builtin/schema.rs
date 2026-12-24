//! The kernel module's migrations: the first creates every table of the kernel, the placement `main` (the control
//! database) and the default tenant; later ones change that shape.
//!
//! Tables live next to each other by plane: [`control`] (describe the tenants and their databases, data only in the
//! control database) and [`tenant`] (tenant level, on every database of data). The helper tables (`kernel_events`,
//! `kernel_jobs`, `kernel_throttle`) come from the same functions modules use.

mod control;
mod tenant;

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, HelperTable, Index, Migration, Plan, Table, schema};
use crate::tenancy::{DEFAULT_TENANT, MAIN_PLACEMENT};
use crate::time::Timestamp;

use super::NAME;

/// Helper tables of the kernel module itself: `kernel.setting_changed` and the other kernel events, the kernel's jobs
/// (`kernel.verify_domains`…), the shared rate-limit counters.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs, HelperTable::Throttle];

pub(crate) struct CreateKernel;

impl Migration for CreateKernel {
    fn name(&self) -> &'static str {
        "m0001_create_kernel"
    }

    fn up(&self, plan: &mut Plan) {
        control::create(plan);
        plan.data(SeedMain);
        tenant::create(plan);
        crate::migration::helper_tables(plan, NAME, HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        // Kiểm trước, bỏ bảng sau, cùng transaction của migration: còn khoá của khách thì không bảng nào bị bỏ.
        plan.data(crate::security::keys::schema::RefuseKeyLoss);
        crate::migration::drop_helper_tables(plan, NAME, HELPERS);
        tenant::drop(plan);
        control::drop(plan);
    }
}

/// Adds the tenant lease (`crate::tenancy::lease`) to `kernel_tenants`: who provisions or reseeds the tenant now and
/// until when, by the clock of the control database.
pub(crate) struct AddTenantLease;

impl Migration for AddTenantLease {
    fn name(&self) -> &'static str {
        "m0002_tenant_lease"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite đổi mỗi câu một cột: mỗi cột một `Alter`.
        plan.alter_table(
            Alter::table("kernel_tenants").add_column(schema::uuid_null("lease_holder")),
        );
        // Mili giây kể từ 1970 (UTC) theo đồng hồ database điều khiển: so sánh ngay trong câu lệnh, cùng một kiểu số
        // nguyên trên cả hai database.
        plan.alter_table(
            Alter::table("kernel_tenants").add_column(schema::big_integer_null("lease_until")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_tenants").drop_column("lease_until"));
        plan.alter_table(Alter::table("kernel_tenants").drop_column("lease_holder"));
    }
}

/// What an agent's command asks (`details`, shown to the people who decide; cleared after the retention period, see
/// `ops::approvals`), and one waiting approval request per command and credential: two parallel requests for the
/// same command (an agent retrying) record one request, not two. Only rows of an agent's command (`kind IS NULL`) that still wait. Two
/// indexes, one for a command sent with a credential (API key, OAuth grant) and one for a command sent without:
/// both databases treat two NULLs as different in a unique index, so one index over `api_key_id` would let two
/// parallel credential-less requests both wait.
pub(crate) struct ApprovalPendingUnique;

impl Migration for ApprovalPendingUnique {
    fn name(&self) -> &'static str {
        "m0003_approval_pending_unique"
    }

    fn up(&self, plan: &mut Plan) {
        // Bản đã phát hành tạo yêu cầu mới mỗi lần gửi lại và để dòng quá hạn ở `pending`: dọn trước, không thì
        // chỉ mục duy nhất hỏng khi nâng cấp.
        plan.data(ExpireDuplicatePending);
        plan.alter_table(
            Alter::table("kernel_approval_requests").add_column(schema::text_null("details")),
        );
        // Job dọn của khách tìm `details` đã quá hạn lưu: chỉ mục từng phần, chỉ dòng còn `details`.
        plan.create_index(
            Index::new("kernel_approval_requests_details_idx")
                .on("kernel_approval_requests", ["tenant_id", "expires_at"])
                .filter("\"details\" IS NOT NULL"),
        );
        // `NULLS NOT DISTINCT` chỉ Postgres có (SQLite không): tách hai chỉ mục từng phần, mỗi bên một nhánh của
        // `api_key_id`, để không cột nào trong chỉ mục mang NULL.
        plan.create_index(
            Index::unique("kernel_approval_requests_pending_command_idx")
                .on(
                    "kernel_approval_requests",
                    ["tenant_id", "requested_by", "api_key_id", "body_hash"],
                )
                .filter(
                    "\"status\" = 'pending' AND \"kind\" IS NULL AND \"api_key_id\" IS NOT NULL",
                ),
        );
        plan.create_index(
            Index::unique("kernel_approval_requests_pending_keyless_idx")
                .on("kernel_approval_requests", ["tenant_id", "requested_by", "body_hash"])
                .filter("\"status\" = 'pending' AND \"kind\" IS NULL AND \"api_key_id\" IS NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("kernel_approval_requests_pending_keyless_idx", "kernel_approval_requests");
        plan.drop_index("kernel_approval_requests_pending_command_idx", "kernel_approval_requests");
        plan.drop_index("kernel_approval_requests_details_idx", "kernel_approval_requests");
        plan.alter_table(Alter::table("kernel_approval_requests").drop_column("details"));
    }
}

/// The index of the dead-letter list of event deliveries (`GET /api/v1/kernel/dead-letter/events`): keyset by id
/// within a tenant, over only the deliveries that failed for good.
pub(crate) struct DeadDeliveriesPage;

impl Migration for DeadDeliveriesPage {
    fn name(&self) -> &'static str {
        "m0004_dead_deliveries_page"
    }

    fn up(&self, plan: &mut Plan) {
        // Chỉ mục từng phần (chạy trên cả hai database): chỉ dòng hỏng hẳn, nên nhỏ và không làm chậm việc ghi thường.
        plan.create_index(
            Index::new("kernel_event_deliveries_dead_page_idx")
                .on("kernel_event_deliveries", ["tenant_id", "id"])
                .filter("\"failed_at\" IS NOT NULL AND \"delivered_at\" IS NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("kernel_event_deliveries_dead_page_idx", "kernel_event_deliveries");
    }
}

/// The path of each tenant in the tenant tree (`kernel_tenants.path`: the ids of its ancestors, root first, then its
/// own) and its index: the descendants of a tenant are one range of the index, so their list pages by keyset.
pub(crate) struct TenantPath;

impl Migration for TenantPath {
    fn name(&self) -> &'static str {
        "m0005_tenant_path"
    }

    fn up(&self, plan: &mut Plan) {
        // Cột NOT NULL thêm vào bảng có sẵn cần giá trị mặc định; bước dữ liệu điền đúng giá trị ngay sau đó.
        plan.alter_table(
            Alter::table("kernel_tenants").add_column(schema::text("path").default("")),
        );
        plan.data(FillTenantPaths);
        plan.create_index(
            Index::new("kernel_tenants_path_idx").on("kernel_tenants", ["path", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("kernel_tenants_path_idx", "kernel_tenants");
        plan.alter_table(Alter::table("kernel_tenants").drop_column("path"));
    }
}

/// The route into the tenant of each logged request (`kernel_request_log.access`, `access_id`) and its "view as"
/// session (`view_session_id`), with the indexes that list every call of one support grant / delegation or one
/// session by keyset.
pub(crate) struct RequestLogAccess;

impl Migration for RequestLogAccess {
    fn name(&self) -> &'static str {
        "m0006_request_log_access"
    }

    fn up(&self, plan: &mut Plan) {
        // Dòng cũ không ghi đường vào: mặc định `direct` (dòng của nhân sự hỗ trợ vẫn nhận ra qua `actor_kind`, và nhật
        // ký chỉ giữ vài ngày nên dòng cũ sớm hết hạn).
        // SQLite đổi mỗi câu một cột: mỗi cột một `Alter`.
        plan.alter_table(
            Alter::table("kernel_request_log")
                .add_column(schema::string_len("access", 16).default("direct")),
        );
        plan.alter_table(
            Alter::table("kernel_request_log").add_column(schema::uuid_null("access_id")),
        );
        plan.alter_table(
            Alter::table("kernel_request_log").add_column(schema::uuid_null("view_session_id")),
        );
        // Chỉ mục từng phần: gần hết dòng là người vào thẳng (cột NULL), nên chỉ mục nhỏ và không làm chậm việc ghi.
        // Cả hai database dùng được chỉ mục với điều kiện `cột = giá trị` (suy ra `IS NOT NULL`).
        plan.create_index(
            Index::new("kernel_request_log_access_idx")
                .on("kernel_request_log", ["tenant_id", "access_id", "id"])
                .filter("\"access_id\" IS NOT NULL"),
        );
        plan.create_index(
            Index::new("kernel_request_log_view_session_idx")
                .on("kernel_request_log", ["tenant_id", "view_session_id", "id"])
                .filter("\"view_session_id\" IS NOT NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("kernel_request_log_view_session_idx", "kernel_request_log");
        plan.drop_index("kernel_request_log_access_idx", "kernel_request_log");
        plan.alter_table(Alter::table("kernel_request_log").drop_column("view_session_id"));
        plan.alter_table(Alter::table("kernel_request_log").drop_column("access_id"));
        plan.alter_table(Alter::table("kernel_request_log").drop_column("access"));
    }
}

/// Which key wraps each data key, when not the one its kind decides (`kernel_data_keys.wrapped_with`): `installation`
/// for the keys of a retained table (`Manifest::retained_keys`) wrapped again with the installation key when their
/// tenant was erased, so the kept rows stay readable after the tenant key is destroyed. Empty: the kind decides.
pub(crate) struct RetainedDataKeys;

impl Migration for RetainedDataKeys {
    fn name(&self) -> &'static str {
        "m0007_retained_data_keys"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("kernel_data_keys")
                .add_column(schema::string_len_null("wrapped_with", 16)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Lùi khi còn khoá đã bọc lại: khoá đó sẽ bị mở bằng khoá của khách (đã huỷ) — mất dữ liệu phải giữ. Từ chối.
        plan.data(RefuseRetainedKeyLoss);
        plan.alter_table(Alter::table("kernel_data_keys").drop_column("wrapped_with"));
    }
}

/// The marks of merges whose copy is committed (`tenancy::relocate::combine`), with the rows per table (`tables`, JSON):
/// written in the transaction that copies them, deleted when the merge ends.
pub(crate) struct RelocationMerges;

impl Migration for RelocationMerges {
    fn name(&self) -> &'static str {
        "m0009_relocation_merges"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_relocation_merges")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("relocation_id"))
                .column(schema::text("tables"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "relocation_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_relocation_merges");
    }
}

/// The values of the sentences bulk import keeps (`kernel_import_errors.params`, `kernel_imports.error_params`, JSON):
/// the sentence is stored as its template and told in the language of whoever reads it. Rows already there (`NULL`) keep
/// their finished English sentence.
pub(crate) struct ImportErrorParams;

impl Migration for ImportErrorParams {
    fn name(&self) -> &'static str {
        "m0010_import_error_params"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("kernel_import_errors").add_column(schema::text_null("params")),
        );
        plan.alter_table(
            Alter::table("kernel_imports").add_column(schema::text_null("error_params")),
        );
    }

    // Lùi: câu của lượt nhập mới còn lại dạng mẫu chưa điền (`{max}`) tới khi job dọn xoá lượt đó — chỉ là chữ hiển
    // thị, `code` và cột vẫn đủ.
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_imports").drop_column("error_params"));
        plan.alter_table(Alter::table("kernel_import_errors").drop_column("params"));
    }
}

/// The lifecycle of a record share: `kernel_shares.temporary_until` (the end of the granter's activated role when they
/// shared; NULL: made with standing permissions), so such shares can be withdrawn when that access ends early; and
/// `kernel_shares.ended_at` (revoked or withdrawn; NULL: not ended), so offline sync can tell the subject's devices to
/// drop the record — the row is purged after the sync retention period.
pub(crate) struct ShareLifecycle;

impl Migration for ShareLifecycle {
    fn name(&self) -> &'static str {
        "m0008_share_lifecycle"
    }

    fn up(&self, plan: &mut Plan) {
        // Chia sẻ có sẵn: NULL (không biết đã tạo bằng quyền tạm hay không; hạn của chúng đã bị cắt theo hạn quyền tạm
        // khi chia cho chính mình) và chưa kết thúc. Mỗi cột một bước: SQLite thêm từng cột một.
        plan.alter_table(
            Alter::table("kernel_shares")
                .add_column(schema::timestamp_with_time_zone_null("temporary_until")),
        );
        plan.alter_table(
            Alter::table("kernel_shares")
                .add_column(schema::timestamp_with_time_zone_null("ended_at")),
        );
        // Theo người chia: rút chia sẻ của một người khi quyền tạm kết thúc sớm, bỏ id người chia khi xoá tài khoản.
        plan.create_index(
            Index::new("kernel_shares_granted_by_idx")
                .on("kernel_shares", ["tenant_id", "granted_by", "id"]),
        );
        // Luồng sync đọc chia sẻ đã kết thúc / đã hết hạn TỚI một người nhận (người, role, nút, key) của một loại bản ghi
        // theo keyset (lúc kết thúc, id): mỗi người nhận một khoảng index, không quét chia sẻ của cả khách.
        plan.create_index(
            Index::new("kernel_shares_ended_idx")
                .on(
                    "kernel_shares",
                    ["tenant_id", "subject_kind", "subject_id", "object_kind", "ended_at", "id"],
                )
                .filter("\"ended_at\" IS NOT NULL"),
        );
        plan.create_index(
            Index::new("kernel_shares_expires_idx")
                .on(
                    "kernel_shares",
                    ["tenant_id", "subject_kind", "subject_id", "object_kind", "expires_at", "id"],
                )
                .filter("\"ended_at\" IS NULL AND \"expires_at\" IS NOT NULL"),
        );
        // Worker dọn dòng đã kết thúc quá hạn giữ của sync (mọi khách): chỉ các dòng đó.
        plan.create_index(
            Index::new("kernel_shares_ended_sweep_idx")
                .on("kernel_shares", ["ended_at"])
                .filter("\"ended_at\" IS NOT NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        // Dòng đã kết thúc không còn cột để phân biệt: xoá trước, không thì chúng thành chia sẻ còn hiệu lực.
        plan.data(DropEndedShares);
        plan.drop_index("kernel_shares_ended_sweep_idx", "kernel_shares");
        plan.drop_index("kernel_shares_expires_idx", "kernel_shares");
        plan.drop_index("kernel_shares_ended_idx", "kernel_shares");
        plan.drop_index("kernel_shares_granted_by_idx", "kernel_shares");
        plan.alter_table(Alter::table("kernel_shares").drop_column("ended_at"));
        plan.alter_table(Alter::table("kernel_shares").drop_column("temporary_until"));
    }
}

/// Refuses to revert `m0007_retained_data_keys` while a data key is wrapped again for a retained table.
struct RefuseRetainedKeyLoss;

#[async_trait::async_trait]
impl DataStep for RefuseRetainedKeyLoss {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: kiểm trước khi lùi migration, đếm khoá của mọi khách.
        let rows = db
            .sql("SELECT COUNT(id) FROM kernel_data_keys WHERE wrapped_with IS NOT NULL")
            .all::<(i64,)>()
            .await?
            .first()
            .map_or(0, |(rows,)| *rows);
        if rows > 0 {
            return Err(Error::internal(format!(
                "{rows} data key(s) of erased tenants are kept for retained tables: rolling back would make \
                 the data they protect unreadable"
            )));
        }
        Ok(())
    }
}

/// Deletes ended shares before `ended_at` goes (rolling back `m0008_share_lifecycle`): without the column they would
/// read as live shares again.
struct DropEndedShares;

#[async_trait::async_trait]
impl DataStep for DropEndedShares {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: lùi migration, xoá dòng đã kết thúc của mọi khách.
        db.sql("DELETE FROM kernel_shares WHERE ended_at IS NOT NULL").execute().await?;
        Ok(())
    }
}

/// Fills `kernel_tenants.path` from `parent_id`. A parent that is missing (or a loop in old data) ends the chain there:
/// the tenant counts as a top tenant rather than being left without a path.
struct FillTenantPaths;

// Chép số (không dùng hằng của mã đang chạy): migration giữ đúng hành vi lúc viết dù trần đổi sau này.
const MAX_DEPTH: usize = 32;

#[async_trait::async_trait]
impl DataStep for FillTenantPaths {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use std::collections::HashMap;
        let rows = db
            .sql("SELECT id, parent_id FROM kernel_tenants")
            .all::<(uuid::Uuid, Option<uuid::Uuid>)>()
            .await?;
        let parents: HashMap<uuid::Uuid, Option<uuid::Uuid>> = rows.iter().copied().collect();
        for (id, _) in &rows {
            // Đi lên tới gốc (hay tới khi gặp cha không có / vòng), rồi ghép từ gốc xuống.
            let mut chain = vec![*id];
            let mut current = *id;
            while let Some(Some(parent)) = parents.get(&current) {
                if chain.contains(parent) || !parents.contains_key(parent) {
                    break;
                }
                chain.push(*parent);
                current = *parent;
            }
            // Trần độ sâu cây khách (`MAX_TENANT_DEPTH`, 32): chuỗi cũ sâu hơn cắt thành từng khúc 32 tầng — khách ở tầng
            // 33, 65… thành gốc của khúc mới. Mọi khách trong một khúc cùng tiền tố nên con cháu vẫn liền một khoảng, và
            // index không gặp đường dẫn quá kích thước khoá B-tree của Postgres.
            let keep = (chain.len() - 1) % MAX_DEPTH + 1;
            chain.truncate(keep);
            let path: String = chain.iter().rev().map(|id| id.simple().to_string()).collect();
            db.sql("UPDATE kernel_tenants SET path = :path WHERE id = :id")
                .bind("path", path)
                .bind("id", *id)
                .execute()
                .await?;
        }
        Ok(())
    }
}

/// Before the unique index: marks `expired` the waiting commands that ran out of time, then, of the waiting copies of
/// one command (same tenant, person, credential or both without one, hash), all but the newest (UUIDv7: the largest
/// id).
struct ExpireDuplicatePending;

#[async_trait::async_trait]
impl DataStep for ExpireDuplicatePending {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        db.sql(
            "UPDATE kernel_approval_requests SET status = 'expired' \
             WHERE status = 'pending' AND kind IS NULL AND expires_at <= :now",
        )
        .bind("now", Timestamp::now())
        .execute()
        .await?;
        db.sql(
            "UPDATE kernel_approval_requests SET status = 'expired' \
             WHERE status = 'pending' AND kind IS NULL AND EXISTS ( \
               SELECT 1 FROM kernel_approval_requests newer \
               WHERE newer.status = 'pending' AND newer.kind IS NULL \
                 AND newer.tenant_id = kernel_approval_requests.tenant_id \
                 AND newer.requested_by = kernel_approval_requests.requested_by \
                 AND (newer.api_key_id = kernel_approval_requests.api_key_id \
                      OR (newer.api_key_id IS NULL AND kernel_approval_requests.api_key_id IS NULL)) \
                 AND newer.body_hash = kernel_approval_requests.body_hash \
                 AND newer.id > kernel_approval_requests.id)",
        )
        .execute()
        .await?;
        Ok(())
    }
}

/// Seeds the placement `main` and the default tenant (fixed IDs).
struct SeedMain;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[async_trait::async_trait]
impl DataStep for SeedMain {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        let backend = match db.backend() {
            crate::config::DatabaseBackend::Postgres => "postgres",
            crate::config::DatabaseBackend::Sqlite => "sqlite",
        };
        db.sql(
            "INSERT INTO kernel_placements (id, name, kind, backend, schema_state, created_at, updated_at) \
             VALUES (:id, 'main', 'shared', :backend, 'ready', :now, :now)",
        )
        .bind("id", MAIN_PLACEMENT.as_uuid())
        .bind("backend", backend.to_owned())
        .bind("now", now)
        .execute()
        .await?;
        db.sql(
            "INSERT INTO kernel_tenants (id, slug, name, status, placement_id, created_at, updated_at) \
             VALUES (:id, 'default', 'Default', 'active', :placement, :now, :now)",
        )
        .bind("id", DEFAULT_TENANT.as_uuid())
        .bind("placement", MAIN_PLACEMENT.as_uuid())
        .bind("now", now)
        .execute()
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, ConfigReader, ConfigSource};
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;
    use sea_orm::ConnectionTrait;
    use sea_orm::sea_query::{Alias, Query};
    use uuid::Uuid;

    fn insert(
        id: u128,
        key: Option<u128>,
        hash: &str,
        expires_in_hours: i64,
    ) -> sea_orm::sea_query::InsertStatement {
        let now = Timestamp::now();
        Query::insert()
            .into_table(Alias::new("kernel_approval_requests"))
            .columns(
                [
                    "id",
                    "tenant_id",
                    "requested_by",
                    "api_key_id",
                    "summary",
                    "body_hash",
                    "permissions",
                    "status",
                    "expires_at",
                    "created_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                Uuid::from_u128(id).into(),
                Uuid::from_u128(0xA).into(),
                Uuid::from_u128(0xB).into(),
                key.map(Uuid::from_u128).into(),
                "DELETE /x".into(),
                hash.into(),
                "[]".into(),
                "pending".into(),
                (now + jiff::SignedDuration::from_hours(expires_in_hours)).into(),
                now.into(),
            ])
            .to_owned()
    }

    // Nâng cấp từ bản cũ: yêu cầu trùng và yêu cầu quá hạn còn `pending` được dọn để chỉ mục duy nhất tạo được.
    #[tokio::test]
    async fn nang_cap_don_yeu_cau_pending_trung_va_qua_han() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrator = Migrator::new(vec![ModuleMigrations::new(
                "kernel",
                crate::ops::builtin::migrations(),
            )])
            .unwrap();
            migrator.up(&database).await.unwrap();
            // Lùi về trước m0003 (bỏ chỉ mục; lùi cả các migration sau nó), dựng dữ liệu của bản cũ.
            let after = u32::try_from(crate::ops::builtin::migrations().len() - 2).unwrap();
            migrator.down(&database, "kernel", after).await.unwrap();
            let write = database.write();
            let backend = write.get_database_backend();
            for statement in [
                insert(1, Some(10), "h", 1),    // cũ, trùng với dòng 2
                insert(2, Some(10), "h", 1),    // mới nhất: giữ
                insert(3, Some(10), "old", -1), // quá hạn nhưng còn `pending`
                insert(4, Some(11), "h", 1),    // credential khác: giữ
                insert(6, None, "h", 1),        // không credential, cũ: trùng với dòng 7
                insert(7, None, "h", 1),        // không credential, mới nhất: giữ
            ] {
                write.execute_raw(backend.build(&statement)).await.unwrap();
            }
            migrator.up(&database).await.unwrap();

            let select = Query::select()
                .columns(["id", "status"].map(Alias::new))
                .from(Alias::new("kernel_approval_requests"))
                .to_owned();
            let rows = write.query_all_raw(backend.build(&select)).await.unwrap();
            let mut status: Vec<(Uuid, String)> = rows
                .iter()
                .map(|row| (row.try_get("", "id").unwrap(), row.try_get("", "status").unwrap()))
                .collect();
            status.sort();
            let expect = |n: u128, s: &str| (Uuid::from_u128(n), s.to_owned());
            assert_eq!(
                status,
                [
                    expect(1, "expired"),
                    expect(2, "pending"),
                    expect(3, "expired"),
                    expect(4, "pending"),
                    expect(6, "expired"),
                    expect(7, "pending"),
                ]
            );
            // Chỉ mục có hiệu lực: thêm bản trùng của dòng đang chờ bị từ chối, có hay không có credential.
            let again = write.execute_raw(backend.build(&insert(5, Some(10), "h", 1))).await;
            assert!(again.is_err());
            let keyless = write.execute_raw(backend.build(&insert(8, None, "h", 1))).await;
            assert!(keyless.is_err(), "hai dòng chờ không credential của cùng lệnh");
            // Lệnh khác (hash khác) không credential vẫn ghi được.
            write.execute_raw(backend.build(&insert(9, None, "other", 1))).await.unwrap();
        })
        .await
        .unwrap();
    }

    // Nâng cấp lên m0005: mọi khách có đường dẫn cây (gốc trước, rồi tới chính nó); cha không có hay vòng thì dừng
    // ở đó.
    #[tokio::test]
    async fn nang_cap_dien_duong_dan_cay_khach() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrator = Migrator::new(vec![ModuleMigrations::new(
                "kernel",
                crate::ops::builtin::migrations(),
            )])
            .unwrap();
            migrator.up(&database).await.unwrap();
            // Lùi tới trước m0005 (mọi migration sau nó lùi theo).
            let steps = crate::ops::builtin::migrations()
                .iter()
                .rev()
                .position(|migration| migration.name() == "m0005_tenant_path")
                .unwrap()
                + 1;
            let steps = u32::try_from(steps).unwrap();
            migrator.down(&database, "kernel", steps).await.unwrap();
            let (top, mid, low, orphan, loop_a, loop_b, gone) = (
                Uuid::now_v7(),
                Uuid::now_v7(),
                Uuid::now_v7(),
                Uuid::now_v7(),
                Uuid::now_v7(),
                Uuid::now_v7(),
                Uuid::now_v7(),
            );
            let write = database.write();
            let backend = write.get_database_backend();
            let mut rows = vec![
                (top, None, "top".to_owned()),
                (mid, Some(top), "mid".to_owned()),
                (low, Some(mid), "low".to_owned()),
                (orphan, Some(gone), "orphan".to_owned()),
                (loop_a, Some(loop_b), "loop-a".to_owned()),
                (loop_b, Some(loop_a), "loop-b".to_owned()),
            ];
            // Chuỗi cũ 34 tầng (trước khi có trần độ sâu): cắt thành khúc 32 tầng.
            let deep: Vec<Uuid> = (0..34).map(|_| Uuid::now_v7()).collect();
            for (level, id) in deep.iter().enumerate() {
                let parent = level.checked_sub(1).map(|above| deep[above]);
                rows.push((*id, parent, format!("deep-{level}")));
            }
            for (id, parent, slug) in rows {
                let insert = Query::insert()
                    .into_table(Alias::new("kernel_tenants"))
                    .columns(
                        [
                            "id",
                            "slug",
                            "name",
                            "status",
                            "parent_id",
                            "placement_id",
                            "created_at",
                            "updated_at",
                        ]
                        .map(Alias::new),
                    )
                    .values_panic([
                        id.into(),
                        slug.clone().into(),
                        slug.into(),
                        "active".into(),
                        parent.into(),
                        MAIN_PLACEMENT.as_uuid().into(),
                        Timestamp::now().into(),
                        Timestamp::now().into(),
                    ])
                    .to_owned();
                write.execute_raw(backend.build(&insert)).await.unwrap();
            }
            migrator.up(&database).await.unwrap();
            let select = Query::select()
                .columns(["id", "path"].map(Alias::new))
                .from(Alias::new("kernel_tenants"))
                .to_owned();
            let found: std::collections::HashMap<Uuid, String> = write
                .query_all_raw(backend.build(&select))
                .await
                .unwrap()
                .iter()
                .map(|row| (row.try_get("", "id").unwrap(), row.try_get("", "path").unwrap()))
                .collect();
            let hex = |id: Uuid| id.simple().to_string();
            assert_eq!(found[&top], hex(top));
            assert_eq!(found[&mid], hex(top) + &hex(mid));
            assert_eq!(found[&low], hex(top) + &hex(mid) + &hex(low));
            assert_eq!(found[&orphan], hex(orphan), "cha không có: như khách không cha");
            assert_eq!(found[&loop_a], hex(loop_b) + &hex(loop_a), "vòng: dừng trước khi lặp");
            assert_eq!(found[&loop_b], hex(loop_a) + &hex(loop_b));
            assert_eq!(found[&DEFAULT_TENANT.as_uuid()], hex(DEFAULT_TENANT.as_uuid()));
            let deep_path = |ids: &[Uuid]| ids.iter().map(|id| hex(*id)).collect::<String>();
            assert_eq!(found[&deep[31]], deep_path(&deep[..32]), "tầng 32: đủ chuỗi");
            assert_eq!(found[&deep[32]], hex(deep[32]), "tầng 33: gốc của khúc mới");
            assert_eq!(found[&deep[33]], deep_path(&deep[32..]));
        })
        .await
        .unwrap();
    }
    // m0006 lùi rồi tiến lại được trên cả hai database; dòng ghi trước khi nâng cấp thành `direct`, không lần cấp,
    // không phiên xem.
    #[tokio::test]
    async fn nang_cap_nhat_ky_request_ghi_duong_vao() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrator = Migrator::new(vec![ModuleMigrations::new(
                "kernel",
                crate::ops::builtin::migrations(),
            )])
            .unwrap();
            migrator.up(&database).await.unwrap();
            let steps = crate::ops::builtin::migrations()
                .iter()
                .rev()
                .position(|migration| migration.name() == "m0006_request_log_access")
                .unwrap()
                + 1;
            migrator.down(&database, "kernel", u32::try_from(steps).unwrap()).await.unwrap();
            let write = database.write();
            let backend = write.get_database_backend();
            let id = Uuid::now_v7();
            let insert = Query::insert()
                .into_table(Alias::new("kernel_request_log"))
                .columns(
                    [
                        "id",
                        "tenant_id",
                        "at",
                        "expires_at",
                        "actor_kind",
                        "method",
                        "path",
                        "status",
                        "duration_ms",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    id.into(),
                    DEFAULT_TENANT.as_uuid().into(),
                    Timestamp::now().into(),
                    Timestamp::now().into(),
                    "user".into(),
                    "GET".into(),
                    "/api/v1/me".into(),
                    200.into(),
                    1i64.into(),
                ])
                .to_owned();
            write.execute_raw(backend.build(&insert)).await.unwrap();
            migrator.up(&database).await.unwrap();
            let select = Query::select()
                .columns(["access", "access_id", "view_session_id"].map(Alias::new))
                .from(Alias::new("kernel_request_log"))
                .to_owned();
            let rows = write.query_all_raw(backend.build(&select)).await.unwrap();
            assert_eq!(rows.len(), 1);
            let access: String = rows[0].try_get("", "access").unwrap();
            let access_id: Option<Uuid> = rows[0].try_get("", "access_id").unwrap();
            let session: Option<Uuid> = rows[0].try_get("", "view_session_id").unwrap();
            assert_eq!((access.as_str(), access_id, session), ("direct", None, None));
        })
        .await
        .unwrap();
    }
}

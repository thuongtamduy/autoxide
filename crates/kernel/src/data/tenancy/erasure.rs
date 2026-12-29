//! Permanently erasing a tenant: when a subscription's data retention period ends, or
//! when platform staff decide. Cannot be undone.
//!
//! - Only a tenant that is **suspended** (`suspended`) can be erased: the earlier suspension makes every
//!   server stop serving the tenant (tenant cache TTL) and is the moment for a final data export. A tenant merged
//!   into another (`merged`, its leftovers and keys) and a tenant never provisioned (`provisioning`, e.g. a sandbox
//!   whose copy failed) can be erased as they are: neither serves requests. A never-provisioned tenant is first set
//!   aside as `abandoned` (never reopened nor provisioned again; an erasure that stops midway leaves it so). A platform
//!   tenant is never erased, nor a tenant with an unfinished move or split / merge (`tenant_erase_moving`).
//! - The copies of the tenant's data at other placements (a move with `keep_source`, an aborted move) are deleted
//!   first: every placement a move of the tenant used. One that cannot be reached stops the erasure before
//!   anything is deleted (`tenant_erase_copy_unreachable`).
//! - Deletes every row with `tenant_id = X` in every tenant-level table in the tenant's database (the outbox
//!   and the job queue included: nothing keeps running for the tenant), EXCEPT the tables a module declares to
//!   retain on tenant erasure (`Manifest::retained_tables`; accounting documents must be kept at least 10 years,
//!   Accounting Law 88/2015 Article 41; system logs at least 12 months, Decree 333/2026/ND-CP Article 16(6)(c)). The
//!   module that declares them removes the kept rows itself once their retention period ends (e.g. the `audit`
//!   purge job), and listens to `kernel.tenant_deleted` to drop what it need not keep. The tenant key is destroyed
//!   anyway: data keys of the purposes a module declares for its retained tables (`Manifest::retained_keys`) are
//!   wrapped again with the installation key first and kept, every other data key of the tenant is deleted.
//! - Deletes every file under `tenants/<id>/` in the shared storage and the placement's own storage (data
//!   exports included), and the tenant's domains and exports on the control plane.
//! - Keeps the `kernel_tenants` row with status `deleted` (a tombstone): control-plane tables of other modules
//!   (e.g. the billing periods of `plans`, the operator's books) can still point to the tenant; the slug cannot
//!   be reused. Requests to an erased tenant receive `tenant_not_found`.
//! - The event `kernel.tenant_deleted` is recorded at the platform tenant (the erased tenant's outbox is gone).
//!
//! Holds the tenant's lease until it is over: nothing provisions, moves or erases the tenant meanwhile, and a split takes
//! over the id of a never-provisioned one only once nobody holds it. An erasure that lost the lease deletes nothing more.
//!
//! Re-runnable: if it fails midway (files, network), the tenant stays `suspended` and calling erase again
//! continues.

mod copies;
mod held;
pub(crate) use copies::{UnfinishedRun, Waiting, lock_placement_of, status_of, unfinished_run};
use held::Erasing;

use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

use super::admin::{TenantAdmin, TenantRow, plane, require_platform};
use super::moves::{Holder, Paced, TenantTableRows, renewing};
use super::{DEFAULT_TENANT, PlacementId, TenantId, TenantStatus, errors};
use crate::access::{Permission, Principal, Risk};
use crate::db::Queries as _;
use crate::error::{Error, ErrorKind, FieldError};
use crate::event::{Actor, Event, EventInfo};
use crate::response::{Data, Problem};
use crate::storage::Storage;

pub use copies::TenantErasedCopy;

/// What the control database keeps of a tenant beside its row: gone with the tenant.
pub(super) const CONTROL_TABLES: [&str; 6] = [
    "kernel_tenant_domains",
    "kernel_tenant_exports",
    "kernel_tenant_plans",
    "kernel_usage",
    "kernel_usage_holds",
    "kernel_usage_records",
];

/// Permanently erases a tenant: separate from `kernel.tenants.manage` because it cannot be undone.
pub const TENANTS_DELETE: Permission = Permission::new(
    "kernel.tenants.delete",
    "Delete a suspended tenant and its data for good (platform staff only). Cannot be undone.",
)
.with_risk(Risk::Destructive);

pub(crate) const TENANT_DELETED: EventInfo = EventInfo::of::<TenantDeleted<'static>>(
    "A tenant and its data were deleted for good (`tenant_id`, `slug`, `reason`, `rows`, `files`, \
     `retained_tables`).",
);

/// What deleting a tenant removed.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TenantErasure {
    pub tenant_id: Uuid,
    pub slug: String,
    /// Rows deleted, per table, as the deletion counted them (tables with none are left out; retained tables and
    /// the data keys kept for them are not counted).
    pub tables: Vec<TenantTableRows>,
    /// Total rows deleted.
    pub rows: u64,
    /// Files deleted.
    pub files: u64,
    /// Tables kept, as modules require (accounting records must be kept for years).
    pub retained_tables: Vec<String>,
    /// Copies of the tenant's data deleted at other placements (left by earlier moves); not counted in
    /// `rows` and `files`.
    pub copies: Vec<TenantErasedCopy>,
}

/// Payload of `kernel.tenant_deleted`.
#[derive(Debug, Serialize, ToSchema)]
struct TenantDeleted<'a> {
    tenant_id: Uuid,
    slug: &'a str,
    reason: &'a str,
    rows: u64,
    files: u64,
    retained_tables: &'a [String],
}

impl Event for TenantDeleted<'_> {
    const NAME: &'static str = "kernel.tenant_deleted";
}

/// Work a module must do BEFORE a tenant is erased for good, while the tenant's rows still exist: deleting what
/// the module keeps OUTSIDE the tenant's database and file storage, which the kernel cannot reach (e.g. call
/// recordings still held by a voice provider). Contributed in `start` with
/// `context.contribute::<dyn BeforeTenantErased>(…)`; a turned-off module registers it in `Module::dormant`
/// (`DormantContext::before_tenant_erased`), called only when the tenant's database has the module's tables.
///
/// On error the erasure stops before deleting anything: the tenant stays `suspended` and erasing it again calls
/// every hook again, so a hook must be re-runnable (already-deleted outside data counts as done).
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait BeforeTenantErased: Send + Sync {
    async fn before_erase(&self, tenant: &crate::tenancy::TenantContext) -> Result<(), Error>;
}

/// One module's hook, with the module name (so an error says which module failed).
pub(crate) type NamedEraseHook = (&'static str, Arc<dyn BeforeTenantErased>);

pub(crate) fn tenant_not_suspended() -> Error {
    Error::new(
        ErrorKind::Conflict,
        "tenant_not_suspended",
        "Only a suspended tenant (or one merged into another, or one never provisioned) can be \
         deleted: suspend it first (`PATCH` the tenant with `status: suspended`), export its data if \
         needed, then delete it.",
    )
}

/// How long one deletion outside the databases (a file, a key) may take: well under the lease of the tenant, so that it
/// does not reach a later tenant with the same id.
const ONE_DELETION: std::time::Duration = std::time::Duration::from_secs(30);

/// `deletion`, given up after [`ONE_DELETION`].
async fn within(deletion: impl Future<Output = Result<(), Error>>) -> Result<(), Error> {
    tokio::time::timeout(ONE_DELETION, deletion).await.unwrap_or_else(|_| {
        Err(Error::internal("the file storage or key store did not answer a deletion in time"))
    })
}

/// Deletes every file under `prefix` in `store` except the keys in `keep`; returns the file count. `held`: whom the
/// deletion is for when another party may take that over, asked again along the way.
pub(super) async fn delete_files(
    store: &dyn Storage,
    prefix: &str,
    keep: &std::collections::HashSet<String>,
    held: Option<&dyn Holder>,
) -> Result<u64, Error> {
    let mut deleted = 0;
    let mut check = Paced::default();
    for key in store.keys_with_prefix(prefix).await? {
        if !keep.contains(&key) {
            if let Some(held) = held {
                check.ask(held).await?;
            }
            within(store.delete(&key)).await?;
            deleted += 1;
        }
    }
    Ok(deleted)
}

/// Deletes every file of tenant `tenant` (under `tenants/<id>/`) in the shared storage and the own storage of
/// placement `placement`, except the keys in `keep`; returns the file count. Used when a tenant is erased (nothing
/// kept), when it was merged into another (files whose copy the receiving tenant lacks are kept) and when a split is
/// undone. `held`: as for [`delete_files`].
pub(super) async fn delete_tenant_files(
    registry: &super::DatabaseRegistry,
    tenant: Uuid,
    placement: Uuid,
    keep: &std::collections::HashSet<String>,
    held: Option<&dyn Holder>,
) -> Result<u64, Error> {
    let prefix = format!("tenants/{tenant}/");
    let mut stores: Vec<Arc<dyn Storage>> = Vec::new();
    if let Some(shared) = registry.shared_storage() {
        stores.push(shared);
    }
    if let Some(own) = registry.placement_storage(PlacementId::from_uuid(placement)).await? {
        stores.push(own);
    }
    let mut files = 0;
    for store in &stores {
        files += delete_files(&**store, &prefix, keep, held).await?;
    }
    Ok(files)
}

impl TenantAdmin {
    /// Permanently erases the tenant `id_or_slug` (currently `suspended`) and its data. `reason`: 1-500
    /// characters, goes into the event `kernel.tenant_deleted`. Cannot be undone.
    pub async fn erase(
        &self,
        actor: Actor,
        id_or_slug: &str,
        reason: &str,
    ) -> Result<TenantErasure, Error> {
        let reason = reason.trim();
        if let Some(problem) = reason_problem(reason) {
            return Err(Error::validation(vec![problem]));
        }
        let row = self.row(id_or_slug).await?;
        let tenant_id = TenantId::from_uuid(row.id);
        if tenant_id == DEFAULT_TENANT {
            return Err(Error::validation(vec![platform_problem()]));
        }
        if row.status == TenantStatus::Deleted.as_str() {
            return Err(errors::tenant_not_found(id_or_slug));
        }
        // Khách không phục vụ request: tạm khoá, đã gộp (phần còn lại và khoá của nó), chưa dựng xong (sandbox sao hỏng).
        // Trạng thái đọc lúc đầu phải còn nguyên tới lúc ghi bia mộ.
        let erasable = [
            TenantStatus::Suspended,
            TenantStatus::Merged,
            TenantStatus::Provisioning,
            TenantStatus::Abandoned,
        ];
        if !erasable.iter().any(|status| row.status == status.as_str()) {
            return Err(tenant_not_suspended());
        }
        // Lượt dời / tách / gộp còn dở: dữ liệu có thể nằm ở hai placement và lượt đó còn ghi tiếp — xoá lúc này để
        // sót dữ liệu (hay lượt đó chép lại sau khi xoá). Khách `suspended` không bắt đầu lượt mới được, và lượt mới lập, chưa đóng băng khách nào,
        // cũng không đi tiếp được: nó tự dừng khi thấy khách đã xoá.
        let control = self.registry().control().write();
        if let Some(run) = unfinished_run(control, row.id, Waiting::Ignored).await? {
            return Err(copies::tenant_erase_moving(run.id()));
        }
        // Lượt dựng / gieo lại giữ lease của khách (`tenancy::lease`, hạn tính bằng đồng hồ database điều khiển): xoá
        // hẳn chờ tới khi không ai giữ — kể cả khách `suspended` (bị tạm khoá giữa lúc gieo lại: lượt đó dừng ở lần làm
        // mới kế tiếp rồi trả lease). Khách chưa dựng xong thì trước hết đổi sang `abandoned`: khách thường chỉ khi
        // không ai giữ lease, trong cùng câu lệnh; sandbox thì ngay (job sao của nó thấy và dừng), rồi chờ job.
        // `abandoned` (khác `suspended`) không mở lại bằng `PATCH` được: lần xoá dừng giữa chừng thì khách chỉ còn đường
        // xoá tiếp. Chỉ khách `provisioning` / `active` nhận được lease: từ đây không lượt dựng nào nhận được nữa, trừ
        // khi khách bị mở lại giữa lúc xoá — lần ghi bia mộ kiểm lại.
        let sandbox = self.sandbox_source(row.id).await?;
        let row = if row.status == TenantStatus::Provisioning.as_str() {
            self.set_aside(&row, sandbox.is_none()).await?
        } else {
            row
        };
        if let Some(source) = sandbox
            && let Some(job) = self.sandbox_copy_unfinished(row.id, source).await?
        {
            return Err(copies::tenant_erase_provisioning(&format!("job {job}")));
        }
        // Từ đây chính lần xoá giữ lease: không lượt dựng, dời, `purge-copy` hay lần xoá khác nào chạy cùng, và lượt tách sau
        // chưa lấy lại được ID của khách dở dang này (`relocate::never_opened`).
        let holder = Uuid::now_v7();
        let control = self.registry().control().write();
        if !super::lease::take(control, row.id, holder, &[&row.status]).await? {
            return Err(copies::tenant_erase_provisioning("provisioning"));
        }
        let held = Erasing { admin: self, tenant: &row, holder };
        let renew = || held.keep();
        let work = Box::pin(self.erase_held(actor, &row, reason, &held));
        let erased = renewing(super::lease::LEASE / 3, renew, work).await;
        if let Err(error) = super::lease::release(control, row.id, holder).await {
            tracing::warn!(tenant_id = %tenant_id, error = %error, "tenant lease not released; it lapses by itself");
        }
        erased
    }

    /// The rest of [`erase`](Self::erase), under the lease `held`. Every deletion asks `held` first, those of rows in the
    /// transaction that deletes them: a party that stalled past its hold deletes nothing of a tenant that has the same id
    /// or serves again by then.
    async fn erase_held(
        &self,
        actor: Actor,
        row: &TenantRow,
        reason: &str,
        held: &Erasing<'_>,
    ) -> Result<TenantErasure, Error> {
        let tenant_id = TenantId::from_uuid(row.id);
        // Điều đã xem trước khi giữ lease có thể vừa đổi.
        held.still_held().await?;
        let setup = self.setup()?;
        let (modules, control_plane) = setup.tenant_tables()?;
        let retained = setup.retained()?;
        let retained_keys = setup.retained_keys()?;
        // Database của khách: mở theo placement VỪA ĐỌC ở sổ khách, không theo bản trong cache (máy chủ này có thể còn
        // giữ placement cũ của khách vừa dời — xoá ở đó thì sót toàn bộ dữ liệu ở placement mới).
        self.registry().invalidate(tenant_id);
        let context = self.registry().tenant(tenant_id).await?;
        // Hook nhận context theo placement đang dùng: bản đọc của sổ khách còn trễ (placement vừa đổi) thì thử lại sau.
        if context.placement().as_uuid() != row.placement_id {
            return Err(errors::tenant_moving());
        }
        let database =
            self.registry().placement_database(PlacementId::from_uuid(row.placement_id)).await?;
        // Bản sao ở placement khác (lượt dời `keep_source`, lượt dời huỷ chưa dọn được đích): mở hết TRƯỚC khi xoá gì,
        // placement nào không với tới thì dừng, khách vẫn `suspended`.
        let copies = self.copies(row.id, row.placement_id, &database).await?;
        // Hook của module: xoá thứ module giữ NGOÀI database và nơi lưu của khách (bản ghi âm ở nhà
        // cung cấp thoại) khi dòng của khách còn nguyên. Lỗi thì dừng trước khi xoá gì: khách vẫn `suspended`, gọi
        // xoá lần nữa chạy lại mọi hook.
        for (module, hook) in setup.erase_hooks()? {
            hook.before_erase(&context).await.inspect_err(|error| {
                tracing::warn!(
                    tenant_id = %row.id,
                    module = %module,
                    code = error.code(),
                    error = %error,
                    "a module failed to clean up before a tenant erasure"
                );
            })?;
        }
        // Hook có thể gọi mạng lâu: khách bị mở lại trong lúc đó thì không xoá.
        if !setup.erase_hooks()?.is_empty() {
            held.still_held().await?;
        }
        let mut erased_copies = Vec::with_capacity(copies.len());
        for copy in &copies {
            erased_copies.push(self.erase_copy(copy, tenant_id, held).await?);
        }
        // Khoá dữ liệu của bảng giữ lại: bọc lại bằng khoá bản cài ngay trước khi xoá dòng (cần khoá của khách, mà dòng
        // của nó sắp bị xoá rồi khoá bị huỷ; sau bước bản sao: lượt dừng ở đó rồi khách được mở lại thì khoá vẫn do khoá
        // của khách bọc). Lỗi thì dừng, khách vẫn `suspended`; chạy lại bỏ qua khoá đã bọc lại.
        if let Some(keys) = self.data_keys() {
            keys.retain(&database, tenant_id, &retained_keys).await?;
        }
        let tables =
            crate::transfer::TenantTables::read(&database, &database, &modules, &control_plane)
                .await
                .map_err(|error| Error::internal(error.to_string()))?;
        let keep = |table: &str| retained.contains(&table);
        let data_keys = crate::security::keys::schema::DATA_KEYS;
        let at_control = self.at_control(&database).await?;
        let transaction = database.begin_write().await?;
        // Câu ĐẦU của transaction: đánh dấu khoá của khách đã huỷ (giữ khoá dòng tới commit). Lần tạo khoá dữ liệu bọc
        // bằng khoá của khách cũng cập nhật dòng đó, trước mọi câu khác của nó (`DataKeys` tạo khoá; cùng thứ tự nên
        // không deadlock), và cần khoá chưa huỷ: hai bên nối đuôi nhau trên cả hai database. Lần tạo đến trước thì câu
        // đếm khoá dưới đây thấy khoá mới (Postgres READ COMMITTED: mỗi câu chụp lại sau khi chờ khoá dòng); đến sau thì
        // thấy khoá của khách đã huỷ (hay dòng đã xoá: bảng khoá khách bị xoá cùng các bảng khác ngay sau đây, dấu chỉ có
        // nghĩa trong transaction này, như khoá dòng) và bị từ chối — không còn khe giữa lúc đếm và lúc commit. Khoá
        // trong kho khoá bị huỷ sau commit (dưới đây); dừng giữa chừng thì xoá lại làm nốt.
        if tables.names().contains(&crate::security::keys::schema::TENANT_KEYS) {
            let marked = crate::security::keys::mark_tenant_key_destroyed(tenant_id);
            transaction.execute(&marked).await?;
        }
        // Báo cáo lấy từ số dòng mỗi câu xoá thật sự xoá (trong transaction này), không từ một lần đếm trước: đếm trước
        // tính cả khoá được giữ lại, và cả dòng thêm / bớt giữa lúc đếm và lúc xoá.
        let mut deleted = tables
            .delete(&transaction, tenant_id, |table| !keep(table) && table != data_keys)
            .await
            .map_err(|error| Error::internal(error.to_string()))?;
        // Khoá dữ liệu: xoá mọi khoá trừ khoá của bảng giữ lại (đã bọc bằng khoá bản cài ở trên).
        if tables.names().contains(&data_keys) {
            // Khoá của bảng giữ lại tạo hay đổi sau bước bọc lại (còn bọc bằng khoá của khách) sẽ mất khi huỷ khoá: dừng,
            // không xoá gì (transaction lùi), xoá lại thì bọc lại nốt.
            if !retained_keys.is_empty() {
                let count = crate::security::keys::unretained_count(tenant_id, &retained_keys);
                let left: i64 = match transaction.query_one(&count).await? {
                    Some(row) => row.try_get_by_index(0)?,
                    None => 0,
                };
                if left > 0 {
                    return Err(crate::security::keys::data_key_changed());
                }
            }
            let delete = crate::security::keys::delete_unretained(tenant_id, &retained_keys);
            let keys_deleted = transaction.execute(&delete).await?.rows_affected();
            deleted.push(crate::transfer::CopiedTable::new(data_keys, keys_deleted));
        }
        let rows: u64 = deleted.iter().map(|table| table.rows).sum();
        held.commit(transaction, at_control).await?;
        // File: nơi lưu chung (bản xuất, file của module) và nơi lưu riêng của placement nếu có.
        // Lượt xuất của khách: bỏ TRƯỚC khi xoá file. Job còn đang ghi thấy dòng đã mất thì xoá file của mình (kể cả ghi
        // xong sau bước xoá file); lượt đã `ready` trước bước này có file nằm dưới tiền tố, bị xoá ngay dưới đây.
        let exports = Query::delete()
            .from_table(Alias::new("kernel_tenant_exports"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(row.id))
            .to_owned();
        let tx = self.registry().control().begin_write().await?;
        held.check(&tx).await?;
        tx.execute(&exports).await?;
        tx.commit().await?;
        let files = delete_tenant_files(
            self.registry(),
            row.id,
            row.placement_id,
            &Default::default(),
            Some(held),
        )
        .await?;
        // Huỷ khoá của khách: dữ liệu mã hoá bằng nó trong mọi bản backup cũ không mở được nữa. Sau khi
        // xoá dòng: lỗi ở đây thì khách vẫn `suspended`, gọi xoá lần nữa làm tiếp.
        if let Some(keys) = self.data_keys() {
            // Trong transaction giữ dòng của khách: lượt tách sau lấy lại ID này phải chờ, nên khoá bị huỷ không bao giờ là
            // khoá của khách mới. Kho khoá có thể ở xa: có hạn, để không giữ dòng đó mãi.
            let tx = self.registry().control().begin_write().await?;
            held.check(&tx).await?;
            within(keys.destroy_tenant(tenant_id)).await?;
            tx.commit().await?;
        }
        // Mặt điều khiển: tên miền (trả cho người khác dùng), lượt xuất, gói và lượng dùng; khách thành bia mộ — một
        // transaction, kèm event ở khách nền tảng.
        let control = self.registry().control();
        let domains: Vec<String> = {
            let select = Query::select()
                .column(Alias::new("domain"))
                .from(Alias::new("kernel_tenant_domains"))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(row.id))
                .to_owned();
            control
                .write()
                .query_all(&select)
                .await?
                .iter()
                .filter_map(|found| found.try_get::<String>("", "domain").ok())
                .collect()
        };
        let retained_tables: Vec<String> =
            tables.names().into_iter().filter(|table| keep(table)).map(str::to_owned).collect();
        let slug = row.slug.clone();
        let platform = self.registry().default_tenant();
        // Handle control-plane bọc transaction này: bia mộ qua lớp `db`, phần còn lại dùng transaction bên trong.
        let tx = plane(control).begin_write().await?;
        let transaction = &tx.transaction;
        // Bia mộ TRƯỚC: khoá dòng khách trước mọi dòng khác, cùng thứ tự với lần gán gói (không deadlock trên Postgres);
        // lần gán gói đến sau chờ rồi thấy `deleted`, không để lại dòng gói. Bia mộ chỉ khi khách vẫn như lúc đầu: ai đó mở
        // lại khách trong lúc xoá file / huỷ khoá thì không ghi đè thành `deleted` (khách mở lại phải thấy rõ dữ liệu đã mất
        // qua lỗi này); khoá lại rồi gọi xoá lần nữa để làm nốt.
        held.check(transaction).await.inspect_err(|error| {
            tracing::warn!(
                tenant_id = %tenant_id,
                code = error.code(),
                "the tenant changed while it was being erased; its data is deleted: suspend it and erase it again to finish"
            );
        })?;
        tx.update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Deleted.as_str().to_owned())
            .set(TenantRow::READ_ONLY, true)
            .set(TenantRow::UPDATED_AT, Timestamp::now())
            .filter(TenantRow::ID.eq(row.id))
            .exec()
            .await?;
        // Cùng các dòng gói và sổ lượng dùng của khách (gói đã gán không còn bị coi là "còn khách dùng").
        for table in CONTROL_TABLES {
            let delete = Query::delete()
                .from_table(Alias::new(table))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(row.id))
                .to_owned();
            transaction.execute(&delete).await?;
        }
        let event = TenantDeleted {
            tenant_id: tenant_id.as_uuid(),
            slug: &slug,
            reason,
            rows,
            files,
            retained_tables: &retained_tables,
        };
        self.outbox()
            .record(
                &crate::db::Raw::of(transaction),
                &platform,
                actor,
                Some(format!("kernel.tenant:{}", tenant_id.as_uuid())),
                &event,
            )
            .await?;
        tx.commit().await?;
        self.registry().invalidate(tenant_id);
        for domain in &domains {
            self.registry().invalidate_domain(domain);
        }
        tracing::warn!(tenant_id = %tenant_id, slug = %slug, rows, files, "tenant deleted for good");
        Ok(TenantErasure {
            tenant_id: tenant_id.as_uuid(),
            slug,
            tables: deleted
                .into_iter()
                .filter(|table| table.rows > 0)
                .map(TenantTableRows::from)
                .collect(),
            rows,
            files,
            retained_tables,
            copies: erased_copies,
        })
    }

    /// `POST /tenants/{id}/erase`: [`erase`](Self::erase) by platform staff with `kernel.tenants.delete`, who typed
    /// the tenant's slug again (`confirm`). Every problem of `confirm`, `reason` and the tenant is reported at once.
    async fn erase_confirmed(
        &self,
        principal: &Principal,
        id_or_slug: &str,
        confirm: &str,
        reason: &str,
    ) -> Result<TenantErasure, Error> {
        principal.require(&TENANTS_DELETE)?;
        require_platform(principal)?;
        let row = self.row(id_or_slug).await?;
        let mut problems = Vec::new();
        if confirm.trim() != row.slug {
            problems.push(FieldError::new("confirm", "mismatch", "must be the slug of the tenant"));
        }
        problems.extend(reason_problem(reason.trim()));
        if TenantId::from_uuid(row.id) == DEFAULT_TENANT {
            problems.push(platform_problem());
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        self.erase(Actor::from(principal), &row.id.to_string(), reason).await
    }

    pub(super) async fn row(&self, id_or_slug: &str) -> Result<TenantRow, Error> {
        // Bản vừa commit (trước đây đọc trên kết nối ghi): trạng thái quyết định có được xoá không.
        let plane = plane(self.registry().control());
        let latest = plane.read_latest();
        let found = latest.find::<TenantRow>();
        let found = match id_or_slug.parse::<Uuid>() {
            Ok(id) => found.filter(TenantRow::ID.eq(id)),
            Err(_) => found.filter(TenantRow::SLUG.eq(id_or_slug.to_owned())),
        };
        found.one().await?.ok_or_else(|| errors::tenant_not_found(id_or_slug))
    }
}

/// The problem of an erasure `reason` (already trimmed), if any: 1 to 500 characters.
fn reason_problem(reason: &str) -> Option<FieldError> {
    (reason.is_empty() || reason.chars().count() > 500)
        .then(|| FieldError::new("reason", "length", "must be 1 to 500 characters long"))
}

fn platform_problem() -> FieldError {
    FieldError::new("id", "invalid", "the platform tenant cannot be deleted")
}

/// Delete a tenant for good.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseRequest {
    /// The tenant's slug again, to confirm.
    #[schema(example = "acme")]
    confirm: String,
    /// Why, 1 to 500 characters (kept in the audit log of the platform).
    reason: String,
}

pub(super) fn routes() -> utoipa_axum::router::OpenApiRouter<Arc<TenantAdmin>> {
    utoipa_axum::router::OpenApiRouter::new().routes(utoipa_axum::routes!(erase_tenant))
}

/// Which tenant to delete for good (MCP), with the same confirmation REST asks for.
#[derive(Debug, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseInput {
    /// Id or slug of the tenant.
    tenant: String,
    /// The tenant's slug again, to confirm.
    #[schema(example = "acme")]
    confirm: String,
    /// Why, 1 to 500 characters (kept in the audit log of the platform).
    reason: String,
}

/// MCP tool of the erasure: the same checks and function as `POST /tenants/{id}/erase`; an agent's call waits for a
/// person's approval, as over REST.
pub(super) fn tools(admin: Arc<TenantAdmin>) -> Vec<crate::mcp::Tool> {
    vec![
        crate::mcp::Tool::new(
            "erase_tenant",
            "Delete a suspended tenant of the platform and its data for good (platform staff only); this cannot be \
             undone. `confirm` must repeat its slug. Export its data first if it is wanted \
             (`kernel.export_tenant`).",
            move |_tenant: crate::tenancy::TenantContext, principal: Principal, input: EraseInput| {
                let admin = admin.clone();
                async move {
                    admin.erase_confirmed(&principal, &input.tenant, &input.confirm, &input.reason).await
                }
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(TENANTS_DELETE),
    ]
}

/// Delete a tenant and its data for good.
///
/// Requires `kernel.tenants.delete` and an account of the platform tenant. Cannot be undone. The
/// tenant must be suspended first (`PATCH /tenants/{id}` with `status: suspended`; a tenant merged
/// into another or never provisioned can be deleted as it is); export its data
/// before if it is wanted (`POST /tenants/{id}/exports`). Every row of the tenant in its database
/// and every file of it is deleted, except the tables modules must keep (accounting records); the
/// copies earlier moves left at other placements are deleted too; its domains are released. The tenant stays listed with status `deleted`, and every request to it
/// answers `404 tenant_not_found`.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    post,
    path = "/tenants/{id}/erase",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.tenants.delete"]))),
    operation_id = "erase_tenant",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant.")),
    request_body = EraseRequest,
    responses(
        (status = 200, description = "Deleted; what was removed.", body = Data<TenantErasure>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tenants.delete` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant, or already deleted; code `tenant_not_found`.", body = Problem),
        (status = 409, description = "The tenant is not suspended (`tenant_not_suspended`), a move or split / merge of it is unfinished (`tenant_erase_moving`: finish or abort it first), or the tenant is still being set up (`tenant_erase_provisioning`: a sandbox's setup job is running, or a provisioning, a reseeding or another deletion still holds the tenant — one that stopped gives it up 10 minutes after it last made progress; delete again later), or it was just moved (`tenant_moving`), or a module refused because what it must keep does not verify (e.g. `audit.chain_broken`: the tenant's audit log does not match its signed head or outside checkpoint; nothing was deleted, see the error's message).", body = Problem),
        (status = 422, description = "`confirm` is not the tenant's slug, `reason` is missing or too long, or the tenant is the platform; every problem in `errors`.", body = Problem),
        (status = 503, description = "A placement that keeps a copy of the tenant's data (left by a move) cannot be reached (`tenant_erase_copy_unreachable`), or a module could not delete what it keeps outside the tenant's database first (e.g. `audit.anchor_unavailable`: the audit checkpoint store cannot be written to seal the log); nothing was deleted, the tenant stays suspended: fix the cause and call again.", body = Problem),
    )
)]
async fn erase_tenant(
    axum::extract::State(admin): axum::extract::State<Arc<TenantAdmin>>,
    principal: Principal,
    axum::extract::Path(id): axum::extract::Path<String>,
    crate::http::ValidJson(input): crate::http::ValidJson<EraseRequest>,
) -> Result<Data<TenantErasure>, Error> {
    let erased = admin.erase_confirmed(&principal, &id, &input.confirm, &input.reason).await?;
    Ok(Data { data: erased })
}

//! Thư mục lồng nhau của thư viện media.
//!
//! Đúng trên cả hai database, kể cả khi nhiều request chạy cùng lúc:
//!
//! - tên không trùng trong cùng thư mục cha: unique index `(parent_id, name_key)`; thư mục
//!   gốc là UUID toàn số 0 nên luật này áp cả ở gốc;
//! - chỉ xoá thư mục trống: xoá dòng trước rồi đếm con trong cùng transaction; ai thêm
//!   item / thư mục con vào thì "chạm" thư mục đó trước (`touch_folder`), nên hai bên chờ
//!   nhau và bên sau thấy kết quả của bên trước;
//! - không chuyển thư mục vào chính nó hay thư mục con của nó: mọi lệnh chuyển cập nhật
//!   dòng `media_lock.folder_tree` của khách trước, nên chạy lần lượt và thấy cây đã đổi của
//!   nhau. Mỗi khách một cây, một dòng khoá (gieo khi tạo khách, [`seed_lock`]).
//!
//! Theo khách (bước 33): mọi truy vấn lọc theo khách; tên thư mục chỉ không trùng trong cùng khách
//! (unique `(tenant_id, parent_id, name_key)`, thư mục gốc vẫn là UUID toàn số 0).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Expr, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::folder::{self, Model as FolderRow};
use crate::entity::{ROOT, api_folder, item, lock, stored_folder};
use crate::events::{self, FolderSnapshot};
use crate::permissions::{MEDIA_READ, MEDIA_WRITE};
use crate::service::{FolderFilter, MediaService, check_name, folder_gone, now, touch_folder};

/// Một thư mục.
pub(crate) type Folder = folder::Model;

/// Tên dòng khoá cây thư mục trong `media_lock`.
const FOLDER_TREE: &str = "folder_tree";

/// Độ sâu tối đa của cây thư mục; sâu hơn coi như dữ liệu hỏng (vòng lặp).
const MAX_DEPTH: usize = 1000;

// Sắp danh sách thư mục theo gì.
/// Field to sort the folder list by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FolderSort {
    /// Creation time (the default).
    #[default]
    CreatedAt,
    /// Name, ignoring case.
    Name,
}

impl FolderSort {
    // Thứ tự khi client không gửi `order`: thời gian mới nhất trước, tên A→Z.
    pub(crate) fn default_order(self) -> autoxide_kernel::pagination::Order {
        use autoxide_kernel::pagination::Order;
        match self {
            FolderSort::CreatedAt => Order::Desc,
            FolderSort::Name => Order::Asc,
        }
    }
}

/// Thay đổi một thư mục; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct FolderChanges {
    pub name: Option<String>,
    /// `Some(None)`: chuyển về gốc.
    pub parent_id: Option<Option<Uuid>>,
}

impl MediaService {
    /// Tạo thư mục `name` trong `parent` (`None`: gốc). Cần `media.write`.
    pub(crate) async fn create_folder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        parent: Option<Uuid>,
    ) -> Result<Folder, Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let mut problems = Vec::new();
        let name = check_name(name, &mut problems);
        if let Some(parent) = parent {
            self.check_folder_exists(tenant, parent, "parent_id", &mut problems).await?;
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let parent = stored_folder(parent);
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        if !touch_folder(&transaction, parent).await? {
            return Err(folder_gone("parent_id"));
        }
        let folder = FolderRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            parent_id: parent,
            name_key: autoxide_kernel::unstable::search::normalize(&name),
            name: name.clone(),
            created_at: now,
            updated_at: now,
        };
        transaction
            .insert(folder.clone())
            .exec()
            .await
            .map_err(|error| name_conflict(error, &name))?;
        let event = events::FolderCreated(Change::created(snapshot(&folder)));
        let actor = Actor::from(principal);
        self.outbox
            .record(&transaction, tenant, actor, events::folder_subject(folder.id), &event)
            .await?;
        transaction.commit().await?;
        Ok(folder)
    }

    /// Một trang thư mục. Cần `media.read`.
    pub(crate) async fn list_folders(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        parent: FolderFilter,
        sort: FolderSort,
        page: &PageRequest,
    ) -> Result<Page<Folder>, Error> {
        principal.may_attempt(&MEDIA_READ)?;
        let read = tenant.db().read();
        let select = read.find::<FolderRow>();
        let select = match parent {
            FolderFilter::Any => select,
            FolderFilter::Root => select.filter(FolderRow::PARENT_ID.eq(ROOT)),
            FolderFilter::Id(id) => select.filter(FolderRow::PARENT_ID.eq(id)),
        };
        match sort {
            FolderSort::CreatedAt => select.page(FolderRow::ID, page).await,
            FolderSort::Name => {
                select
                    .page_by(
                        FolderRow::NAME_KEY,
                        |row: &Folder| row.name_key.clone(),
                        FolderRow::ID,
                        page,
                    )
                    .await
            }
        }
    }

    /// Thư mục `id`. Cần `media.read`.
    pub(crate) async fn get_folder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Folder, Error> {
        principal.may_attempt(&MEDIA_READ)?;
        tenant
            .db()
            .read()
            .find::<FolderRow>()
            .filter(FolderRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| folder_not_found(id))
    }

    /// Đổi tên hay chuyển thư mục `id`. Cần `media.write`.
    pub(crate) async fn update_folder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: FolderChanges,
        expected: Option<Timestamp>,
    ) -> Result<Folder, Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let mut problems = Vec::new();
        let name = changes.name.as_deref().map(|name| check_name(name, &mut problems));
        if let Some(Some(parent)) = changes.parent_id {
            self.check_folder_exists(tenant, parent, "parent_id", &mut problems).await?;
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }

        let transaction = tenant.db().begin_write().await?;
        if changes.parent_id.is_some() {
            // Lệnh chuyển (của cùng khách) chạy lần lượt (xem đầu file).
            lock_tree(&transaction, tenant).await?;
        }
        let before = transaction
            .find::<FolderRow>()
            .filter(FolderRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| folder_not_found(id))?;
        let mut row = before.clone();
        if let Some(name) = &name {
            row.name = name.clone();
            row.name_key = autoxide_kernel::unstable::search::normalize(name);
        }
        if let Some(parent) = changes.parent_id {
            let parent = stored_folder(parent);
            if parent != before.parent_id {
                if contains(&transaction, id, parent).await? {
                    return Err(Error::conflict(
                        "media.folder_cycle",
                        "A folder cannot be moved into itself or into one of its subfolders.",
                    ));
                }
                if !touch_folder(&transaction, parent).await? {
                    return Err(folder_gone("parent_id"));
                }
            }
            row.parent_id = parent;
        }
        row.updated_at = now();
        // Chỉ ghi cột lệnh này đổi (như `ActiveModel` cũ): lệnh chỉ đổi tên không giữ `lock_tree`,
        // ghi lại `parent_id` đã đọc sẽ đè một lệnh chuyển vừa commit và có thể tạo vòng.
        let mut update = transaction
            .update::<FolderRow>()
            .set(FolderRow::UPDATED_AT, row.updated_at)
            .filter(FolderRow::ID.eq(id));
        if name.is_some() {
            update = update
                .set(FolderRow::NAME, row.name.clone())
                .set(FolderRow::NAME_KEY, row.name_key.clone());
        }
        if changes.parent_id.is_some() {
            update = update.set(FolderRow::PARENT_ID, row.parent_id);
        }
        if let Some(expected) = expected {
            update = update.filter(FolderRow::UPDATED_AT.eq(expected));
        }
        // Không dòng nào đổi: `updated_at` khác bản người gọi đã đọc (như `RecordNotUpdated` cũ).
        let after = match update.returning().await {
            Ok(rows) => rows.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?,
            Err(error) => {
                return Err(name_conflict(error, name.as_deref().unwrap_or(&before.name)));
            }
        };
        let change = Change::updated(snapshot(&before), snapshot(&after));
        let actor = Actor::from(principal);
        let event = events::FolderUpdated(change);
        self.outbox.record(&transaction, tenant, actor, events::folder_subject(id), &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá thư mục `id` nếu trống (không thư mục con, không item — kể cả item trong thùng
    /// rác). Cần `media.write`.
    pub(crate) async fn delete_folder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let transaction = tenant.db().begin_write().await?;
        let folder = transaction
            .find::<FolderRow>()
            .filter(FolderRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| folder_not_found(id))?;
        // Xoá dòng TRƯỚC khi đếm: dòng bị khoá tới hết transaction, ai đang thêm vào thư
        // mục này phải chờ (xem đầu file).
        let deleted = transaction.delete::<FolderRow>().filter(FolderRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(folder_not_found(id));
        }
        let folders =
            transaction.find::<FolderRow>().filter(FolderRow::PARENT_ID.eq(id)).count().await?;
        let in_folder = || transaction.find::<item::Model>().filter(item::Model::FOLDER_ID.eq(id));
        let items = in_folder().count().await?;
        if folders + items > 0 {
            // Số item chỉ đếm item người gọi được thấy: không lộ thư viện của đơn vị khác.
            let visible = match principal.scope(
                &MEDIA_READ,
                item::Model::ORG_ID,
                Some(item::Model::UPLOADED_BY),
            ) {
                Ok(scope) => in_folder().filter(scope).count().await?,
                Err(_) => 0,
            };
            transaction.rollback().await?;
            return Err(Error::conflict(
                "media.folder_not_empty",
                "The folder still holds {folders} folders and {items} items you can see (items in \
                 the trash, and items of other units, count too). Move or delete them first.",
            )
            .with_param("folders", folders)
            .with_param("items", visible));
        }
        let event = events::FolderDeleted(Change::deleted(snapshot(&folder)));
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, events::folder_subject(id), &event).await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Thư mục `ancestor` có phải `folder` hay một thư mục cha (ông…) của nó không.
async fn contains(transaction: &TenantTx, ancestor: Uuid, folder: Uuid) -> Result<bool, Error> {
    let mut current = folder;
    for _ in 0..MAX_DEPTH {
        if current == ancestor {
            return Ok(true);
        }
        if current == ROOT {
            return Ok(false);
        }
        match transaction.find::<FolderRow>().filter(FolderRow::ID.eq(current)).one().await? {
            Some(row) => current = row.parent_id,
            None => return Ok(false),
        }
    }
    Err(Error::internal("the media folder tree is deeper than expected; it may contain a cycle"))
}

/// Gieo dòng khoá cây thư mục của khách `tenant` (khi tạo khách). Chạy lại vô hại.
pub(crate) async fn seed_lock(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    let row = lock::Model {
        tenant_id: TenantKey::new(tenant.id()),
        name: FOLDER_TREE.to_owned(),
        counter: 0,
    };
    transaction
        .insert(row)
        .on_conflict_do_nothing([lock::Model::TENANT_ID.key(), lock::Model::NAME.key()])
        .exec()
        .await?;
    Ok(())
}

/// Cập nhật dòng khoá cây thư mục của khách (khoá tới hết `transaction`). Khách chưa có dòng (tạo
/// trước khi module có bộ gieo) thì gieo ngay rồi khoá.
async fn lock_tree(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    for _ in 0..2 {
        let locked = transaction
            .update::<lock::Model>()
            .set_expr(lock::Model::COUNTER, lock::Model::COUNTER.expr() + Expr::value(1))
            .filter(lock::Model::NAME.eq(FOLDER_TREE.to_owned()))
            .exec()
            .await?;
        if locked > 0 {
            return Ok(());
        }
        seed_lock(transaction, tenant).await?;
    }
    Err(Error::internal("the media folder lock row cannot be created"))
}

/// Vi phạm index unique (thư mục cha, tên) thành lỗi 409 dễ hiểu.
fn name_conflict(error: Error, name: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "media.folder_name_taken",
            "This folder already holds a folder named `{name}` (names ignore case). Choose \
             another name.",
        )
        .with_param("name", name)
    } else {
        error
    }
}

pub(crate) fn folder_not_found(id: Uuid) -> Error {
    Error::not_found("media.folder_not_found", "Media folder `{id}` does not exist.")
        .with_param("id", id)
}

fn snapshot(folder: &Folder) -> FolderSnapshot {
    FolderSnapshot { name: folder.name.clone(), parent_id: api_folder(folder.parent_id) }
}

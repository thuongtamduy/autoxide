//! Dữ liệu cá nhân của `files`: xuất file của một người, xoá file của tài khoản đã xoá — khi module bật (service)
//! và khi module tắt (`DormantPrivacy`).

use autoxide_kernel::privacy::PeoplePage;

use super::*;
use autoxide_kernel::unstable::entitlement::EntitlementsHandle;

use crate::stored::erased_with_account;
use crate::takedown::{Cause, Writing, settle};

/// Số file xoá mỗi lượt khi dọn file của một tài khoản đã xoá.
const ERASE_BATCH: u64 = 100;

#[autoxide_kernel::async_trait]
impl PersonalData for FileService {
    async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<serde_json::Value, Error> {
        export_of_user(tenant, user_id).await
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        people(tenant, page).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for FileService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        erase_deleted_user(event, Some(&self.outbox), Some(&self.storage), Some(&self.entitlements))
            .await
    }
}

/// Phần dữ liệu cá nhân của `files` khi module đang tắt (chế độ nghỉ): cùng hàm với
/// lúc bật, không cần service. Kho mở từ cấu hình của chính module (`Module::dormant`); không có kho thì bên
/// nghe trả lỗi và event xoá tài khoản được thử lại — không xoá dòng khi nội dung còn nằm lại.
pub(crate) struct DormantPrivacy {
    pub(crate) storage: Option<Arc<dyn Storage>>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<serde_json::Value, Error> {
        export_of_user(tenant, user_id).await
    }

    // Không mở được kho thì bên nghe event không xoá được gì và event được giao lại mãi: không nêu ai, để lượt quét mỗi đêm không ghi thêm
    // event cho cùng những người đó.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        if self.storage.is_none() { Ok(Vec::new()) } else { people(tenant, page).await }
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        erase_deleted_user(event, None, self.storage.as_ref(), None).await
    }
}

/// Thông tin mọi file của người dùng (không kèm nội dung) và các lượt tải lên của họ, cho bản xuất dữ liệu cá
/// nhân. Nội dung tải từng file bằng `GET /api/v1/files/{id}/content`.
async fn export_of_user(tenant: &TenantContext, user_id: Uuid) -> Result<serde_json::Value, Error> {
    // Kể cả file trong thùng rác: vẫn là dữ liệu đang lưu về người dùng (`deleted_at` cho biết).
    let files = tenant
        .db()
        .read()
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::OWNER_ID.eq(user_id))
        .order_asc(FileRow::ID)
        .all()
        .await?;
    let files: Vec<serde_json::Value> = files
        .iter()
        .map(|file| {
            json!({
                "id": file.id,
                "name": file.name,
                "content_type": file.content_type,
                "size": file.size,
                "sha256": file.sha256,
                "width": file.width,
                "height": file.height,
                "alt_text": file.alt_text,
                "labels": crate::labels::labels_of(file),
                "created_at": file.created_at,
                "deleted_at": file.deleted_at,
                "expires_at": file.expires_at,
            })
        })
        .collect();
    let uploads = crate::uploads::export_uploads(tenant, user_id).await?;
    let links = tenant
        .db()
        .read()
        .find::<crate::entity::ShareLinkRow>()
        .filter(crate::entity::ShareLinkRow::CREATED_BY.eq(user_id))
        .order_asc(crate::entity::ShareLinkRow::ID)
        .all()
        .await?;
    let links: Vec<serde_json::Value> = links
        .iter()
        .map(|link| {
            json!({
                "id": link.id,
                "file_id": link.file_id,
                "created_at": link.created_at,
                "expires_at": (!crate::share::is_permanent(link)).then_some(link.expires_at),
                "max_downloads": link.max_downloads,
                "downloads": link.downloads,
                "revoked_at": link.revoked_at,
            })
        })
        .collect();
    Ok(json!({"files": files, "uploads": uploads, "share_links": links}))
}

/// Một trang ID những người [`erase_deleted_user`] còn thứ để xoá hay bỏ dấu: người tải file (còn sống, trong thùng rác), người có lượt tải
/// lên, người tạo hay thu hồi link chia sẻ, người đưa file vào thùng rác. File không còn chủ ([`NO_OWNER`]) là ID rỗng, `PeoplePage` không bao
/// giờ trả. Bản ghi mang ID một người (`hr.employee:<id>`) không nêu ở đây: ID đó có thể không phải của tài khoản.
async fn people(tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
    use crate::entity::{ShareLinkRow, UploadRow};
    let read = tenant.db().read_latest();
    let trash = || read.find::<FileRow>().only_deleted();
    let links = || read.find::<ShareLinkRow>();
    Ok(page.merge([
        page.read(read.find::<FileRow>(), FileRow::OWNER_ID).await?,
        page.read(trash(), FileRow::OWNER_ID).await?,
        page.read(trash(), FileRow::DELETED_BY).await?,
        page.read(read.find::<UploadRow>(), UploadRow::OWNER_ID).await?,
        page.read(links(), ShareLinkRow::CREATED_BY).await?,
        page.read(links(), ShareLinkRow::REVOKED_BY).await?,
    ]))
}

/// Tài khoản bị xoá thì giữ file gắn vào bản ghi của module khác (bỏ dấu người tải, `claim_erasable`) và xoá
/// mọi file còn lại của người đó, từng lượt: nội dung trước, dòng sau; xoá nội dung lỗi thì
/// trả lỗi khi dòng còn nguyên. Nhận lại event thì làm tiếp phần còn lại. Không có kho (`storage` là `None`,
/// module tắt không mở được kho): trả lỗi, không xoá gì — event được thử lại.
async fn erase_deleted_user(
    event: &Delivered,
    outbox: Option<&Outbox>,
    storage: Option<&Arc<dyn Storage>>,
    entitlements: Option<&EntitlementsHandle>,
) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    let tenant = &event.tenant;
    // Không có kho (module tắt mà không mở được kho từ cấu hình): không xoá dở — báo lỗi để event được thử
    // lại khi kho dùng được; dòng file còn nguyên nên lần sau xoá được cả nội dung.
    let Some(storage) = storage else {
        return Err(Error::internal(
            "module `files` is turned off and cannot open its storage (check AUTOXIDE_FILES_*): the files \
             of a deleted account are kept until it can delete their content too",
        ));
    };
    let store = TenantStorage::new(storage.clone(), tenant);
    forget_user_marks(tenant, outbox, user_id).await?;
    crate::evidence::erase_about(tenant, &store, entitlements, user_id).await?;
    let mut kept: u64 = 0;
    // Lượt tải lên TRƯỚC file: một lệnh hoàn tất chạy song song thì hoặc thấy lượt đã mất (bỏ file chép dở), hoặc đã
    // tạo file trước đó — file ấy bị xoá ở vòng dưới.
    let uploads = crate::uploads::erase_user_uploads(tenant, &store, entitlements, user_id).await?;
    loop {
        // `read_latest()`: thấy ngay lượt xoá trước (không qua bản sao đọc) mà không chiếm khoá ghi. Kể cả file
        // trong thùng rác: nội dung của nó còn ở nơi lưu.
        let files = tenant
            .db()
            .read_latest()
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::OWNER_ID.eq(user_id))
            .filter(not_marked())
            .order_asc(FileRow::ID)
            .limit(ERASE_BATCH)
            .all()
            .await?;
        if files.is_empty() {
            break;
        }
        // Giữ chỗ lô này trong một transaction có khoá: file vừa được gắn vào bản ghi (lệnh gắn chạy song song, đã
        // commit trước khi ta khoá) thì giữ lại và bỏ dấu người tải (`owner_id` = `NO_OWNER`); file còn lại đưa vào
        // thùng rác (nếu chưa), nên từ đây không lệnh gắn nào nhận nó nữa (gắn chỉ nhận file còn sống). Lệnh gắn tới
        // sau chờ khoá rồi thấy file đã vào thùng rác.
        kept += claim_erasable(tenant, outbox, &files).await?;
    }
    // Phần lâu (xoá nội dung) làm trước bước gỡ dấu lần cuối ở dưới, để lệnh gắn chen vào lúc này còn bị bước đó thấy. Lỗi ở đây không dừng
    // lượt: file còn mang dấu được thử lại ở lần `erase_about` cuối, và lần đó báo lỗi.
    let mut removed = erase_about(tenant, &store, entitlements).await.unwrap_or(0);
    // Link chia sẻ người đó tạo cho file của người khác: cũng là dữ liệu về họ. Khoá file của các link đó theo ID
    // trước (như mọi đường chạm file rồi link), rồi mới xoá link.
    let transaction = tenant.db().begin_write().await?;
    let mut shared: Vec<Uuid> = transaction
        .find::<crate::entity::ShareLinkRow>()
        .filter(crate::entity::ShareLinkRow::CREATED_BY.eq(user_id))
        .all()
        .await?
        .into_iter()
        .map(|link| link.file_id)
        .collect();
    shared.sort_unstable();
    shared.dedup();
    if !shared.is_empty() {
        transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.is_in(shared.clone()))
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
        transaction
            .delete::<crate::entity::ShareLinkRow>()
            .filter(crate::entity::ShareLinkRow::CREATED_BY.eq(user_id))
            .filter(crate::entity::ShareLinkRow::FILE_ID.is_in(shared))
            .exec()
            .await?;
    }
    transaction.commit().await?;
    // Lần cuối: liên kết tới bản ghi mang ID người đó mà một lệnh gắn thêm trong lúc xoá (sau lần đầu) — gỡ, và đưa file
    // không còn ai giữ vào thùng rác. Lệnh gắn tới SAU khi xoá xong thì `files` không chặn được: module chủ không gắn
    // vào bản ghi của người đã xoá (xem `api::Attachments`).
    forget_user_marks(tenant, outbox, user_id).await?;
    // File không chủ về người đó, và file của chính họ mà không bản ghi nào giữ: đã đánh dấu ở trên, từ đó không ai lấy lại được.
    removed += erase_about(tenant, &store, entitlements).await?;
    // Cũng vậy với chứng cứ mà một job giữ đang chép dở lúc lần dọn đầu chạy.
    crate::evidence::erase_about(tenant, &store, entitlements, user_id).await?;
    tracing::info!(user_id = %user_id, files = removed, kept, uploads, "files of a deleted user removed");
    Ok(())
}

/// Dòng file đang chờ xoá hẳn cùng tài khoản ([`crate::stored::is_erased`]).
fn marked() -> autoxide_kernel::db::Cond<FileRow> {
    FileRow::EXPIRES_AT.eq(Some(erased_with_account()))
}

fn not_marked() -> autoxide_kernel::db::Cond<FileRow> {
    autoxide_kernel::db::Cond::any()
        .with(FileRow::EXPIRES_AT.is_null())
        .with(FileRow::EXPIRES_AT.ne(Some(erased_with_account())))
}

/// Xoá hẳn `files` cùng ảnh thu nhỏ, liên kết và link chia sẻ của chúng, nếu lúc xoá dòng chúng còn mang dấu; trả số file đã
/// xoá. Không event: payload mang tên file, là dữ liệu của người đã xoá tài khoản.
async fn erase_files(
    tenant: &TenantContext,
    store: &TenantStorage,
    entitlements: Option<&EntitlementsHandle>,
    files: &[FileRecord],
) -> Result<u64, Error> {
    let ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    // Xoá nội dung TRƯỚC, dòng sau: xoá nội dung lỗi thì trả lỗi khi dòng còn nguyên, event được thử lại và
    // lần sau xoá trọn (nội dung đã mất thì `delete` coi là xong). Xoá dòng trước thì lỗi giữa chừng để lại
    // nội dung không còn ai trỏ tới — khi module tắt không có job dọn file mồ côi.
    let variants = tenant
        .db()
        .read_latest()
        .find::<crate::entity::VariantRow>()
        .filter(crate::entity::VariantRow::FILE_ID.is_in(ids.clone()))
        .all()
        .await?;
    for key in variants.iter().map(crate::entity::VariantRow::storage_key) {
        store.delete(&key).await?;
    }
    for file in files {
        store.delete(&file.storage_key()).await?;
    }
    let transaction = tenant.db().begin_write().await?;
    // Mọi dòng của lô còn mang dấu: nội dung đã xoá ở trên, nên không để lại dòng không nội dung; cả khi module vừa đánh dấu phải giữ (`keep.rs`) — không còn gì để giữ. Khoá theo ID tăng dần như mọi đường khác.
    let still = transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::ID.is_in(ids.clone()))
        .filter(marked())
        .order_asc(FileRow::ID)
        .for_update()
        .all()
        .await?;
    let ids: Vec<Uuid> = still.iter().map(|file| file.id).collect();
    let dropped = crate::variants::drop_dependents(&transaction, &ids).await?;
    // `delete` xoá cả dòng trong thùng rác (khác `update` / `find`).
    transaction.delete::<FileRow>().filter(FileRow::ID.is_in(ids.clone())).exec().await?;
    // Sau dòng file (như `purge`): liên kết không bao giờ trỏ tới file đã mất.
    crate::attachments::drop_links(&transaction, &ids).await?;
    transaction.commit().await?;
    // Ảnh thu nhỏ một job vừa lưu giữa lần đọc trên và transaction này: xoá nội dung sau commit (lỗi chỉ ghi log —
    // dòng đã mất, job dọn mồ côi xoá sau). Trả hạn mức của mọi ảnh đã xoá; lỗi chỉ ghi log (bộ đếm đối soát sửa).
    for variant in dropped.iter().filter(|row| !variants.iter().any(|seen| seen.id == row.id)) {
        if let Err(error) = store.delete(&variant.storage_key()).await {
            tracing::warn!(file_id = %variant.file_id, error = %error, "thumbnail deleted but its content remains");
        }
    }
    if let Some(entitlements) = entitlements {
        // Hạn mức của chính các file, trả ngay như xoá vĩnh viễn, không chờ bộ đếm đối soát.
        for id in &ids {
            let reference = storage_reference(*id);
            if let Err(error) = entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await
            {
                tracing::warn!(file_id = %id, error = %error, "cannot release a file's quota");
            }
        }
        for variant in &dropped {
            let reference = crate::variants::variant_reference(variant);
            if let Err(error) = entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await
            {
                tracing::warn!(file_id = %variant.file_id, error = %error, "cannot release a thumbnail's quota");
            }
        }
    }
    Ok(ids.len() as u64)
}

/// Bước đầu khi xoá tài khoản `user_id`: gỡ liên kết tới mọi bản ghi mang chính ID người đó (bất kể loại:
/// `auth.user:<id>`, `hr.employee:<id>`… — bản ghi định danh bằng người đó là dữ liệu về họ; không event: payload sẽ
/// mang lại ID); file không còn chủ mà không còn bản ghi nào giữ sau đó thì bị xoá hẳn (`about_person`). Cùng lúc
/// xoá dấu người đó ở chỗ khác của module: người đưa file vào thùng rác (`deleted_by`), người thu hồi link
/// (`revoked_by`). Khoá các file chạm tới theo ID tăng dần TRƯỚC khi chạm liên kết, cùng thứ tự với gắn / gỡ. Giữ /
/// xoá file của chính người đó làm từng lô sau (`claim_erasable`). Gọi lại: không còn gì khớp.
async fn forget_user_marks(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    user_id: Uuid,
) -> Result<(), Error> {
    // Từng lô file, mỗi lô một transaction ngắn: người từng dọn thùng rác hay thu hồi link cho cả khách có thể để dấu trên
    // hàng chục nghìn file. Mỗi file độc lập với file khác; hỏng giữa chừng thì event được giao lại và làm nốt phần còn lại.
    let mut after = None;
    loop {
        after = forget_marks_batch(tenant, outbox, user_id, after).await?;
        if after.is_none() {
            return Ok(());
        }
    }
}

/// Một lô của [`forget_user_marks`]: các file mang ID nhỏ nhất, sau `after`, trong số còn dấu của người đó. Trả ID cuối của lô để
/// đi tiếp (không đọc lại từ đầu mỗi lô); `None`: không còn file nào.
async fn forget_marks_batch(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    user_id: Uuid,
    after: Option<Uuid>,
) -> Result<Option<Uuid>, Error> {
    use crate::entity::ShareLinkRow;
    // `Uuid::nil()` nhỏ hơn mọi ID thật.
    let after = after.unwrap_or_default();
    let transaction = tenant.db().begin_write().await?;
    let mut linked: Vec<Uuid> = transaction
        .find::<AttachmentRow>()
        .filter(crate::attachments::own_record(user_id))
        .filter(AttachmentRow::FILE_ID.gt(after))
        .order_asc(AttachmentRow::FILE_ID)
        .limit(ERASE_BATCH)
        .select((AttachmentRow::FILE_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    let mut marked: Vec<Uuid> = transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::DELETED_BY.eq(Some(user_id)))
        .filter(FileRow::ID.gt(after))
        .order_asc(FileRow::ID)
        .limit(ERASE_BATCH)
        .select((FileRow::ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    // File của các link người đó đã thu hồi: khoá cùng lượt (theo ID) trước khi đổi `revoked_by` của link.
    let mut revoked: Vec<Uuid> = transaction
        .find::<ShareLinkRow>()
        .filter(ShareLinkRow::REVOKED_BY.eq(Some(user_id)))
        .filter(ShareLinkRow::FILE_ID.gt(after))
        .order_asc(ShareLinkRow::FILE_ID)
        .limit(ERASE_BATCH)
        .select((ShareLinkRow::FILE_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    let mut touched: Vec<Uuid> =
        linked.iter().chain(marked.iter()).chain(revoked.iter()).copied().collect();
    touched.sort_unstable();
    touched.dedup();
    // Mỗi danh sách đếm DÒNG, không đếm file: một file có thể mang nhiều dấu cùng loại (hai bản ghi về người đó, nhiều link đã
    // thu hồi), nên danh sách bị cắt chỉ biết tới file cuối của nó. Chỉ nhận file mà mọi danh sách đều đã đọc tới: thiếu một
    // liên kết "về chính người đó" thì file của họ trông như đang được bản ghi khác giữ, và được giữ lại thay vì bị xoá. File
    // cuối ấy có thể còn dấu chưa đọc; các lệnh dưới lọc theo ID file nên vẫn xoá hết dấu của nó.
    let full = usize::try_from(ERASE_BATCH).unwrap_or(usize::MAX);
    let reach = [&linked, &marked, &revoked]
        .into_iter()
        .filter(|ids| ids.len() >= full)
        .filter_map(|ids| ids.last().copied())
        .min();
    touched.retain(|id| reach.is_none_or(|reach| *id <= reach));
    touched.truncate(full);
    let Some(last) = touched.last().copied() else {
        transaction.rollback().await?;
        return Ok(None);
    };
    for ids in [&mut linked, &mut marked, &mut revoked] {
        ids.retain(|id| *id <= last);
        ids.dedup();
    }
    let files: Vec<FileRecord> = transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::ID.is_in(touched))
        .order_asc(FileRow::ID)
        .for_update()
        .all()
        .await?;
    let mut own: Vec<Uuid> =
        files.iter().filter(|file| file.owner_id == user_id).map(|file| file.id).collect();
    let mut lost: Vec<AttachmentRow> = Vec::new();
    if !linked.is_empty() {
        // Đọc lại sau khi khoá file: dấu ẩn của liên kết là bản mới nhất.
        lost = transaction
            .find::<AttachmentRow>()
            .filter(crate::attachments::own_record(user_id))
            .filter(AttachmentRow::FILE_ID.is_in(linked.clone()))
            .all()
            .await?;
        transaction
            .delete::<AttachmentRow>()
            .filter(crate::attachments::own_record(user_id))
            .filter(AttachmentRow::FILE_ID.is_in(linked.clone()))
            .exec()
            .await?;
        let writing = Writing { transaction: &transaction, tenant, outbox, actor: Actor::system() };
        drop_loans(&writing, user_id, &files, &mut lost).await?;
    }
    if !marked.is_empty() {
        transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::DELETED_BY, None)
            .filter(FileRow::ID.is_in(marked))
            .filter(FileRow::DELETED_BY.eq(Some(user_id)))
            .exec()
            .await?;
    }
    if !revoked.is_empty() {
        transaction
            .update::<crate::entity::ShareLinkRow>()
            .set(crate::entity::ShareLinkRow::REVOKED_BY, None)
            .filter(crate::entity::ShareLinkRow::REVOKED_BY.eq(Some(user_id)))
            .filter(crate::entity::ShareLinkRow::FILE_ID.is_in(revoked))
            .exec()
            .await?;
    }
    // File của chính người này mà bản ghi khác còn giữ thì được giữ: bỏ dấu người tải ngay (như `claim_erasable`), nên event
    // ở dưới không mang ID của họ. File còn lại của họ sẽ bị xoá ở bước sau: không event (payload mang ID và tên file).
    let mine: Vec<&FileRecord> = files.iter().filter(|file| own.contains(&file.id)).collect();
    let held = holding(&transaction, &mine).await?;
    disown(&transaction, &held).await?;
    own.retain(|id| !held.contains(id));
    // File vừa mất bản ghi về người này (ảnh chân dung do nhân sự tải lên) mà không bản ghi nào khác giữ: thôi công khai,
    // như module chủ gọi `RecordFiles::withdraw` — lệnh đó tới sau thì không còn thấy liên kết nào.
    let doomed = about_person(&transaction, &files, &lost).await?;
    let (mine, others): (Vec<AttachmentRow>, Vec<AttachmentRow>) = lost
        .into_iter()
        .partition(|link| own.contains(&link.file_id) || doomed.contains(&link.file_id));
    for (links, outbox) in [(&mine, None), (&others, outbox)] {
        let writing = Writing { transaction: &transaction, tenant, outbox, actor: Actor::system() };
        settle(&writing, links, Cause::AccountDeleted, true).await?;
    }
    // Ảnh các bản ghi khác đang mượn thành của chúng.
    crate::attachments::trash_unowned(&transaction, tenant, outbox, &held).await?;
    // Ảnh dùng chung không chủ mà bản ghi của người này chỉ mượn: không phải dữ liệu về họ, không ai giữ nữa — vào thùng rác.
    linked.retain(|id| !doomed.contains(id));
    crate::attachments::trash_unowned(&transaction, tenant, outbox, &linked).await?;
    // File không chủ về người này: vào thùng rác để không ai dùng được nữa, mang hạn đã qua để bị xoá hẳn ngay sau đây
    // (`erase_about`), hay ở lượt dọn mỗi giờ nếu tiến trình chết trước đó. Không event: payload mang tên file.
    crate::attachments::trash_unowned(&transaction, tenant, None, &doomed).await?;
    if !doomed.is_empty() {
        transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::EXPIRES_AT, Some(erased_with_account()))
            .filter(FileRow::ID.is_in(doomed))
            .exec()
            .await?;
    }
    transaction.commit().await?;
    Ok(Some(last))
}

/// Trong `files`, những file không chủ (module tự lưu, hay người tải lên đã xoá tài khoản) vừa mất liên kết `lost` tới bản ghi về một
/// người và không bản ghi nào khác giữ: dữ liệu về người đó mà không ai khác có phần. Xét bản ghi CUỐI CÙNG giữ file, không xét bản
/// ghi nào lưu nó: file lưu trên hợp đồng rồi gắn vào hồ sơ một người, hay chung cho hai người, cũng là dữ liệu của họ.
async fn about_person(
    transaction: &autoxide_kernel::db::TenantTx,
    files: &[FileRecord],
    lost: &[AttachmentRow],
) -> Result<Vec<Uuid>, Error> {
    let mut ids: Vec<Uuid> = files
        .iter()
        .filter(|file| file.owner_id == NO_OWNER)
        .filter(|file| lost.iter().any(|link| link.file_id == file.id && !link.is_borrowed()))
        .map(|file| file.id)
        .collect();
    // `drop_loans` đã gỡ các liên kết mượn: liên kết nào còn lại đều là bản ghi được giao file.
    let links = crate::takedown::links_of(transaction, &ids).await?;
    ids.retain(|id| !links.contains_key(id));
    Ok(ids)
}

/// Xoá hẳn những file [`forget_marks_batch`] đánh dấu (hạn tự xoá là [`erased_with_account`]), cả những file một lượt trước hỏng
/// giữa chừng để lại: event được giao lại thì làm nốt.
async fn erase_about(
    tenant: &TenantContext,
    store: &TenantStorage,
    entitlements: Option<&EntitlementsHandle>,
) -> Result<u64, Error> {
    let (mut removed, mut failure, mut after) = (0, None, Uuid::nil());
    loop {
        let read = tenant.db().read_latest();
        let files = read.find::<FileRow>().with_deleted().filter(marked());
        let files = files.filter(FileRow::ID.gt(after)).order_asc(FileRow::ID);
        let files = files.limit(ERASE_BATCH).all().await?;
        let Some(last) = files.last() else {
            return failure.map_or(Ok(removed), Err);
        };
        after = last.id;
        match erase_files(tenant, store, entitlements, &files).await {
            Ok(erased) => removed += erased,
            // Một file không xoá được nội dung (có thể về người khác, còn lại từ lượt trước) không giữ các file kia lại.
            Err(_) => {
                for file in &files {
                    let one = std::slice::from_ref(file);
                    match erase_files(tenant, store, entitlements, one).await {
                        Ok(erased) => removed += erased,
                        Err(error) => failure = failure.or(Some(error)),
                    }
                }
            }
        }
    }
}

/// Giữ chỗ lô `files` của người vừa xoá tài khoản (xem vòng trong `erase_deleted_user`): khoá các dòng theo ID, đọc
/// lại liên kết bằng câu mới; file đang gắn bản ghi của module khác thì giữ (thuộc chủ bản ghi; kể cả trong thùng
/// rác) và bỏ dấu người tải (`owner_id` = [`NO_OWNER`]); file còn lại vào thùng rác, mang dấu chờ xoá hẳn
/// ([`marked`]). Trả số file được giữ.
async fn claim_erasable(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    files: &[FileRecord],
) -> Result<u64, Error> {
    let ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    let owner = files.first().map(|file| file.owner_id).unwrap_or(NO_OWNER);
    let transaction = tenant.db().begin_write().await?;
    let locked = transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::ID.is_in(ids.clone()))
        .filter(FileRow::OWNER_ID.eq(owner))
        .order_asc(FileRow::ID)
        .for_update()
        .all()
        .await?;
    // Liên kết tới bản ghi mang chính ID người đó mà một lệnh gắn vừa thêm sau `forget_user_marks`: cũng là dữ liệu
    // về người đó — gỡ, không coi là bản ghi giữ file.
    let locked_ids: Vec<Uuid> = locked.iter().map(|file| file.id).collect();
    let mut lost: Vec<AttachmentRow> = Vec::new();
    if !locked_ids.is_empty() {
        lost = transaction
            .find::<AttachmentRow>()
            .filter(crate::attachments::own_record(owner))
            .filter(AttachmentRow::FILE_ID.is_in(locked_ids.clone()))
            .all()
            .await?;
        transaction
            .delete::<AttachmentRow>()
            .filter(crate::attachments::own_record(owner))
            .filter(AttachmentRow::FILE_ID.is_in(locked_ids))
            .exec()
            .await?;
        let writing = Writing { transaction: &transaction, tenant, outbox, actor: Actor::system() };
        drop_loans(&writing, owner, &locked, &mut lost).await?;
    }
    // Câu đọc mới sau khi khoá: thấy cả liên kết một lệnh gắn vừa commit trong lúc ta chờ khoá.
    let attached = holding(&transaction, &locked.iter().collect::<Vec<_>>()).await?;
    let (kept, erasable): (Vec<Uuid>, Vec<Uuid>) =
        locked.iter().map(|file| file.id).partition(|id| attached.contains(id));
    let held = kept.len() as u64;
    if !kept.is_empty() {
        disown(&transaction, &kept).await?;
        // Liên kết vừa gỡ ở trên có thể là liên kết đang ẩn file: giữ đúng luật của `withheld_at` (`takedown.rs`). Dòng
        // file đã bỏ dấu người tải, nên event không mang ID người đó.
        lost.retain(|link| kept.contains(&link.file_id));
        let writing = Writing { transaction: &transaction, tenant, outbox, actor: Actor::system() };
        settle(&writing, &lost, Cause::AccountDeleted, true).await?;
        crate::attachments::trash_unowned(&transaction, tenant, outbox, &kept).await?;
    }
    if !erasable.is_empty() {
        transaction
            .trash::<FileRow>(None)
            .filter(FileRow::ID.is_in(erasable.clone()))
            .exec()
            .await?;
        // Từ đây file chỉ còn chờ xoá hẳn: không event nào nêu tên nó nữa, không ai khôi phục được, và lượt dọn mỗi giờ xoá nốt.
        transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::EXPIRES_AT, Some(erased_with_account()))
            .filter(FileRow::ID.is_in(erasable.clone()))
            .exec()
            .await?;
        // Như mọi lần vào thùng rác: thôi công khai, thu hồi link — xoá nội dung hỏng giữa chừng hay người quản lý khôi
        // phục trước khi xoá xong thì file không công khai trở lại.
        for id in &erasable {
            crate::share::close_public_access(&transaction, *id).await?;
        }
    }
    transaction.commit().await?;
    Ok(held)
}

/// File là dữ liệu về người bị xoá `user_id` khi nó vừa mất liên kết `lost` tới bản ghi mang ID họ và chính họ tải lên, hay
/// bản ghi đó được GIAO file (ảnh chân dung do nhân sự tải lên). Bản ghi chỉ MƯỢN nó lúc nó công khai
/// (`AttachmentRow::is_borrowed`) không giữ nó lại và không để nó công khai tiếp: không còn bản ghi nào được giao file thì
/// gỡ luôn các liên kết mượn, thêm vào `lost`. Ảnh của người khác mà bản ghi về họ cũng chỉ mượn (ảnh mặc định dùng chung)
/// thì không phải dữ liệu về họ: để yên. `files`: các dòng file đã khoá trong transaction.
async fn drop_loans(
    writing: &Writing<'_>,
    user_id: Uuid,
    files: &[FileRecord],
    lost: &mut Vec<AttachmentRow>,
) -> Result<(), Error> {
    let about: Vec<&FileRecord> = files
        .iter()
        .filter(|file| {
            lost.iter().any(|link| {
                link.file_id == file.id && (file.owner_id == user_id || !link.is_borrowed())
            })
        })
        .collect();
    let ids: Vec<Uuid> = about.iter().map(|file| file.id).collect();
    let links = crate::takedown::links_of(writing.transaction, &ids).await?;
    for file in about {
        let links = links.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        if links.is_empty() || !links.iter().all(|link| link.is_borrowed()) {
            continue;
        }
        writing
            .transaction
            .delete::<AttachmentRow>()
            .filter(AttachmentRow::FILE_ID.eq(file.id))
            .exec()
            .await?;
        // File của chính người đó thì không event, như mọi thứ của họ.
        for link in links.iter().filter(|_| file.owner_id != user_id) {
            let event =
                events::FileDetached(crate::attachments::snapshot(&link.record, link.file_id));
            writing.record(file.id, &event).await?;
        }
        lost.extend(links.iter().cloned());
    }
    Ok(())
}

/// Các file trong `files` (đã khoá, còn mang ID người tải) mà ít nhất một bản ghi giữ lại khi tài khoản người đó bị xoá.
async fn holding(
    transaction: &autoxide_kernel::db::TenantTx,
    files: &[&FileRecord],
) -> Result<Vec<Uuid>, Error> {
    let ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    let links = crate::takedown::links_of(transaction, &ids).await?;
    let held = files.iter().filter(|file| {
        links.get(&file.id).is_some_and(|links| links.iter().any(|link| link.reads(file)))
    });
    Ok(held.map(|file| file.id).collect())
}

/// Bỏ dấu người tải của các file `ids` (cả trong thùng rác): từ đây file thuộc bản ghi giữ nó ([`NO_OWNER`]).
async fn disown(transaction: &autoxide_kernel::db::TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    transaction
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::OWNER_ID, NO_OWNER)
        .set(FileRow::UPDATED_AT, Timestamp::now())
        .filter(FileRow::ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "privacy_tests.rs"]
mod tests;

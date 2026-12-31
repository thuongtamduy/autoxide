//! File công khai: ai cũng tải được, không cần đăng nhập, ở một địa chỉ ổn định suy ra từ ID file — cho ảnh hiển thị
//! trên website (ảnh đại diện bài, icon menu, ảnh sản phẩm).
//!
//! - Đánh dấu (`PUT /api/v1/files/{id}/public`, tool `publish_file`): cần `files.share` + `files.share_permanent` (cùng
//!   quyền với link chia sẻ không hạn — công khai một file là chia sẻ nó không hạn cho mọi người; không thêm permission
//!   mới để vai trò đã được tạo link không hạn dùng được ngay) và được xem file (của mình với `files.upload`, của mọi
//!   người với `files.manage`); file phải tải được (quét sạch / không quét). Thôi công khai (`DELETE …/public`, tool
//!   `unpublish_file`): ai xem được file — như thu hồi link chia sẻ. Gọi lại an toàn; event chỉ ghi khi trạng thái đổi.
//! - Địa chỉ: `/api/v1/files/public/<token>`, token = `link_token(khách, ID file)` của kernel: khách mặc định chỉ có ID
//!   file, khách khác `t<ID khách>.<ID file>`. Khách CHỈ lấy từ token, không bao giờ từ request (tên miền, header,
//!   credential): token không tiền tố là khách mặc định; câu trả lời chỉ phụ thuộc URL nên CDN cache an toàn. Chỉ nhận
//!   đúng dạng `public_url_of` cấp (mỗi file một địa chỉ). File tra theo khoá chính TRONG database và
//!   phạm vi của khách đó, nên ID file của khách A ghép với tiền tố khách B chỉ tìm ở B, không thấy gì. Địa chỉ không
//!   đổi khi đánh dấu lại (không có token ngẫu nhiên). Không có danh sách file công khai; đoán ID không khả thi (UUIDv7:
//!   74 bit ngẫu nhiên, ít nhất 32 bit kể cả với file tạo cùng mili giây).
//! - Không phục vụ (404 `files.public_file_not_found`, cùng một câu trả lời — không lộ file có tồn tại không): không
//!   công khai, bị giữ lại vì bản ghi đang ẩn (`takedown.rs`), trong thùng rác, đã xoá, khách khác, chưa quét sạch
//!   (đang chờ, nhiễm, quét hỏng). Vào thùng rác hay bị cách ly thì dấu công khai bị xoá luôn (`share::close_public_access`): khôi phục không công khai lại.
//! - Ảnh được phát bản đã bỏ metadata (nơi chụp nằm trong đó, `cleaned.rs`), kể cả ảnh công khai từ trước; ảnh mà máy chủ
//!   không bỏ được thì không công khai được (`files.location_not_removable`), đã công khai từ trước thì 404.
//! - Đọc `read_latest()`: thôi công khai có hiệu lực ngay ở máy chủ (cache CDN giữ tối đa
//!   `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` cộng 5 phút `stale-while-revalidate`).
//! - Không ghi gì mỗi lượt tải (không đếm, không event): ảnh trên trang công khai được tải liên tục; khách chỉ đọc vẫn
//!   phục vụ. Không nhận `Range` (luôn cả file): 206 / 416 mang `Cache-Control: public` thì cache dùng chung giữ nhầm.
//! - Module chủ của bản ghi giữ file cũng đóng được, hẳn hay tạm (`api::RecordFiles`, `takedown.rs`), không cần quyền trên
//!   file.
//! - Xoá tài khoản người tải lên: file bị xoá thì thôi công khai cùng lúc vào thùng rác; file được giữ vì gắn vào bản
//!   ghi của module khác (ảnh sản phẩm) vẫn công khai — nó thuộc chủ bản ghi, người có `files.manage` hay module
//!   chủ thôi được.
//! - File đang chờ quét lại / quét hỏng giữ dấu công khai (`published_at`) nhưng không được phục vụ; quét sạch thì phục
//!   vụ lại.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use uuid::Uuid;

use crate::api::{PublicFile, PublicThumbnail};
use crate::downloads::{Copy, Download};
use crate::entity::{FileRow, VariantRow};
use crate::events;
use crate::permissions::{FILES_SHARE, FILES_SHARE_PERMANENT};
use crate::range::RangeRequest;
use crate::service::{FileRecord, FileService, details, visible};

pub(crate) mod http;

/// Địa chỉ công khai mang khách của nó: website của khách nào nhúng cũng đúng khách.
pub(crate) const PUBLIC_FILE_REASON: CrossTenant = CrossTenant::new(
    "files.public_file",
    "The public address of a file carries its tenant: anyone downloads a file its tenant made public, without \
     signing in, from wherever they open the address.",
);

/// Đường dẫn (dưới gốc API) của địa chỉ công khai.
const PUBLIC_PATH: &str = "/api/v1/files/public/";

/// Số file (khác nhau) nhiều nhất một lần hỏi; con số nêu trong hợp đồng `api::Files::public_files`.
const PUBLIC_FILES_MAX: usize = 200;

/// Trạng thái công khai của một file.
pub(crate) struct Publication {
    pub file: FileRecord,
    /// Địa chỉ công khai; `None` khi file không công khai.
    pub url: Option<String>,
}

impl FileService {
    /// Đánh dấu file `id` là công khai. Đã công khai thì không đổi gì (không event), trả cùng địa chỉ.
    pub(crate) async fn publish(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Publication, Error> {
        principal.require(&FILES_SHARE)?;
        principal.require(&FILES_SHARE_PERMANENT)?;
        // Ảnh không bỏ được nơi chụp thì không công khai được. Đọc nội dung nên làm trước transaction; nội dung của một file
        // không bao giờ đổi. File chưa tải được thì để bước kiểm dưới khoá trả lời.
        let seen = self.latest(tenant, principal, id).await?;
        if crate::scan::ensure_downloadable(&seen).is_ok() {
            self.cleaned(tenant, &seen).await?;
        }
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng rồi kiểm trong transaction: lệnh đưa vào thùng rác hay kết quả quét nhiễm chen giữa thì không để
        // lại dấu công khai trên file đã xoá / bị cách ly; hai lệnh đánh dấu cùng lúc chỉ ghi một event.
        let locked =
            transaction.find::<FileRow>().for_update().filter(FileRow::ID.eq(id)).one().await?;
        let checked = visible(principal, locked, id).and_then(|file| {
            crate::scan::ensure_downloadable(&file)?;
            crate::takedown::ensure_not_withheld(&file)?;
            // Quá hạn tự xoá, chờ job dọn: địa chỉ trả ra sẽ là 404.
            if past_its_date(&file) {
                return Err(crate::service::file_not_found(id));
            }
            Ok(file)
        });
        let file = match checked {
            Ok(file) => file,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        if file.published_at.is_some() {
            transaction.rollback().await?;
            let url = Some(self.public_url_of(tenant, id));
            return Ok(Publication { file, url });
        }
        let at = Timestamp::now();
        let updated = transaction
            .update::<FileRow>()
            .set(FileRow::PUBLISHED_AT, Some(at))
            .set(FileRow::UPDATED_AT, at)
            .filter(FileRow::ID.eq(id))
            .returning()
            .await?;
        let file = updated
            .into_iter()
            .next()
            .ok_or_else(|| Error::internal("locked file row vanished"))?;
        let event = events::FilePublished(snapshot(&file));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "file made public");
        let url = Some(self.public_url_of(tenant, id));
        Ok(Publication { file, url })
    }

    /// Thôi công khai file `id`: địa chỉ công khai trả 404 ngay. Ai xem được file thì làm được. Không công khai thì
    /// không đổi gì (không event).
    pub(crate) async fn unpublish(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let locked =
            transaction.find::<FileRow>().for_update().filter(FileRow::ID.eq(id)).one().await?;
        let file = match visible(principal, locked, id) {
            Ok(file) => file,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        if file.published_at.is_none() {
            transaction.rollback().await?;
            return Ok(file);
        }
        let updated = transaction
            .update::<FileRow>()
            .set(FileRow::PUBLISHED_AT, None::<Timestamp>)
            .set(FileRow::UPDATED_AT, Timestamp::now())
            .filter(FileRow::ID.eq(id))
            .returning()
            .await?;
        let file = updated
            .into_iter()
            .next()
            .ok_or_else(|| Error::internal("locked file row vanished"))?;
        let event = events::FileUnpublished {
            file_id: file.id,
            file: details(&file),
            reason: events::UnpublishReason::ByHand,
            record: None,
        };
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "file no longer public");
        Ok(file)
    }

    /// Những file trong `ids` mà khách `tenant` đang phục vụ công khai: địa chỉ, kích thước, chữ thay ảnh, các ảnh thu nhỏ đang
    /// có; ID khác vắng mặt, không nêu lý do. Không cần người gọi: ai có địa chỉ cũng tải được. Nhiều nhất hai truy vấn cho cả
    /// lô (file, rồi ảnh thu nhỏ của những file được trả).
    pub(crate) async fn public_files(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, PublicFile>, Error> {
        let Some(ids) = distinct(ids)? else { return Ok(HashMap::new()) };
        // `read()`: chỉ để trả về; địa chỉ tự kiểm bản mới nhất lúc tải (`download_public`), còn chữ thay ảnh thì có thể trễ như
        // hợp đồng nói.
        let read = tenant.db().read();
        let mut files = read.find::<FileRow>().filter(FileRow::ID.is_in(ids)).all().await?;
        files.retain(served_publicly);
        if files.is_empty() {
            return Ok(HashMap::new());
        }
        let mut thumbnails: HashMap<Uuid, Vec<PublicThumbnail>> = HashMap::new();
        let made: Vec<(Uuid, i64, i64, i64)> = read
            .find::<VariantRow>()
            .filter(VariantRow::FILE_ID.is_in(files.iter().map(|file| file.id)))
            .select((VariantRow::FILE_ID, VariantRow::SIZE, VariantRow::WIDTH, VariantRow::HEIGHT))
            .all()
            .await?;
        for (file, size, width, height) in made {
            // Cùng cửa tải với ảnh gốc (`download_public`): mở và đóng cùng lúc với nó.
            let url = format!("{}?variant={size}", self.public_url_of(tenant, file));
            thumbnails.entry(file).or_default().push(PublicThumbnail::new(
                url,
                pixels(width)?,
                pixels(height)?,
            ));
        }
        let mut answer = HashMap::with_capacity(files.len());
        for file in files {
            let mut public = PublicFile::new(self.public_url_of(tenant, file.id));
            if let (Some(width), Some(height)) = (file.width, file.height) {
                public = public.with_dimensions(pixels(width)?, pixels(height)?);
            }
            if let Some(text) = file.alt_text {
                public = public.with_alt_text(text);
            }
            let thumbnails = thumbnails.remove(&file.id).unwrap_or_default();
            answer.insert(file.id, public.with_thumbnails(thumbnails));
        }
        Ok(answer)
    }

    /// Những ID trong `ids` mà khách `tenant` phục vụ công khai theo bản vừa commit (`api::Files::public_now`).
    pub(crate) async fn public_now(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, Error> {
        let Some(ids) = distinct(ids)? else { return Ok(HashSet::new()) };
        // Cùng luật với địa chỉ công khai (`download_public`), và cùng bản mới nhất.
        let read = tenant.db().read_latest();
        let files = read.find::<FileRow>().filter(FileRow::ID.is_in(ids)).all().await?;
        Ok(files.iter().filter(|file| served_publicly(file)).map(|file| file.id).collect())
    }

    /// Địa chỉ công khai của file `id` ở khách `tenant`: tuyệt đối khi máy chủ có địa chỉ công khai
    /// (`AUTOXIDE_HTTP_PUBLIC_URL`), không thì tương đối với API (bắt đầu bằng `/api/v1/`).
    pub(crate) fn public_url_of(&self, tenant: &TenantContext, id: Uuid) -> String {
        let path = format!("{PUBLIC_PATH}{}", address_token(tenant.id(), id));
        match self.links.public_url.base() {
            Ok(base) => format!("{base}{path}"),
            Err(_) => path,
        }
    }

    /// Dòng file `id` ở khách `tenant` (cả trong thùng rác, cả không công khai). Một câu đọc, dùng luôn cho lần tải.
    pub(crate) async fn addressed(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<FileRecord>, Error> {
        // Bản MỚI NHẤT: thôi công khai, vào thùng rác, quét lại ra nhiễm có hiệu lực ngay (bản sao đọc trễ thì không).
        let read = tenant.db().read_latest();
        read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await
    }

    /// Test: tải file `id` như qua địa chỉ mà chính `tenant` cấp.
    #[cfg(test)]
    pub(crate) async fn download_public_id(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        variant: Option<u32>,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        let file = self.addressed(tenant, id).await?;
        let file = file.ok_or_else(public_file_not_found)?;
        self.download_public(tenant, file, variant, range, unchanged).await
    }

    /// Tải `file` ([`addressed`](Self::addressed)) hay ảnh thu nhỏ cỡ `variant` của nó ở khách `tenant`, không người gọi. File không được phục
    /// vụ công khai vì bất cứ lý do gì: [`public_file_not_found`].
    pub(crate) async fn download_public(
        &self,
        tenant: &TenantContext,
        file: FileRecord,
        variant: Option<u32>,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        if !served_publicly(&file) {
            return Err(public_file_not_found());
        }
        let id = file.id;
        let served = self.serve(tenant, file, variant, Copy::Cleaned, range, unchanged).await;
        served.map_err(|error| {
            if error.code() != "files.location_not_removable" {
                return error;
            }
            // Công khai từ trước khi có luật này: đóng địa chỉ thay vì phát bản còn nơi chụp, báo cho người vận hành.
            tracing::warn!(file_id = %id, error = %error, "a public image is not served");
            public_file_not_found()
        })
    }
}

/// Các ID khác nhau trong `ids` (nhiều bài dùng chung một ảnh là thường); quá [`PUBLIC_FILES_MAX`] thì lỗi. `None`: không có ID
/// nào, không cần hỏi database.
fn distinct(ids: &[Uuid]) -> Result<Option<HashSet<Uuid>>, Error> {
    let ids: HashSet<Uuid> = ids.iter().copied().collect();
    if ids.len() > PUBLIC_FILES_MAX {
        return Err(Error::validation(vec![
            FieldError::new("ids", "too_many", "must list at most {max} files")
                .with_param("max", PUBLIC_FILES_MAX),
        ]));
    }
    Ok((!ids.is_empty()).then_some(ids))
}

/// Phần cuối của địa chỉ công khai mà khách `tenant` cấp cho file `id`: token của link (`link_token`), khách mặc định thì
/// chỉ có ID file.
pub(crate) fn address_token(tenant: TenantId, id: Uuid) -> String {
    let id = id.hyphenated();
    if tenant == DEFAULT_TENANT {
        id.to_string()
    } else {
        format!("t{}.{id}", tenant.as_uuid().simple())
    }
}

/// File `file` có đang được phục vụ ở địa chỉ công khai không: đã đánh dấu, không trong thùng rác, không bị giữ lại vì bản ghi đang
/// ẩn (`takedown.rs`), chưa tới hạn tự xoá (job dọn mỗi giờ mới xoá), và tải được.
pub(crate) fn served_publicly(file: &FileRecord) -> bool {
    file.published_at.is_some()
        && file.deleted_at.is_none()
        && file.withheld_at.is_none()
        && !past_its_date(file)
        && crate::scan::ensure_downloadable(file).is_ok()
}

fn past_its_date(file: &FileRecord) -> bool {
    file.expires_at.is_some_and(|at| at <= Timestamp::now())
}

/// Số pixel đã lưu, ở kiểu của hợp đồng.
fn pixels(stored: i64) -> Result<u32, Error> {
    u32::try_from(stored).map_err(Error::internal)
}

fn snapshot(file: &FileRecord) -> events::PublicationSnapshot {
    events::PublicationSnapshot { file_id: file.id, file: details(file) }
}

/// Không có file công khai ở địa chỉ này — một câu trả lời cho mọi lý do (không công khai, xoá, khách khác, chưa quét
/// sạch, token sai).
pub(crate) fn public_file_not_found() -> Error {
    Error::not_found("files.public_file_not_found", "There is no public file at this address.")
}

#[cfg(test)]
mod tests;

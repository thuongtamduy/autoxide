//! Link chia sẻ công khai có hạn của một file: ai có link thì tải được file mà không cần đăng nhập.
//!
//! - Tạo: cần `files.share` và được xem file (của mình với `files.upload`, của mọi người với `files.manage`); file phải
//!   tải được (quét sạch / không quét). Hạn bắt buộc, không quá `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS`; tuỳ chọn số lượt
//!   tải tối đa. Link không hạn (`permanent`, cho ảnh đại diện, ảnh sản phẩm) cần thêm `files.share_permanent`; nó
//!   cùng một đường tải, cùng header, thu hồi như link thường — chỉ không có ngày hết hạn, và (khi không giới hạn
//!   lượt) không ghi lượt tải / event mỗi lần tải. Database ghi hạn của nó
//!   là [`permanent_until`] (cột `expires_at` NOT NULL; đổi sang NULL buộc dựng lại bảng trên SQLite), nên mọi chỗ
//!   so hạn không cần nhánh riêng; API và event trả `expires_at: null`.
//! - Token = 32 byte ngẫu nhiên (base64url) kèm tiền tố khách của kernel (`link_token`): link mở từ đâu cũng tìm ra
//!   khách. Database chỉ giữ SHA-256 của phần thô (`files_share_links.token_hash`); token thô chỉ trả MỘT lần, lúc tạo.
//! - Mỗi lượt tải (request gửi nội dung) tăng `downloads` bằng một câu UPDATE có điều kiện (chưa thu hồi, chưa hết
//!   hạn, còn lượt) — hai request cùng lúc không vượt `max_downloads` — và ghi event `files.share_link_downloaded`
//!   trong cùng transaction (audit). Link có `max_downloads` thì bỏ qua `Range`: mỗi request là một lượt cả file.
//! - Link chết khi bị thu hồi, hết hạn, hết lượt; khi file vào thùng rác hay bị cách ly (nhiễm virus) mọi link còn
//!   sống của nó bị thu hồi (và file thôi công khai, `public.rs`) trong cùng transaction, và lúc tải còn kiểm lại file còn sống và tải được. Xoá vĩnh viễn
//!   file thì xoá cả dòng link. Bản ghi giữ file bị bỏ hẳn hay bị ẩn (`takedown.rs`): link bị thu hồi, hay tạm không
//!   phục vụ.
//! - Tạo / thu hồi / tải đều ghi event (audit log nhận).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::{random_token, sha256};
use autoxide_kernel::tenancy::link_token;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::downloads::{Copy, Download};
use crate::entity::{FileRow, ShareLinkRow};
use crate::events;
use crate::permissions::{FILES_SHARE, FILES_SHARE_PERMANENT};
use crate::range::RangeRequest;
use crate::service::{FileService, file_not_found};

pub(crate) mod http;

/// Link chia sẻ mang khách của nó: người nhận mở từ đâu cũng đúng khách.
pub(crate) const SHARE_LINK_REASON: CrossTenant = CrossTenant::new(
    "files.share_link",
    "A public share link of a file carries its tenant: whoever holds it downloads the file without signing in, \
     from wherever they open it, until it expires, runs out of downloads or is revoked.",
);

/// Số byte ngẫu nhiên của token (256 bit).
const TOKEN_BYTES: usize = 32;
/// Số lượt tải tối đa lớn nhất một link nhận.
const MAX_DOWNLOADS_LIMIT: u64 = 1_000_000;

/// Link mới: có hạn (`expires_at`) hay không hạn (`permanent`), đúng một trong hai.
pub(crate) struct NewShareLink {
    pub expires_at: Option<Timestamp>,
    pub permanent: bool,
    pub max_downloads: Option<u64>,
}

/// Hạn ghi trong database của link không hạn: 9000-01-01T00:00:00Z. Không dùng 9999-12-31: đọc cột `timestamptz`
/// đó từ Postgres qua sqlx báo "out of range"; năm 9000 vẫn xa hơn mọi hạn thật (trần hạn link thường tính bằng ngày).
pub(crate) fn permanent_until() -> Timestamp {
    Timestamp::from_unix_seconds(221_845_392_000).unwrap_or(Timestamp::MAX)
}

/// Link `link` không hạn không.
pub(crate) fn is_permanent(link: &ShareLinkRow) -> bool {
    link.expires_at >= permanent_until()
}

/// Một lần tải bằng link chia sẻ: thứ gửi (`None`: 304), và link có nhận `Range` không.
pub(crate) struct SharedDownload {
    pub download: Option<Download>,
    pub ranges: bool,
}

/// Link vừa tạo: dòng và token thô (chỉ có lúc này).
pub(crate) struct CreatedShareLink {
    pub link: ShareLinkRow,
    pub url: String,
}

impl FileService {
    /// Tạo link chia sẻ file `file_id`.
    pub(crate) async fn create_share_link(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        file_id: Uuid,
        input: NewShareLink,
    ) -> Result<CreatedShareLink, Error> {
        principal.require(&FILES_SHARE)?;
        if input.permanent {
            principal.require(&FILES_SHARE_PERMANENT)?;
        }
        let file = self.get(tenant, principal, file_id).await?;
        let created_at = Timestamp::now();
        let mut problems = Vec::new();
        let expires_at = match (input.permanent, input.expires_at) {
            (true, None) => permanent_until(),
            (true, Some(_)) => {
                problems.push(FieldError::new(
                    "expires_at",
                    "not_allowed",
                    "must be absent when `permanent` is true",
                ));
                created_at
            }
            (false, None) => {
                problems.push(FieldError::new(
                    "expires_at",
                    "required",
                    "is required, unless `permanent` is true (needs `files.share_permanent`)",
                ));
                created_at
            }
            (false, Some(expires_at)) => expires_at,
        };
        if input.permanent || input.expires_at.is_none() {
            // Lỗi đã ghi ở trên (hay link không hạn hợp lệ): không kiểm khoảng hạn.
        } else if expires_at <= created_at {
            problems.push(FieldError::new("expires_at", "invalid", "must be in the future"));
        } else if expires_at > created_at + self.link_limits.share_max {
            let days = self.link_limits.share_max.as_secs() / (24 * 3600);
            problems.push(
                FieldError::new(
                    "expires_at",
                    "too_far",
                    "must be at most {max_days} days from now",
                )
                .with_param("max_days", days),
            );
        }
        if input.max_downloads.is_some_and(|max| !(1..=MAX_DOWNLOADS_LIMIT).contains(&max)) {
            problems.push(
                FieldError::new("max_downloads", "invalid", "must be 1 to {max}")
                    .with_param("max", MAX_DOWNLOADS_LIMIT),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // File chưa tải được (đang chờ quét, nhiễm, quét hỏng): link không dùng được, báo ngay.
        crate::scan::ensure_downloadable(&file)?;
        crate::takedown::ensure_not_withheld(&file)?;
        // Ảnh không bỏ được nơi chụp thì link không dùng được: báo ngay, ngoài transaction (đọc nội dung).
        self.cleaned(tenant, &file).await?;
        let raw = random_token(TOKEN_BYTES)?;
        let link = ShareLinkRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: Uuid::now_v7(),
            file_id,
            token_hash: sha256(&raw),
            created_by: principal.user_id(),
            created_at,
            expires_at,
            max_downloads: input
                .max_downloads
                .map(|max| i64::try_from(max).map_err(Error::internal))
                .transpose()?,
            downloads: 0,
            last_download_at: None,
            revoked_at: None,
            revoked_by: None,
        };
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng file và kiểm lại trong transaction: một lệnh đưa vào thùng rác (thu hồi mọi link của file) chen giữa
        // thì không để lại link sống của file đã xoá.
        let locked = transaction
            .find::<FileRow>()
            .for_update()
            .filter(FileRow::ID.eq(file_id))
            .one()
            .await?
            .filter(|locked| crate::scan::ensure_downloadable(locked).is_ok());
        let Some(locked) = locked else {
            transaction.rollback().await?;
            return Err(file_not_found(file_id));
        };
        if let Err(error) = crate::takedown::ensure_not_withheld(&locked) {
            transaction.rollback().await?;
            return Err(error);
        }
        transaction.insert(link.clone()).exec().await?;
        let event = events::ShareLinkCreated(link_details(&link));
        let subject = events::file_subject(file_id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %file_id, link_id = %link.id, "share link created");
        let path = format!("/api/v1/files/shared/{}", link_token(tenant, &raw));
        let url = match self.links.public_url.base() {
            Ok(base) => format!("{base}{path}"),
            Err(_) => path,
        };
        Ok(CreatedShareLink { link, url })
    }

    /// Một trang link chia sẻ của file `file_id` (cả link đã chết), mới tạo trước (mặc định). Ai xem được file thì
    /// xem được link của nó.
    pub(crate) async fn list_share_links(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        file_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<ShareLinkRow>, Error> {
        self.get(tenant, principal, file_id).await?;
        tenant
            .db()
            .read()
            .find::<ShareLinkRow>()
            .filter(ShareLinkRow::FILE_ID.eq(file_id))
            .page(ShareLinkRow::ID, page)
            .await
    }

    /// Thu hồi link `link_id` của file `file_id`: ai xem được file (chủ file, `files.manage`) thì thu hồi được. Đã thu
    /// hồi rồi thì thôi (gọi lại an toàn).
    pub(crate) async fn revoke_share_link(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        file_id: Uuid,
        link_id: Uuid,
    ) -> Result<(), Error> {
        self.get(tenant, principal, file_id).await?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let link = transaction
            .find::<ShareLinkRow>()
            .filter(ShareLinkRow::ID.eq(link_id))
            .filter(ShareLinkRow::FILE_ID.eq(file_id))
            .one()
            .await?;
        if link.is_none() {
            transaction.rollback().await?;
            return Err(share_link_not_found());
        }
        let revoked = transaction
            .update::<ShareLinkRow>()
            .set(ShareLinkRow::REVOKED_AT, Some(Timestamp::now()))
            .set(ShareLinkRow::REVOKED_BY, Some(principal.user_id()))
            .filter(ShareLinkRow::ID.eq(link_id))
            .filter(ShareLinkRow::REVOKED_AT.is_null())
            .returning()
            .await?;
        let Some(link) = revoked.into_iter().next() else {
            transaction.rollback().await?;
            return Ok(());
        };
        let event = events::ShareLinkRevoked(link_details(&link));
        self.outbox
            .record(&transaction, tenant, actor, events::file_subject(file_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(file_id = %file_id, link_id = %link_id, "share link revoked");
        Ok(())
    }

    /// Link chia sẻ có token với phần thô `raw` (đã bỏ tiền tố khách) ở khách `tenant`, còn dùng được hay không; `None`:
    /// khách này không có link đó. Bên gọi
    /// kiểm "khách chỉ đọc" SAU bước này: token bịa không dò được khách nào đang chỉ đọc.
    pub(crate) async fn shared_link(
        &self,
        tenant: &TenantContext,
        raw: &str,
    ) -> Result<Option<ShareLinkRow>, Error> {
        let read = tenant.db().read_latest();
        read.find::<ShareLinkRow>().filter(ShareLinkRow::TOKEN_HASH.eq(sha256(raw))).one().await
    }

    /// Tải bằng link chia sẻ `link` ([`shared_link`](Self::shared_link)). `range.head`: request `HEAD` — chỉ header,
    /// không tính lượt, không mở nội dung.
    pub(crate) async fn download_shared(
        &self,
        tenant: &TenantContext,
        link: ShareLinkRow,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<SharedDownload, Error> {
        let at = Timestamp::now();
        usable(&link, at)?;
        // File còn sống (không trong thùng rác) và tải được: kiểm lại dù việc xoá / cách ly đã thu hồi link.
        let file = tenant
            .db()
            .read_latest()
            .find::<FileRow>()
            .filter(FileRow::ID.eq(link.file_id))
            .one()
            .await?
            // Bị giữ lại vì bản ghi đang ẩn (`takedown.rs`): link chưa bị thu hồi, chạy lại khi bản ghi mở lại.
            .filter(|file| file.withheld_at.is_none())
            .ok_or_else(share_link_not_found)?;
        crate::scan::ensure_downloadable(&file)?;
        // Link giới hạn lượt: mỗi request là một lượt cả file (không để tải hết file bằng nhiều đoạn mà chỉ tính một).
        let ranges = link.max_downloads.is_none();
        let head = range.head;
        let whole = RangeRequest { head, ..RangeRequest::default() };
        let range = if ranges { range } else { &whole };
        let prepared = self.prepare(tenant, file, None, Copy::Cleaned, range, unchanged).await?;
        let Some(prepared) = prepared else {
            // 304: không gửi nội dung, không tính lượt.
            return Ok(SharedDownload { download: None, ranges });
        };
        // `HEAD` và 416 không gửi nội dung: không tính lượt.
        if head || prepared.wanted == crate::range::Wanted::Unsatisfiable {
            return Ok(SharedDownload { download: Some(prepared), ranges });
        }
        // Mở nội dung trước, tính lượt sau: mở lỗi (nội dung mất, nơi lưu hỏng) thì không mất lượt. Mở xong mà hết
        // lượt (request khác vừa dùng lượt cuối) thì bỏ luồng vừa mở; lệnh cập nhật có điều kiện `downloads < max`
        // vẫn là chỗ duy nhất quyết định lượt, nên giới hạn đúng dưới tải đồng thời.
        let download = self.open(tenant, prepared).await?;
        // Link không hạn, không giới hạn lượt (ảnh đại diện, ảnh sản phẩm nhúng trên trang công khai): không ghi gì mỗi
        // lượt xem — không thì mỗi lần tải lại trang là một transaction ghi trên cùng một dòng và một event audit, ai
        // cũng làm đầy audit log được. Tạo / thu hồi vẫn ghi event; `downloads` của link này không đếm.
        if !(is_permanent(&link) && link.max_downloads.is_none()) {
            self.count_download(tenant, &link, at).await?;
        }
        Ok(SharedDownload { download: Some(download), ranges })
    }

    /// Ghi một lượt tải của `link` (nếu link còn dùng được ngay lúc ghi) cùng event audit.
    async fn count_download(
        &self,
        tenant: &TenantContext,
        link: &ShareLinkRow,
        at: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<ShareLinkRow>()
            .set_expr(ShareLinkRow::DOWNLOADS, ShareLinkRow::DOWNLOADS.expr() + Expr::value(1))
            .set(ShareLinkRow::LAST_DOWNLOAD_AT, Some(at))
            .filter(ShareLinkRow::ID.eq(link.id))
            .filter(ShareLinkRow::REVOKED_AT.is_null())
            .filter(ShareLinkRow::EXPIRES_AT.gt(at));
        if let Some(max) = link.max_downloads {
            update = update.filter(ShareLinkRow::DOWNLOADS.lt(max));
        }
        let Some(counted) = update.returning().await?.into_iter().next() else {
            // Một request khác vừa dùng lượt cuối, hay link vừa bị thu hồi: đọc lại để báo đúng lý do.
            transaction.rollback().await?;
            let latest = tenant
                .db()
                .read_latest()
                .find::<ShareLinkRow>()
                .filter(ShareLinkRow::ID.eq(link.id))
                .one()
                .await?
                .ok_or_else(share_link_not_found)?;
            usable(&latest, at)?;
            return Err(share_link_used_up());
        };
        let event = events::ShareLinkDownloaded(link_details(&counted));
        let subject = events::file_subject(link.file_id);
        self.outbox.record(&transaction, tenant, Actor::public(), subject, &event).await?;
        transaction.commit().await
    }

    /// Đóng mọi đường công khai của file `file_id` (người làm là hệ thống), trong `transaction` đưa file vào thùng rác
    /// hay cách ly nó: thu hồi link chia sẻ còn sống và thôi công khai ([`close_public_access`]).
    pub(crate) async fn close_public_access_of(
        &self,
        transaction: &TenantTx,
        file_id: Uuid,
    ) -> Result<(), Error> {
        close_public_access(transaction, file_id).await
    }
}

/// Đóng mọi đường công khai của file `file_id` (người làm là hệ thống), trong `transaction`: thu hồi link chia sẻ còn
/// sống và xoá dấu công khai (`published_at`). Khôi phục file từ thùng rác không mở lại đường nào. Không ghi event
/// riêng: event của việc gây ra (xoá, cách ly) đã ghi.
pub(crate) async fn close_public_access(
    transaction: &TenantTx,
    file_id: Uuid,
) -> Result<(), Error> {
    transaction
        .update::<ShareLinkRow>()
        .set(ShareLinkRow::REVOKED_AT, Some(Timestamp::now()))
        .filter(ShareLinkRow::FILE_ID.eq(file_id))
        .filter(ShareLinkRow::REVOKED_AT.is_null())
        .exec()
        .await?;
    // `with_deleted`: lệnh gọi có thể vừa đưa dòng vào thùng rác trong cùng transaction.
    transaction
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::PUBLISHED_AT, None)
        .set(FileRow::UPDATED_AT, Timestamp::now())
        .filter(FileRow::ID.eq(file_id))
        .filter(FileRow::PUBLISHED_AT.is_not_null())
        .exec()
        .await?;
    Ok(())
}

/// Link `link` còn dùng được lúc `at` không; không thì lỗi nói rõ vì sao.
fn usable(link: &ShareLinkRow, at: Timestamp) -> Result<(), Error> {
    if link.revoked_at.is_some() {
        return Err(Error::new(
            ErrorKind::Gone,
            "files.share_link_revoked",
            "This share link was revoked; ask whoever shared it for a new one.",
        ));
    }
    if link.expires_at <= at {
        return Err(Error::new(
            ErrorKind::Gone,
            "files.share_link_expired",
            "This share link has expired; ask whoever shared it for a new one.",
        ));
    }
    if link.max_downloads.is_some_and(|max| link.downloads >= max) {
        return Err(share_link_used_up());
    }
    Ok(())
}

fn share_link_used_up() -> Error {
    Error::new(
        ErrorKind::Gone,
        "files.share_link_used_up",
        "This share link has been used as many times as it allows; ask whoever shared it for a new one.",
    )
}

/// Token sai, của khách khác, hay link / file không còn: cùng một câu trả lời.
pub(crate) fn share_link_not_found() -> Error {
    Error::not_found("files.share_link_not_found", "This share link does not exist.")
}

pub(crate) fn link_details(link: &ShareLinkRow) -> events::ShareLinkSnapshot {
    events::ShareLinkSnapshot {
        link_id: link.id,
        file_id: link.file_id,
        created_by: link.created_by,
        expires_at: (!is_permanent(link)).then_some(link.expires_at),
        max_downloads: link.max_downloads,
        downloads: link.downloads,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod permanent_tests;

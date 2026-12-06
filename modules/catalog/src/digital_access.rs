//! Hàng số — phần người mua và người quản lý dùng quyền tải: trừ lượt, ký và phục vụ địa chỉ file,
//! quyền của người mua đang đăng nhập, xem / thu hồi / cấp lại token theo đơn. Phần gắn file và
//! phát / thu hồi theo event ở `digital.rs`.

use autoxide_kernel::time::Duration;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Bounds, Executor, Handle, InTenant, Queries as _};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::Storage as _;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

use crate::digital::{FileLink, GrantView, ServedFile, download_not_found, limit_reached};
use crate::entity::digital_asset::DigitalAssetRow;
use crate::entity::download_grant::DownloadGrantRow;
use crate::permissions::DOWNLOADS_MANAGE;
use crate::service::{CatalogService, now, readable};

type HmacSha256 = Hmac<Sha256>;

/// Nhãn dẫn khoá ký địa chỉ file (theo khách).
const LINK_PURPOSE: &str = "autoxide/catalog/download-link/v1";

impl CatalogService {
    /// Dùng một lượt của token `token` (không cần đăng nhập).
    pub(crate) async fn use_token(
        &self,
        tenant: &TenantContext,
        token: &str,
    ) -> Result<FileLink, Error> {
        let hash = autoxide_kernel::secret::sha256(token);
        let grant = tenant
            .db()
            .read()
            .find::<DownloadGrantRow>()
            .filter(DownloadGrantRow::TOKEN_HASH.eq(hash))
            .one()
            .await?
            .ok_or_else(download_not_found)?;
        self.spend(tenant, grant).await
    }

    /// Dùng một lượt của quyền `grant_id` của người mua đang đăng nhập.
    pub(crate) async fn use_own_grant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        grant_id: Uuid,
    ) -> Result<FileLink, Error> {
        let user = principal.user_id();
        let grant = tenant
            .db()
            .read()
            .find::<DownloadGrantRow>()
            .filter(DownloadGrantRow::ID.eq(grant_id))
            .filter(DownloadGrantRow::BUYER_ID.eq(Some(user)))
            .one()
            .await?
            .ok_or_else(download_not_found)?;
        self.spend(tenant, grant).await
    }

    /// Trừ một lượt (một câu `UPDATE` có điều kiện) rồi ký địa chỉ file.
    async fn spend(
        &self,
        tenant: &TenantContext,
        grant: DownloadGrantRow,
    ) -> Result<FileLink, Error> {
        // Một câu `UPDATE` có điều kiện (không đọc trước): request đồng thời không trừ quá số lượt.
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<DownloadGrantRow>()
            .adjust(DownloadGrantRow::REMAINING, -1, Bounds::NON_NEGATIVE)
            .filter(DownloadGrantRow::ID.eq(grant.id))
            .filter(DownloadGrantRow::REVOKED_AT.is_null())
            .filter(DownloadGrantRow::EXPIRES_AT.gt(now()))
            .exec()
            .await?;
        let current = transaction
            .find::<DownloadGrantRow>()
            .filter(DownloadGrantRow::ID.eq(grant.id))
            .one()
            .await?
            .ok_or_else(download_not_found)?;
        let asset = transaction
            .find::<DigitalAssetRow>()
            .filter(DigitalAssetRow::ID.eq(current.asset_id))
            .one()
            .await?;
        transaction.commit().await?;
        if changed == 0 {
            let alive = current.revoked_at.is_none() && current.expires_at > now();
            return Err(if alive && current.remaining == 0 {
                limit_reached()
            } else {
                download_not_found()
            });
        }
        let asset = asset.ok_or_else(download_not_found)?;
        let expires_at = now() + Duration::from_secs(self.config.download_link_seconds);
        let signature =
            self.link_signature(tenant, current.id, expires_at.as_unix_seconds()).await?;
        let url = format!(
            "{}/catalog/public/downloads/{}/file?exp={}&sig={signature}",
            autoxide_kernel::unstable::http::API_PREFIX,
            current.id,
            expires_at.as_unix_seconds(),
        );
        metrics::counter!("catalog_downloads_total").increment(1);
        Ok(FileLink { url, expires_at, remaining: current.remaining, file_name: asset.file_name })
    }

    async fn link_mac(
        &self,
        tenant: &TenantContext,
        grant_id: Uuid,
        expires: i64,
    ) -> Result<HmacSha256, Error> {
        let key = self.secrets.derive_for(tenant.id(), LINK_PURPOSE).await?;
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&key)
            .map_err(|error| Error::internal(format!("hmac: {error}")))?;
        mac.update(grant_id.as_bytes());
        mac.update(&expires.to_be_bytes());
        Ok(mac)
    }

    async fn link_signature(
        &self,
        tenant: &TenantContext,
        grant_id: Uuid,
        expires: i64,
    ) -> Result<String, Error> {
        let mac = self.link_mac(tenant, grant_id, expires).await?;
        Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    }

    /// File của địa chỉ ký (`exp`, `sig`) cho quyền `grant_id`; không trừ lượt. `range`: header
    /// `Range` thô nếu có. Chữ ký sai, hết hạn, quyền đã thu hồi: `catalog.download_not_found`.
    pub(crate) async fn signed_file(
        &self,
        tenant: &TenantContext,
        grant_id: Uuid,
        expires: i64,
        signature: &str,
        range: Option<&str>,
    ) -> Result<ServedFile, Error> {
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| download_not_found())?;
        // `verify_slice` so sánh trong thời gian không đổi: không lộ dần chữ ký đúng.
        self.link_mac(tenant, grant_id, expires)
            .await?
            .verify_slice(&signature)
            .map_err(|_| download_not_found())?;
        if expires < now().as_unix_seconds() {
            return Err(download_not_found());
        }
        let db = tenant.db();
        let read = db.read();
        let grant = read
            .find::<DownloadGrantRow>()
            .filter(DownloadGrantRow::ID.eq(grant_id))
            .one()
            .await?
            .filter(|grant| grant.revoked_at.is_none())
            .ok_or_else(download_not_found)?;
        let asset = read
            .find::<DigitalAssetRow>()
            .filter(DigitalAssetRow::ID.eq(grant.asset_id))
            .one()
            .await?
            .ok_or_else(download_not_found)?;
        let size = u64::try_from(asset.size).unwrap_or_default();
        let range = match range.map(|raw| parse_range(raw, size)) {
            Some(RangeAsk::Unsatisfiable) => return Err(range_not_satisfiable(size)),
            Some(RangeAsk::Part(range)) => Some(range),
            Some(RangeAsk::Ignore) | None => None,
        };
        let store = self.digital_store(tenant)?;
        let file = match &range {
            Some(range) => store.get_range(&asset.storage_key, range.clone()).await?,
            None => store.get(&asset.storage_key).await?,
        }
        .ok_or_else(|| {
            Error::internal(format!("the copy of digital file {} is missing", asset.id))
        })?;
        Ok(ServedFile { asset, range, file })
    }

    /// Một trang quyền tải của người mua đang đăng nhập, mới trước.
    pub(crate) async fn own_grants(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<GrantView>, Error> {
        let user = principal.user_id();
        let page = tenant
            .db()
            .read()
            .find::<DownloadGrantRow>()
            .filter(DownloadGrantRow::BUYER_ID.eq(Some(user)))
            .page(DownloadGrantRow::ID, page)
            .await?;
        let names = self.file_names(tenant, page.data.iter().map(|grant| grant.asset_id)).await?;
        Ok(page.map(|grant| {
            let file_name = names.get(&grant.asset_id).cloned().unwrap_or_default();
            GrantView { grant, file_name, token: None }
        }))
    }

    async fn file_names(
        &self,
        tenant: &TenantContext,
        ids: impl Iterator<Item = Uuid>,
    ) -> Result<HashMap<Uuid, String>, Error> {
        let ids: HashSet<Uuid> = ids.collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        Ok(tenant
            .db()
            .read()
            .find::<DigitalAssetRow>()
            .filter(DigitalAssetRow::ID.is_in(ids))
            .select((DigitalAssetRow::ID, DigitalAssetRow::FILE_NAME))
            .all()
            .await?
            .into_iter()
            .collect())
    }

    /// Quyền tải của đơn `order_id` mà người quản lý được xem (`catalog.downloads.manage` phủ nút
    /// sở hữu sản phẩm). Không thấy quyền nào: `catalog.download_not_found`.
    async fn managed_grants(
        &self,
        connection: &(impl Handle<Access = InTenant> + Executor),
        principal: &Principal,
        order_id: Uuid,
    ) -> Result<Vec<DownloadGrantRow>, Error> {
        principal.require(&DOWNLOADS_MANAGE)?;
        let all = connection
            .find::<DownloadGrantRow>()
            .filter(DownloadGrantRow::ORDER_ID.eq(order_id))
            .order_asc(DownloadGrantRow::ID)
            .all()
            .await?;
        let mut visible = Vec::new();
        for grant in all {
            let allowed = readable(principal, connection, &DOWNLOADS_MANAGE, grant.org_id, || {
                download_not_found()
            })
            .await;
            match allowed {
                Ok(()) => visible.push(grant),
                Err(error) if error.code() == "catalog.download_not_found" => {}
                Err(error) => return Err(error),
            }
        }
        if visible.is_empty() { Err(download_not_found()) } else { Ok(visible) }
    }

    /// Quyền tải của đơn cho người quản lý.
    pub(crate) async fn order_grants(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        order_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<GrantView>, Error> {
        let grants = self.managed_grants(&tenant.db().read(), principal, order_id).await?;
        // Một trang (`page_of`): quyền tải của MỘT đơn — bị chặn theo cấu trúc (số dòng của đơn × số file của biến
        // thể), và quyền xem từng quyền tải kiểm trong code theo nút sở hữu. Khoá là id (UUIDv7: thứ tự tạo).
        let grants = page_of(grants, |grant| grant.id.to_string(), page)?;
        let names = self.file_names(tenant, grants.data.iter().map(|grant| grant.asset_id)).await?;
        Ok(grants.map(|grant| {
            let file_name = names.get(&grant.asset_id).cloned().unwrap_or_default();
            GrantView { grant, file_name, token: None }
        }))
    }

    /// Người quản lý thu hồi các quyền tải của đơn mà họ quản lý. Trả số quyền vừa thu hồi.
    pub(crate) async fn revoke_order_grants(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        order_id: Uuid,
    ) -> Result<u64, Error> {
        let ids = self.managed_grants(&tenant.db().read(), principal, order_id).await?;
        let ids = ids.into_iter().map(|grant| grant.id).collect();
        self.revoke_downloads(tenant, Actor::from(principal), order_id, Some(ids), "staff").await
    }

    /// Người quản lý cấp token mới cho các quyền tải còn dùng được của đơn (vd gửi lại link cho
    /// người mua không có tài khoản). Token cũ hết dùng; lượt còn lại và hạn giữ nguyên.
    pub(crate) async fn reissue_order_grants(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        order_id: Uuid,
    ) -> Result<Vec<GrantView>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let grants = self.managed_grants(&transaction, principal, order_id).await?;
        let mut views = Vec::new();
        for grant in grants {
            if grant.revoked_at.is_some() || grant.expires_at <= now() {
                continue;
            }
            let token = autoxide_kernel::secret::random_token(32)?;
            let mut grant = grant;
            grant.token_hash = autoxide_kernel::secret::sha256(&token);
            transaction
                .update::<DownloadGrantRow>()
                .set(DownloadGrantRow::TOKEN_HASH, grant.token_hash.clone())
                .filter(DownloadGrantRow::ID.eq(grant.id))
                .exec()
                .await?;
            views.push(GrantView { grant, file_name: String::new(), token: Some(token) });
        }
        transaction.commit().await?;
        let names = self.file_names(tenant, views.iter().map(|view| view.grant.asset_id)).await?;
        for view in &mut views {
            view.file_name = names.get(&view.grant.asset_id).cloned().unwrap_or_default();
        }
        tracing::info!(order_id = %order_id, count = views.len(), "download tokens reissued");
        Ok(views)
    }
}

/// Header `Range` đã đọc.
#[derive(Debug, PartialEq, Eq)]
enum RangeAsk {
    /// Một đoạn hợp lệ (`start..end`, không gồm `end`).
    Part(Range<u64>),
    /// Cú pháp không hiểu hay nhiều đoạn: bỏ qua, gửi cả file (RFC 9110 cho phép).
    Ignore,
    /// Đoạn nằm ngoài file: 416.
    Unsatisfiable,
}

/// Đọc `bytes=a-b`, `bytes=a-`, `bytes=-n` (một đoạn) cho file `size` byte.
fn parse_range(raw: &str, size: u64) -> RangeAsk {
    let Some(spec) = raw.trim().strip_prefix("bytes=") else { return RangeAsk::Ignore };
    if spec.contains(',') {
        return RangeAsk::Ignore;
    }
    let Some((first, last)) = spec.trim().split_once('-') else { return RangeAsk::Ignore };
    let number = |text: &str| text.trim().parse::<u64>().ok();
    let range = match (first.trim().is_empty(), last.trim().is_empty()) {
        // `bytes=-n`: n byte cuối.
        (true, false) => match number(last) {
            Some(0) | None => return RangeAsk::Unsatisfiable,
            Some(suffix) => size.saturating_sub(suffix)..size,
        },
        (false, true) => match number(first) {
            Some(start) => start..size,
            None => return RangeAsk::Ignore,
        },
        (false, false) => match (number(first), number(last)) {
            (Some(start), Some(end)) if start <= end => start..end.saturating_add(1).min(size),
            _ => return RangeAsk::Ignore,
        },
        (true, true) => return RangeAsk::Ignore,
    };
    if range.start >= range.end { RangeAsk::Unsatisfiable } else { RangeAsk::Part(range) }
}

pub(crate) fn range_not_satisfiable(size: u64) -> Error {
    Error::new(
        ErrorKind::RangeNotSatisfiable,
        "catalog.range_not_satisfiable",
        "The requested range is outside the file ({size} bytes).",
    )
    .with_param("size", size)
}

#[cfg(test)]
mod tests {
    use super::{RangeAsk, parse_range};

    #[test]
    fn doc_header_range() {
        assert_eq!(parse_range("bytes=0-9", 100), RangeAsk::Part(0..10));
        assert_eq!(parse_range("bytes=90-", 100), RangeAsk::Part(90..100));
        assert_eq!(parse_range("bytes=-10", 100), RangeAsk::Part(90..100));
        assert_eq!(parse_range("bytes=95-200", 100), RangeAsk::Part(95..100));
        assert_eq!(parse_range("bytes=100-", 100), RangeAsk::Unsatisfiable);
        assert_eq!(parse_range("bytes=0-1,5-6", 100), RangeAsk::Ignore);
        assert_eq!(parse_range("items=0-1", 100), RangeAsk::Ignore);
    }
}

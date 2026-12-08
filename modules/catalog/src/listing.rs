//! Cổng mở bán của sản phẩm (tách từ `products.rs`): điều kiện mở bán của module khác, định danh người bán trên sàn.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use crate::entity::product::ProductRow;
use crate::errors;
use crate::permissions::PRODUCTS_READ;
use crate::products::parse_kind;
use crate::service::{CatalogService, readable};

impl CatalogService {
    /// Hỏi điều kiện mở bán đã cắm (nếu có); từ chối → 422 với mã của module cắm vào. Trên sàn, hỏi thêm
    /// định danh người bán ([`Self::check_seller_identity`]).
    pub(crate) async fn check_listing_gate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        // Mô hình kinh doanh đọc trước (cài đặt có bộ nhớ đệm): khách không phải sàn và không có điều kiện
        // mở bán cắm vào thì không đọc sản phẩm.
        let marketplace = self.is_marketplace(tenant).await?;
        let gate = self.listing_gate.get()?;
        if !marketplace && gate.is_none() {
            return Ok(());
        }
        // Quyết định mở bán (dẫn tới lần ghi) đọc bản vừa commit: sản phẩm vừa tạo / sửa có thể chưa tới bản sao đọc.
        // Kiểm quyền đọc ở nút của sản phẩm như `get_product` (ngoài phạm vi: như không có) trước khi nạp chi tiết.
        let row = tenant
            .db()
            .read_latest()
            .find::<ProductRow>()
            .filter(ProductRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::product_not_found(id))?;
        let read = tenant.db().read();
        readable(principal, &read, &PRODUCTS_READ, row.org_id, || errors::product_not_found(id))
            .await?;
        let detail = self.detail_latest(tenant, row).await?;
        let owner = OrgId::from_uuid(detail.product.org_id);
        if marketplace {
            self.check_seller_identity(tenant, owner).await?;
        }
        let Some(gate) = gate else { return Ok(()) };
        let candidate = crate::api::ListingCandidate::new(
            id,
            owner,
            detail.category_ids.clone(),
            parse_kind(&detail.product.kind),
        );
        match gate.can_publish(tenant, &candidate).await? {
            crate::api::ListingDecision::Allow => Ok(()),
            crate::api::ListingDecision::Deny { code, message } => {
                Err(errors::listing_denied(&code, &message))
            }
        }
    }

    /// Khách là sàn (`kernel.business_model = marketplace`)?
    pub(crate) async fn is_marketplace(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let Some(settings) = &self.settings else { return Ok(false) };
        let model =
            settings.get(tenant, &autoxide_kernel::unstable::tenancy::BUSINESS_MODEL).await?;
        Ok(model.is_some_and(|value| value.as_str().trim() == "marketplace"))
    }

    /// Sàn: sản phẩm của người bán (nút không phải gốc của khách) chỉ mở bán khi người bán đã định danh —
    /// Luật TMĐT 122/2025/QH15, NĐ 248/2026/NĐ-CP Điều 18 (chủ nền tảng trung gian xác thực danh tính người
    /// bán; áp dụng 01/01/2027, cần đối chiếu văn bản gốc). Có cần hay không do quy tắc
    /// `kyc.required_activities` của `compliance` (dữ liệu có ngày hiệu lực) quyết; thiếu thì
    /// `compliance.kyc_required` (403).
    ///
    /// Người bán là nút sở hữu hay một nút tổ tiên của nó dưới gốc (sàn → người bán → kho / cửa
    /// hàng): một nút trong chuỗi đã định danh là đủ. Không có `KycGate` (module `compliance` bị tắt, vd
    /// `AUTOXIDE_MODULES=official,-compliance`): không kiểm được nên từ chối
    /// (`catalog.seller_verification_unavailable`) — hướng an toàn theo luật số hai.
    pub(crate) async fn check_seller_identity(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<(), Error> {
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        if org == root {
            return Ok(());
        }
        let Some(kyc) = &self.kyc else {
            return Err(errors::seller_verification_unavailable());
        };
        // Chuỗi nút của kernel (nút, rồi các nút trên nó, gốc cuối) đọc qua `Site` — lớp có lọc theo khách. Lỗi
        // (database, nút không có trong cây) trả ra cho người gọi: không đọc được chuỗi thì không biết người bán
        // nào đã định danh, không được đoán.
        let chain =
            autoxide_kernel::unstable::tenancy::Site::of(tenant, org).await?.lineage().to_vec();
        let mut refused = None;
        for node in chain.into_iter().filter(|node| *node != root) {
            let seller = autoxide_compliance::api::Subject::Org(node);
            let sell = autoxide_compliance::api::Activity::Sell;
            match kyc.require_verified(tenant.id(), seller, sell).await {
                Ok(()) => return Ok(()),
                // Lỗi của nút gần nhất (chính nút sở hữu) là lỗi báo cho người gọi.
                Err(error) if error.code() == "compliance.kyc_required" => {
                    refused.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        refused.map_or(Ok(()), Err)
    }
}

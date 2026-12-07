//! `readiness` của sản phẩm: cột dẫn xuất cho biết sản phẩm đã mở bán được chưa.
//!
//! - `restricted`: một danh mục của sản phẩm (hay tổ tiên) gắn quy tắc hàng **cấm** đang hiệu lực;
//! - `missing_attributes`: thiếu giá trị của thuộc tính bắt buộc đang hiệu lực hôm nay (của danh
//!   mục sản phẩm, hay của tổ tiên khi `applies_to_descendants`);
//! - `missing_documents`: hàng **có điều kiện** chưa đủ giấy tờ còn hạn;
//! - `ready`: còn lại.
//!
//! Tính lại khi sản phẩm, danh mục của nó (kể cả dời danh mục), thuộc tính bắt buộc của danh mục, quy tắc hàng có
//! điều kiện hay giấy tờ đổi, và bằng job đầu mỗi ngày Việt Nam cho thứ đổi theo ngày (giấy tờ hết hạn, quy tắc /
//! thuộc tính tới hay hết ngày hiệu lực). Mở bán tính lại tại chỗ để báo đúng thứ còn thiếu. Ngày so là ngày Việt
//! Nam (`legal_day`).

use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use std::collections::BTreeSet;

use autoxide_kernel::db::{ControlPlane, Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::ProductStatus;
use crate::products::{snapshot, status_str};
use crate::service::{CatalogService, now};

use crate::entity::attribute::AttributeRow;
use crate::entity::category_attribute::CategoryAttributeRow;
use crate::entity::category_path::CategoryPathRow;
use crate::entity::category_restriction::CategoryRestrictionRow;
use crate::entity::product::ProductRow;
use crate::entity::product_attribute::ProductAttributeRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::product_document::ProductDocumentRow;
use crate::entity::restriction_rule::RestrictionRuleRow;

pub(crate) const READY: &str = "ready";
pub(crate) const MISSING_ATTRIBUTES: &str = "missing_attributes";
pub(crate) const MISSING_DOCUMENTS: &str = "missing_documents";
pub(crate) const RESTRICTED: &str = "restricted";

/// Mọi giá trị của `readiness`, cho bộ lọc và số liệu.
pub(crate) const ALL: [&str; 4] = [READY, MISSING_ATTRIBUTES, MISSING_DOCUMENTS, RESTRICTED];

/// Kết quả tính: giá trị cột và chi tiết để báo lỗi khi mở bán.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Readiness {
    /// Mã quy tắc hàng cấm khớp.
    pub prohibited: Vec<String>,
    /// Mã thuộc tính bắt buộc còn thiếu.
    pub missing_attributes: Vec<String>,
    /// Loại giấy tờ còn thiếu hay hết hạn.
    pub missing_documents: Vec<String>,
}

impl Readiness {
    pub(crate) fn value(&self) -> &'static str {
        if !self.prohibited.is_empty() {
            RESTRICTED
        } else if !self.missing_attributes.is_empty() {
            MISSING_ATTRIBUTES
        } else if !self.missing_documents.is_empty() {
            MISSING_DOCUMENTS
        } else {
            READY
        }
    }

    /// Lỗi khi mở bán sản phẩm chưa sẵn sàng; `Ok` khi `ready`.
    pub(crate) fn require(&self) -> Result<(), Error> {
        if !self.prohibited.is_empty() {
            return Err(Error::conflict(
                "catalog.prohibited_goods",
                "The product belongs to a category of prohibited goods ({rule}) and cannot be sold.",
            )
            .with_param("rule", self.prohibited.join(", ")));
        }
        if !self.missing_attributes.is_empty() {
            return Err(Error::new(
                ErrorKind::Validation,
                "catalog.required_attributes_missing",
                "Required attributes of the product's categories are missing: {attributes}.",
            )
            .with_param("attributes", self.missing_attributes.join(", ")));
        }
        if !self.missing_documents.is_empty() {
            return Err(Error::conflict(
                "catalog.documents_required",
                "This restricted product needs valid documents: {documents}.",
            )
            .with_param("documents", self.missing_documents.join(", ")));
        }
        Ok(())
    }
}

/// Tính `readiness` của sản phẩm `product` vào ngày `today`.
pub(crate) async fn compute(
    connection: &impl Handle<Access = InTenant>,
    control: &ControlPlane,
    product: &ProductRow,
    today: Date,
) -> Result<Readiness, Error> {
    let own: Vec<Uuid> = connection
        .find::<ProductCategoryRow>()
        .filter(ProductCategoryRow::PRODUCT_ID.eq(product.id))
        .select((ProductCategoryRow::CATEGORY_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    let paths = connection
        .find::<CategoryPathRow>()
        .filter(CategoryPathRow::DESCENDANT_ID.is_in(own.clone()))
        .all()
        .await?;
    // Danh mục của sản phẩm và mọi tổ tiên; `depth` 0 là chính danh mục của sản phẩm.
    let all: BTreeSet<Uuid> = paths.iter().map(|path| path.ancestor_id).collect();
    let mut out = Readiness::default();

    // Thuộc tính bắt buộc.
    let rules = connection
        .find::<CategoryAttributeRow>()
        .filter(CategoryAttributeRow::CATEGORY_ID.is_in(all.iter().copied()))
        .filter(CategoryAttributeRow::REQUIRED.eq(true))
        .all()
        .await?;
    let required: BTreeSet<Uuid> = rules
        .iter()
        .filter(|rule| {
            rule.effective_from <= today && rule.effective_to.is_none_or(|to| to > today)
        })
        .filter(|rule| {
            paths.iter().any(|path| {
                path.ancestor_id == rule.category_id
                    && (path.depth == 0 || rule.applies_to_descendants)
            })
        })
        .map(|rule| rule.attribute_id)
        .collect();
    if !required.is_empty() {
        let present: BTreeSet<Uuid> = connection
            .find::<ProductAttributeRow>()
            .filter(ProductAttributeRow::PRODUCT_ID.eq(product.id))
            .select((ProductAttributeRow::ATTRIBUTE_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let missing: Vec<Uuid> = required.difference(&present).copied().collect();
        if !missing.is_empty() {
            out.missing_attributes = connection
                .find::<AttributeRow>()
                .filter(AttributeRow::ID.is_in(missing))
                .select((AttributeRow::CODE,))
                .all()
                .await?
                .into_iter()
                .map(|(code,)| code)
                .collect();
            out.missing_attributes.sort();
        }
    }

    // Hàng cấm / có điều kiện (quy tắc là dữ liệu dùng chung ở database điều khiển).
    let codes: Vec<String> = connection
        .find::<CategoryRestrictionRow>()
        .filter(CategoryRestrictionRow::CATEGORY_ID.is_in(all.iter().copied()))
        .select((CategoryRestrictionRow::RULE_CODE,))
        .all()
        .await?
        .into_iter()
        .map(|(code,)| code)
        .collect();
    if !codes.is_empty() {
        let rules = control
            .read()
            .find::<RestrictionRuleRow>()
            .filter(RestrictionRuleRow::CODE.is_in(codes))
            .filter(RestrictionRuleRow::EFFECTIVE_FROM.lte(today))
            .all()
            .await?
            .into_iter()
            .filter(|rule| rule.effective_to.is_none_or(|to| to > today));
        let mut needed = BTreeSet::new();
        for rule in rules {
            if rule.level == "prohibited" {
                out.prohibited.push(rule.code.clone());
            } else {
                let documents: Vec<String> =
                    serde_json::from_str(&rule.required_documents).unwrap_or_default();
                needed.extend(documents);
            }
        }
        out.prohibited.sort();
        out.prohibited.dedup();
        if !needed.is_empty() {
            let valid: BTreeSet<String> = connection
                .find::<ProductDocumentRow>()
                .filter(ProductDocumentRow::PRODUCT_ID.eq(product.id))
                .all()
                .await?
                .into_iter()
                .filter(|document| document.expires_on.is_none_or(|day| day >= today))
                .map(|document| document.document_type)
                .collect();
            out.missing_documents = needed.difference(&valid).cloned().collect();
        }
    }
    Ok(out)
}

pub(crate) fn today() -> Date {
    legal_day(Timestamp::now())
}

/// `at` thuộc giờ đầu tiên của ngày Việt Nam (00:00–00:59): lượt job hằng ngày làm việc ở giờ này.
pub(crate) fn starts_legal_day(at: Timestamp) -> bool {
    at.to_local(&legal_zone()).time().hour() == 0
}

/// Múi giờ của ngày luật (dữ liệu múi giờ đóng gói sẵn nên luôn có; UTC chỉ để không phải `unwrap`).
fn legal_zone() -> TimeZone {
    TimeZone::get("Asia/Ho_Chi_Minh").unwrap_or(TimeZone::UTC)
}

/// Ngày (theo lịch) của thời điểm `at` để so với ngày hiệu lực của quy tắc và hạn giấy tờ: ngày theo giờ Việt Nam
/// (gói quy tắc `vn`, giấy tờ do cơ quan Việt Nam cấp), như ngày luật của `promotions` và ngày thuế của `tax` —
/// không phải ngày UTC (trễ 7 giờ: quy tắc cấm từ 01/01 chỉ áp từ 07:00 sáng). Việt Nam không đổi giờ theo mùa.
pub(crate) fn legal_day(at: Timestamp) -> Date {
    at.date_in(&legal_zone())
}

impl CatalogService {
    /// Tính lại và ghi `readiness` của các sản phẩm `ids` (bỏ ID không có). Sản phẩm đang bán (`active`) mà không còn
    /// `ready` (danh mục vừa gắn quy tắc hàng cấm, thuộc tính bắt buộc mới, giấy tờ bị gỡ hay hết hạn) thì hệ thống
    /// dừng bán (`inactive`) trong cùng transaction, phát `catalog.product_status_changed` với tác nhân hệ thống.
    pub(crate) async fn refresh_readiness(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        // Khoá các sản phẩm (theo id, cùng thứ tự với storefront và sửa sản phẩm): quyết định "dừng bán" đọc trạng
        // thái mới nhất — không ghi `inactive` đè lên trạng thái người dùng vừa đặt (lưu trữ), không bỏ sót sản phẩm
        // vừa mở bán trên Postgres READ COMMITTED.
        let rows = transaction
            .find::<ProductRow>()
            .for_update()
            .filter(ProductRow::ID.is_in(ids.iter().copied()))
            .order_asc(ProductRow::ID)
            .all()
            .await?;
        let inactive = status_str(ProductStatus::Inactive);
        let mut stopped = Vec::new();
        for row in rows {
            let computed = compute(transaction, &self.control, &row, today()).await?;
            let value = computed.value();
            // "Chỉ hàng `ready` được bán" phải đúng cả SAU khi mở bán: cổng mở bán chỉ kiểm lúc chuyển sang `active`,
            // còn website, đơn hàng, kho đọc `status`. Dừng bán ở đây thì mọi nơi đó cùng thấy, không phải sửa từng
            // module. Không tự bật lại khi đạt lại: người bán mở bán lại (cổng mở bán kiểm lại tại chỗ).
            let stop = row.status == "active" && value != READY;
            if row.readiness == value && !stop {
                continue;
            }
            let mut update = transaction
                .update::<ProductRow>()
                .set(ProductRow::READINESS, value.to_owned())
                .filter(ProductRow::ID.eq(row.id));
            let mut after = row.clone();
            after.readiness = value.to_owned();
            if stop {
                after.status = inactive.to_owned();
                after.updated_at = now();
                update = update
                    .set(ProductRow::STATUS, after.status.clone())
                    .set(ProductRow::UPDATED_AT, after.updated_at);
            }
            update.exec().await?;
            if stop {
                let event = crate::events::ProductStatusChanged(Change::updated(
                    snapshot(&row),
                    snapshot(&after),
                ));
                let subject = crate::events::product_subject(row.id);
                self.outbox.record(transaction, tenant, Actor::system(), subject, &event).await?;
                tracing::warn!(
                    product_id = %row.id,
                    readiness = value,
                    "catalog stopped selling a product that is no longer ready"
                );
                stopped.push(row.id);
            }
        }
        if !stopped.is_empty() {
            self.queue_products(transaction, tenant, stopped).await?;
        }
        Ok(())
    }

    /// `readiness` mới nhất của sản phẩm (để mở bán báo đúng thứ còn thiếu).
    pub(crate) async fn readiness_of(
        &self,
        connection: &impl Handle<Access = InTenant>,
        product: &ProductRow,
    ) -> Result<Readiness, Error> {
        compute(connection, &self.control, product, today()).await
    }
}

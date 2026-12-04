//! Thuộc tính của danh mục và của sản phẩm, hàng cấm / có điều kiện và giấy tờ:
//! mọi thay đổi ảnh hưởng tới `readiness` tính lại cột đó cho đúng các sản phẩm bị ảnh hưởng, trong
//! cùng transaction; job hằng ngày tính lại sản phẩm có giấy tờ (giấy tờ hết hạn theo ngày).
//!
//! Quy tắc hàng cấm / có điều kiện là dữ liệu dùng chung mọi khách (`catalog_restriction_rules`,
//! mặt điều khiển), nạp bằng `autoxide task catalog.load_restrictions` từ gói
//! `data/vn/restrictions.json` — căn cứ ghi trong từng quy tắc, cần đối chiếu văn bản gốc.

use autoxide_kernel::time::{Date, Timestamp};
use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _, TenantKey, TenantTx, count};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;
use uuid::Uuid;

use crate::attributes::{
    AttributeDetail, CategoryAttributeInput, OptionInput, attribute_not_found, parse_value,
};
use crate::entity::attribute::AttributeRow;
use crate::entity::attribute_option::AttributeOptionRow;
use crate::entity::category::CategoryRow;
use crate::entity::category_attribute::CategoryAttributeRow;
use crate::entity::category_path::CategoryPathRow;
use crate::entity::category_restriction::CategoryRestrictionRow;
use crate::entity::product::ProductRow;
use crate::entity::product_attribute::ProductAttributeRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::product_document::ProductDocumentRow;
use crate::entity::restriction_rule::RestrictionRuleRow;
use crate::errors;
use crate::permissions::{CATEGORIES_MANAGE, DOCUMENTS_MANAGE, PRODUCTS_READ, PRODUCTS_WRITE};
use crate::readiness::{self, Readiness};
use crate::service::{
    CatalogService, check_length, fail_if_any, now, readable, texts_json, writable,
};

/// Một giá trị thuộc tính gửi lên cho sản phẩm.
#[derive(Debug, Clone)]
pub(crate) struct AttributeValueInput {
    pub attribute_id: Uuid,
    /// Theo kiểu của thuộc tính: chữ, số nguyên, số thập phân viết thành chữ, `true` / `false`,
    /// ngày `YYYY-MM-DD`, mã giá trị chọn, hay danh sách mã.
    pub value: Value,
}

/// Thay đổi cho thuộc tính; trường `None` giữ nguyên, `Some(None)` xoá giá trị.
#[derive(Debug, Clone, Default)]
pub(crate) struct AttributeChanges {
    pub names: Option<BTreeMap<String, String>>,
    pub unit: Option<Option<String>>,
    pub filterable: Option<bool>,
    pub legal_basis: Option<Option<String>>,
}

/// Giấy tờ mới của hàng có điều kiện.
#[derive(Debug, Clone)]
pub(crate) struct NewDocument {
    pub document_type: String,
    pub number: String,
    pub issued_by: String,
    pub issued_on: Date,
    pub expires_on: Option<Date>,
    pub file_key: Option<String>,
}

fn today() -> Date {
    Timestamp::now().date_utc()
}

fn document_not_found(id: Uuid) -> Error {
    Error::not_found("catalog.document_not_found", "There is no document `{id}` on this product.")
        .with_param("id", id)
}

fn rule_unknown(code: &str) -> Error {
    Error::not_found(
        "catalog.restriction_rule_not_found",
        "There is no restricted-goods rule `{code}`. Load the rules with `autoxide task \
         catalog.load_restrictions` and see `GET /api/v1/catalog/restriction-rules`.",
    )
    .with_param("code", code)
}

impl CatalogService {
    /// Tính lại và ghi `readiness` của các sản phẩm `ids` (bỏ ID không có).
    pub(crate) async fn refresh_readiness(
        &self,
        transaction: &TenantTx,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        let rows = transaction
            .find::<ProductRow>()
            .filter(ProductRow::ID.is_in(ids.iter().copied()))
            .all()
            .await?;
        for row in rows {
            let computed = readiness::compute(transaction, &self.control, &row, today()).await?;
            let value = computed.value();
            if row.readiness != value {
                transaction
                    .update::<ProductRow>()
                    .set(ProductRow::READINESS, value.to_owned())
                    .filter(ProductRow::ID.eq(row.id))
                    .exec()
                    .await?;
            }
        }
        Ok(())
    }

    /// `readiness` mới nhất của sản phẩm (để mở bán báo đúng thứ còn thiếu).
    pub(crate) async fn readiness_of(
        &self,
        connection: &impl Handle<Access = InTenant>,
        product: &ProductRow,
    ) -> Result<Readiness, Error> {
        readiness::compute(connection, &self.control, product, today()).await
    }

    /// Sản phẩm thuộc danh mục `category` hay một danh mục con của nó.
    async fn products_below(
        &self,
        connection: &impl Handle<Access = InTenant>,
        category: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let below: Vec<Uuid> = connection
            .find::<CategoryPathRow>()
            .filter(CategoryPathRow::ANCESTOR_ID.eq(category))
            .select((CategoryPathRow::DESCENDANT_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let mut ids: Vec<Uuid> = connection
            .find::<ProductCategoryRow>()
            .filter(ProductCategoryRow::CATEGORY_ID.is_in(below))
            .select((ProductCategoryRow::PRODUCT_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// Thay cả tập giá trị chọn của thuộc tính `option` / `options`. Bỏ giá trị đang có sản phẩm
    /// dùng thì `catalog.attribute_option_in_use`.
    pub(crate) async fn put_attribute_options(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        options: Vec<OptionInput>,
    ) -> Result<AttributeDetail, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let mut problems = Vec::new();
        if options.len() > 500 {
            problems.push(FieldError::new("options", "length", "must have at most 500 options"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for option in &options {
            if !seen.insert(option.code.clone())
                || option.code.is_empty()
                || option.code.len() > 64
                || !option
                    .code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            {
                problems.push(FieldError::new(
                    "options",
                    "code",
                    "each option needs its own code of 1 to 64 lower-case letters, digits, `_` or `-`",
                ));
                break;
            }
            for (locale, label) in &option.labels {
                self.locale(tenant, locale).await?;
                check_length(&mut problems, "options.labels", label, 1, 100);
            }
        }
        fail_if_any(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<AttributeRow>()
            .filter(AttributeRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| attribute_not_found(id))?;
        let existing = transaction
            .find::<AttributeOptionRow>()
            .filter(AttributeOptionRow::ATTRIBUTE_ID.eq(id))
            .all()
            .await?;
        let removed: Vec<Uuid> = existing
            .iter()
            .filter(|old| !options.iter().any(|option| option.code == old.code))
            .map(|old| old.id)
            .collect();
        if !removed.is_empty() {
            let used = transaction
                .find::<ProductAttributeRow>()
                .filter(ProductAttributeRow::OPTION_ID.is_in(removed.iter().copied().map(Some)))
                .count()
                .await?;
            if used > 0 {
                return Err(Error::conflict(
                    "catalog.attribute_option_in_use",
                    "Products still use an option you removed. Change those products first.",
                ));
            }
            transaction
                .delete::<AttributeOptionRow>()
                .filter(AttributeOptionRow::ID.is_in(removed))
                .exec()
                .await?;
        }
        for (position, option) in options.iter().enumerate() {
            let position = i32::try_from(position).unwrap_or(i32::MAX);
            match existing.iter().find(|old| old.code == option.code) {
                Some(old) => {
                    transaction
                        .update::<AttributeOptionRow>()
                        .set(AttributeOptionRow::LABELS, texts_json(&option.labels))
                        .set(AttributeOptionRow::POSITION, position)
                        .filter(AttributeOptionRow::ID.eq(old.id))
                        .exec()
                        .await?;
                }
                None => {
                    transaction
                        .insert(AttributeOptionRow {
                            id: Uuid::now_v7(),
                            tenant_id: TenantKey::new(tenant.id()),
                            attribute_id: id,
                            code: option.code.clone(),
                            labels: texts_json(&option.labels),
                            position,
                        })
                        .exec()
                        .await?;
                }
            }
        }
        transaction.commit().await?;
        let mut details = self.attribute_details(&tenant.db().read(), &[row.id]).await?;
        details.remove(&row.id).ok_or_else(|| attribute_not_found(id))
    }

    /// Đổi tên, đơn vị, cờ lọc hay căn cứ pháp lý của thuộc tính (mã và kiểu không đổi được).
    pub(crate) async fn update_attribute(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: AttributeChanges,
    ) -> Result<AttributeDetail, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let AttributeChanges { names, unit, filterable, legal_basis } = changes;
        let mut problems = Vec::new();
        if let Some(names) = &names {
            for (locale, name) in names {
                self.locale(tenant, locale).await?;
                check_length(&mut problems, "names", name, 1, 100);
            }
        }
        fail_if_any(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<AttributeRow>()
            .set(AttributeRow::UPDATED_AT, now())
            .filter(AttributeRow::ID.eq(id));
        if let Some(names) = names {
            update = update.set(AttributeRow::NAMES, texts_json(&names));
        }
        if let Some(unit) = unit {
            update = update.set(AttributeRow::UNIT, unit);
        }
        if let Some(filterable) = filterable {
            update = update.set(AttributeRow::FILTERABLE, filterable);
        }
        if let Some(legal_basis) = legal_basis {
            update = update.set(AttributeRow::LEGAL_BASIS, legal_basis);
        }
        if update.exec().await? == 0 {
            return Err(attribute_not_found(id));
        }
        transaction.commit().await?;
        let mut details = self.attribute_details(&tenant.db().read(), &[id]).await?;
        details.remove(&id).ok_or_else(|| attribute_not_found(id))
    }

    /// Thuộc tính của danh mục `id` (cả bắt buộc lẫn không), theo ngày hiệu lực.
    pub(crate) async fn category_attributes(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Vec<CategoryAttributeRow>, Error> {
        tenant
            .db()
            .read()
            .find::<CategoryAttributeRow>()
            .filter(CategoryAttributeRow::CATEGORY_ID.eq(id))
            .order_asc(CategoryAttributeRow::EFFECTIVE_FROM)
            .all()
            .await
    }

    /// Một trang thuộc tính của danh mục `id`, theo thứ tự của lần thay gần nhất (`PUT` ghi lại cả tập, id
    /// UUIDv7 theo thứ tự thân yêu cầu); keyset trong database (index `catalog_category_attributes_page_idx`).
    pub(crate) async fn category_attributes_page(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<CategoryAttributeRow>, Error> {
        tenant
            .db()
            .read()
            .find::<CategoryAttributeRow>()
            .filter(CategoryAttributeRow::CATEGORY_ID.eq(id))
            .page(CategoryAttributeRow::ID, page)
            .await
    }

    /// Thay cả tập thuộc tính của danh mục `id`; tính lại `readiness` của mọi sản phẩm trong nhánh.
    pub(crate) async fn put_category_attributes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        items: Vec<CategoryAttributeInput>,
    ) -> Result<Vec<CategoryAttributeRow>, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let mut problems = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if item.effective_to.is_some_and(|to| to <= item.effective_from) {
                problems.push(FieldError::new(
                    format!("attributes[{index}].effective_to"),
                    "range",
                    "must be after `effective_from`",
                ));
            }
        }
        fail_if_any(problems)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        if !transaction.find::<CategoryRow>().filter(CategoryRow::ID.eq(id)).exists().await? {
            return Err(errors::category_not_found(id));
        }
        let ids: Vec<Uuid> = items.iter().map(|item| item.attribute_id).collect();
        let found = transaction
            .find::<AttributeRow>()
            .filter(AttributeRow::ID.is_in(ids.clone()))
            .count()
            .await?;
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        if usize::try_from(found).unwrap_or(0) != unique.len() {
            let missing = ids.first().copied().unwrap_or_default();
            return Err(attribute_not_found(missing));
        }
        transaction
            .delete::<CategoryAttributeRow>()
            .filter(CategoryAttributeRow::CATEGORY_ID.eq(id))
            .exec()
            .await?;
        let rows: Vec<CategoryAttributeRow> = items
            .iter()
            .map(|item| CategoryAttributeRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                category_id: id,
                attribute_id: item.attribute_id,
                required: item.required,
                applies_to_descendants: item.applies_to_descendants,
                effective_from: item.effective_from,
                effective_to: item.effective_to,
                legal_basis: item.legal_basis.clone(),
            })
            .collect();
        transaction.insert_many(rows).exec().await?;
        let affected = self.products_below(&transaction, id).await?;
        self.refresh_readiness(&transaction, &affected).await?;
        self.record_category_change(&transaction, tenant, actor, id).await?;
        transaction.commit().await?;
        self.category_attributes(tenant, id).await
    }

    /// Mã quy tắc hàng cấm / có điều kiện gắn với danh mục `id`.
    pub(crate) async fn category_restrictions(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Vec<String>, Error> {
        Ok(tenant
            .db()
            .read()
            .find::<CategoryRestrictionRow>()
            .filter(CategoryRestrictionRow::CATEGORY_ID.eq(id))
            .order_asc(CategoryRestrictionRow::RULE_CODE)
            .select((CategoryRestrictionRow::RULE_CODE,))
            .all()
            .await?
            .into_iter()
            .map(|(code,)| code)
            .collect())
    }

    /// Thay cả tập quy tắc hàng cấm / có điều kiện của danh mục `id`; mã phải có trong dữ liệu
    /// luật đã nạp. Tính lại `readiness` của mọi sản phẩm trong nhánh.
    pub(crate) async fn put_category_restrictions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        codes: Vec<String>,
    ) -> Result<Vec<String>, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let mut codes = codes;
        codes.sort();
        codes.dedup();
        let known: Vec<String> = self
            .control
            .read()
            .find::<RestrictionRuleRow>()
            .filter(RestrictionRuleRow::CODE.is_in(codes.clone()))
            .select((RestrictionRuleRow::CODE,))
            .all()
            .await?
            .into_iter()
            .map(|(code,)| code)
            .collect();
        if let Some(missing) = codes.iter().find(|code| !known.contains(code)) {
            return Err(rule_unknown(missing));
        }
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        if !transaction.find::<CategoryRow>().filter(CategoryRow::ID.eq(id)).exists().await? {
            return Err(errors::category_not_found(id));
        }
        transaction
            .delete::<CategoryRestrictionRow>()
            .filter(CategoryRestrictionRow::CATEGORY_ID.eq(id))
            .exec()
            .await?;
        let rows: Vec<CategoryRestrictionRow> = codes
            .iter()
            .map(|code| CategoryRestrictionRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                category_id: id,
                rule_code: code.clone(),
            })
            .collect();
        transaction.insert_many(rows).exec().await?;
        let affected = self.products_below(&transaction, id).await?;
        self.refresh_readiness(&transaction, &affected).await?;
        self.record_category_change(&transaction, tenant, actor, id).await?;
        transaction.commit().await?;
        Ok(codes)
    }

    /// Quy tắc hàng cấm / có điều kiện (dữ liệu dùng chung, chỉ đọc).
    /// Một trang quy tắc hàng cấm (`page_of`): dữ liệu luật dùng chung mọi khách ở mặt điều khiển, nạp bằng task
    /// của người vận hành — không lớn dần theo dữ liệu khách (như bảng thuế).
    /// Theo vùng, mã, ngày hiệu lực (`YYYY-MM-DD` so theo byte đúng thứ tự ngày; bộ ba duy nhất).
    pub(crate) async fn restriction_rules(
        &self,
        page: &PageRequest,
    ) -> Result<Page<RestrictionRuleRow>, Error> {
        let rows = self.control.read().find::<RestrictionRuleRow>().all().await?;
        page_of(
            rows,
            |row| format!("{}\u{1f}{}\u{1f}{}", row.jurisdiction, row.code, row.effective_from),
            page,
        )
    }

    /// Giá trị thuộc tính của sản phẩm (đọc, không kiểm quyền — dùng sau khi đã kiểm).
    pub(crate) async fn product_attributes(
        &self,
        connection: &impl Handle<Access = InTenant>,
        product_id: Uuid,
    ) -> Result<Vec<ProductAttributeRow>, Error> {
        connection
            .find::<ProductAttributeRow>()
            .filter(ProductAttributeRow::PRODUCT_ID.eq(product_id))
            .order_asc(ProductAttributeRow::ID)
            .all()
            .await
    }

    /// Giá trị thuộc tính của sản phẩm `id` trong phạm vi đọc.
    pub(crate) async fn get_product_attributes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<ProductAttributeRow>, Error> {
        self.get_product(tenant, principal, id).await?;
        // Theo thứ tự của lần thay gần nhất (`PUT` ghi lại cả tập), keyset trong database (index
        // `catalog_product_attr_product_page_idx`).
        tenant
            .db()
            .read()
            .find::<ProductAttributeRow>()
            .filter(ProductAttributeRow::PRODUCT_ID.eq(id))
            .page(ProductAttributeRow::ID, page)
            .await
    }

    /// Thay cả tập giá trị thuộc tính của sản phẩm; tính lại `readiness`.
    pub(crate) async fn put_product_attributes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        values: Vec<AttributeValueInput>,
    ) -> Result<Vec<ProductAttributeRow>, Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        let ids: Vec<Uuid> = values.iter().map(|value| value.attribute_id).collect();
        let details = self.attribute_details(&transaction, &ids).await?;
        let mut problems = Vec::new();
        let mut rows = Vec::new();
        for (index, input) in values.iter().enumerate() {
            let field = format!("attributes[{index}].value");
            let Some(detail) = details.get(&input.attribute_id) else {
                return Err(attribute_not_found(input.attribute_id));
            };
            if rows.iter().any(|(attribute, _): &(Uuid, _)| *attribute == input.attribute_id) {
                problems.push(FieldError::new(
                    format!("attributes[{index}].attribute_id"),
                    "duplicate",
                    "list each attribute once",
                ));
                continue;
            }
            match parse_value(detail, &input.value, &field) {
                Ok(stored) => {
                    for item in stored {
                        rows.push((input.attribute_id, item));
                    }
                }
                Err(problem) => problems.push(problem),
            }
        }
        fail_if_any(problems)?;
        transaction
            .delete::<ProductAttributeRow>()
            .filter(ProductAttributeRow::PRODUCT_ID.eq(id))
            .exec()
            .await?;
        let rows: Vec<ProductAttributeRow> = rows
            .into_iter()
            .map(|(attribute_id, stored)| ProductAttributeRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                product_id: id,
                attribute_id,
                value_text: stored.text,
                value_integer: stored.integer,
                value_boolean: stored.boolean,
                value_date: stored.date,
                option_id: stored.option_id,
            })
            .collect();
        transaction.insert_many(rows).exec().await?;
        self.refresh_readiness(&transaction, &[id]).await?;
        self.touch(&transaction, tenant, actor, &before, None).await?;
        let saved = self.product_attributes(&transaction, id).await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Giấy tờ của sản phẩm `id` (cần `catalog.documents.manage` phủ nút của sản phẩm).
    pub(crate) async fn list_documents(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<ProductDocumentRow>, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<ProductRow>()
            .filter(ProductRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::product_not_found(id))?;
        readable(principal, &read, &PRODUCTS_READ, row.org_id, || errors::product_not_found(id))
            .await?;
        principal.require_at(&read, &DOCUMENTS_MANAGE, crate::service::at(row.org_id)).await?;
        // Theo thứ tự tạo, keyset trong database (index `catalog_product_documents_page_idx`).
        read.find::<ProductDocumentRow>()
            .filter(ProductDocumentRow::PRODUCT_ID.eq(id))
            .page(ProductDocumentRow::ID, page)
            .await
    }

    /// Thêm giấy tờ cho sản phẩm `id`; tính lại `readiness`.
    pub(crate) async fn add_document(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: NewDocument,
    ) -> Result<ProductDocumentRow, Error> {
        let mut problems = Vec::new();
        let code_ok = !input.document_type.is_empty()
            && input.document_type.len() <= 64
            && input
                .document_type
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !code_ok {
            problems.push(FieldError::new(
                "document_type",
                "format",
                "must be a document type code such as `alcohol_retail_licence`",
            ));
        }
        check_length(&mut problems, "number", input.number.trim(), 1, 100);
        check_length(&mut problems, "issued_by", input.issued_by.trim(), 1, 200);
        if input.expires_on.is_some_and(|day| day <= input.issued_on) {
            problems.push(FieldError::new("expires_on", "range", "must be after `issued_on`"));
        }
        fail_if_any(problems)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá sản phẩm như `product_for_write`: mở bán (kiểm giấy tờ) chờ lệnh này xong.
        let before = crate::products::lock_product(&transaction, id).await?;
        writable(principal, &transaction, &PRODUCTS_READ, &DOCUMENTS_MANAGE, before.org_id, || {
            errors::product_not_found(id)
        })
        .await?;
        let row = ProductDocumentRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            product_id: id,
            org_id: before.org_id,
            document_type: input.document_type,
            number: input.number.trim().to_owned(),
            issued_by: input.issued_by.trim().to_owned(),
            issued_on: input.issued_on,
            expires_on: input.expires_on,
            file_key: input.file_key,
            created_at: now(),
        };
        transaction.insert(row.clone()).exec().await?;
        self.refresh_readiness(&transaction, &[id]).await?;
        self.touch(&transaction, tenant, actor, &before, None).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Bỏ giấy tờ `document` của sản phẩm `id`; tính lại `readiness`.
    pub(crate) async fn delete_document(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        document: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá sản phẩm như `product_for_write`: mở bán (kiểm giấy tờ) chờ lệnh này xong.
        let before = crate::products::lock_product(&transaction, id).await?;
        writable(principal, &transaction, &PRODUCTS_READ, &DOCUMENTS_MANAGE, before.org_id, || {
            errors::product_not_found(id)
        })
        .await?;
        let deleted = transaction
            .delete::<ProductDocumentRow>()
            .filter(ProductDocumentRow::ID.eq(document))
            .filter(ProductDocumentRow::PRODUCT_ID.eq(id))
            .exec()
            .await?;
        if deleted == 0 {
            return Err(document_not_found(document));
        }
        self.refresh_readiness(&transaction, &[id]).await?;
        self.touch(&transaction, tenant, actor, &before, None).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Số sản phẩm trong phạm vi đọc, theo `status` hay `readiness` (số liệu đầu trang).
    pub(crate) async fn count_products(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        group_by: &str,
        page: &PageRequest,
    ) -> Result<Page<(String, u64)>, Error> {
        let (column, keys): (Col<ProductRow, String>, &[&str]) = match group_by {
            "status" => (ProductRow::STATUS, &["draft", "active", "inactive", "archived"]),
            "readiness" => (ProductRow::READINESS, &readiness::ALL),
            _ => {
                return Err(Error::validation(vec![FieldError::new(
                    "group_by",
                    "one_of",
                    "must be `status` or `readiness`",
                )]));
            }
        };
        let scope =
            principal.scope(&PRODUCTS_READ, ProductRow::ORG_ID, None::<Col<ProductRow, Uuid>>)?;
        let rows: Vec<(String, i64)> = tenant
            .db()
            .read()
            .find::<ProductRow>()
            .filter(scope)
            .select((column, count::<ProductRow>()))
            .group_by(column)
            .all()
            .await?;
        let counts: Vec<(usize, String, u64)> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| {
                let count = rows
                    .iter()
                    .find(|(value, _)| value == key)
                    .map_or(0, |(_, count)| u64::try_from(*count).unwrap_or(0));
                (index, (*key).to_owned(), count)
            })
            .collect();
        // Một trang (`page_of`): một dòng cho mỗi khoá của tập cố định trong code (trạng thái hay mức sẵn sàng),
        // giữ thứ tự khai báo (khoá trang là vị trí, đệm 0).
        let found = page_of(counts, |(index, _, _)| format!("{index:04}"), page)?;
        Ok(found.map(|(_, key, count)| (key, count)))
    }

    /// Ghi event `catalog.category_changed` cho danh mục `id` (thuộc tính hay quy tắc đổi).
    async fn record_category_change(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let event = crate::events::CategoryChanged(autoxide_kernel::event::Change::created(
            crate::events::CategorySnapshot::RulesChanged(crate::events::CategoryRulesChanged {
                id,
                rules_changed: true,
            }),
        ));
        self.outbox
            .record(transaction, tenant, actor, crate::events::category_subject(id), &event)
            .await
    }
}

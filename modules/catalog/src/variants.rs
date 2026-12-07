//! Tuỳ chọn (màu, cỡ…), biến thể (SKU, mã vạch, cân nặng, chế độ bán) và thành phần combo.

use autoxide_kernel::time::{Date, Timestamp};
use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{BundleComponent, ProductKind, SaleMode};
use crate::entity::bundle_component::BundleComponentRow;
use crate::entity::media_alt::MediaAltRow;
use crate::entity::option::OptionRow;
use crate::entity::option_value::OptionValueRow;
use crate::entity::product::ProductRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::product_media::ProductMediaRow;
use crate::entity::set_fields;
use crate::entity::translation::TranslationRow;
use crate::entity::variant::VariantRow;
use crate::entity::variant_attribute::VariantAttributeRow;
use crate::errors;
use crate::events;
use crate::permissions::{PRODUCTS_READ, PRODUCTS_WRITE};
use crate::products::{ProductDetail, parse_kind};
use crate::service::{
    BUNDLES_FEATURE, CatalogService, VARIANTS_FEATURE, check_length, fail_if_any, now, readable,
    texts_json, texts_of, unique_message,
};
use autoxide_kernel::event::Change;

/// Số tuỳ chọn tối đa của một sản phẩm và số giá trị tối đa của một tuỳ chọn.
const MAX_OPTIONS: usize = 3;
const MAX_VALUES: usize = 100;
/// Số thành phần tối đa của một combo.
const MAX_COMPONENTS: usize = 50;

/// Biến thể mới (hay biến thể đầu tiên của sản phẩm mới).
#[derive(Debug, Clone, Default)]
pub(crate) struct NewVariant {
    pub sku: String,
    pub barcode: Option<String>,
    /// Một giá trị cho mỗi tuỳ chọn của sản phẩm (rỗng khi sản phẩm không có tuỳ chọn).
    pub option_value_ids: Vec<Uuid>,
    pub active: Option<bool>,
    pub sale_mode: Option<SaleMode>,
    pub preorder_available_on: Option<Date>,
    pub preorder_limit: Option<i64>,
    pub preorder_ends_at: Option<Timestamp>,
    pub preorder_messages: BTreeMap<String, String>,
    pub weight_grams: Option<i64>,
    /// Lượng tịnh (cùng `net_unit`): tính đơn giá theo đơn vị cơ sở.
    pub net_quantity: Option<i64>,
    /// `g`, `kg`, `ml`, `l`, `m` hay `piece`.
    pub net_unit: Option<String>,
    pub length_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub image_media_id: Option<Uuid>,
}

/// Biến thể đã kiểm và chuẩn hoá.
#[derive(Debug, Clone)]
pub(crate) struct VariantChecked {
    pub sku: String,
    pub sku_key: String,
    pub barcode: Option<String>,
    pub option_value_ids: Vec<Uuid>,
    pub active: bool,
    pub sale_mode: &'static str,
    pub preorder_available_on: Option<Date>,
    pub preorder_limit: Option<i64>,
    pub preorder_ends_at: Option<Timestamp>,
    pub preorder_messages: Option<String>,
    pub weight_grams: Option<i64>,
    /// Lượng tịnh (cùng `net_unit`): tính đơn giá theo đơn vị cơ sở.
    pub net_quantity: Option<i64>,
    /// `g`, `kg`, `ml`, `l`, `m` hay `piece`.
    pub net_unit: Option<String>,
    pub length_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub height_mm: Option<i64>,
    pub image_media_id: Option<Uuid>,
}

/// Một tuỳ chọn và các giá trị của nó.
#[derive(Debug, Clone)]
pub(crate) struct OptionDetail {
    pub option: OptionRow,
    pub values: Vec<OptionValueRow>,
}

/// Tuỳ chọn gửi lên: `id` của tuỳ chọn / giá trị đã có thì giữ (biến thể vẫn trỏ được), thiếu
/// `id` là thêm mới.
#[derive(Debug, Clone)]
pub(crate) struct OptionInput {
    pub id: Option<Uuid>,
    pub names: BTreeMap<String, String>,
    pub values: Vec<OptionValueInput>,
}

#[derive(Debug, Clone)]
pub(crate) struct OptionValueInput {
    pub id: Option<Uuid>,
    pub labels: BTreeMap<String, String>,
}

pub(crate) fn sale_mode_str(mode: SaleMode) -> &'static str {
    match mode {
        SaleMode::InStock => "in_stock",
        SaleMode::Backorder => "backorder",
        SaleMode::Preorder => "preorder",
    }
}

pub(crate) fn parse_sale_mode(raw: &str) -> SaleMode {
    match raw {
        "backorder" => SaleMode::Backorder,
        "preorder" => SaleMode::Preorder,
        _ => SaleMode::InStock,
    }
}

/// SKU dùng để so (duy nhất trong khách): chữ hoa, bỏ mọi khoảng trắng.
pub(crate) fn sku_key(sku: &str) -> String {
    sku.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase()
}

/// Mã vạch toàn số dài 8 / 12 / 13 / 14 (GTIN) phải đúng chữ số kiểm tra; mã khác không kiểm.
pub(crate) fn gtin_valid(code: &str) -> bool {
    if !code.bytes().all(|b| b.is_ascii_digit()) || ![8, 12, 13, 14].contains(&code.len()) {
        return true;
    }
    let digits: Vec<u32> = code.bytes().map(|b| u32::from(b - b'0')).collect();
    let (body, check) = digits.split_at(digits.len() - 1);
    let sum: u32 = body
        .iter()
        .rev()
        .enumerate()
        .map(|(index, digit)| if index % 2 == 0 { digit * 3 } else { *digit })
        .sum();
    (10 - sum % 10) % 10 == check[0]
}

/// Đơn vị của lượng tịnh.
pub(crate) const NET_UNITS: [&str; 6] = ["g", "kg", "ml", "l", "m", "piece"];

/// Đơn vị cơ sở của đơn giá và hệ số đổi từ đơn vị của lượng tịnh: 500 `g` tính theo `kg`.
pub(crate) fn base_unit(unit: &str) -> Option<(&'static str, i64)> {
    match unit {
        "g" => Some(("kg", 1000)),
        "kg" => Some(("kg", 1)),
        "ml" => Some(("l", 1000)),
        "l" => Some(("l", 1)),
        "m" => Some(("m", 1)),
        "piece" => Some(("piece", 1)),
        _ => None,
    }
}

/// Đơn giá theo đơn vị cơ sở (làm tròn nửa lên tới đơn vị tiền nhỏ nhất): giá 25 000 cho 500 g →
/// 50 000 / kg. Tính bằng `i128` để không tràn.
pub(crate) fn unit_price(
    price_minor: i64,
    quantity: i64,
    unit: &str,
) -> Option<(i64, &'static str)> {
    let (base, factor) = base_unit(unit)?;
    if quantity <= 0 {
        return None;
    }
    let numerator = i128::from(price_minor) * i128::from(factor);
    let quantity = i128::from(quantity);
    let rounded = (numerator * 2 + quantity) / (quantity * 2);
    i64::try_from(rounded).ok().map(|value| (value, base))
}

fn check_measure(problems: &mut Vec<FieldError>, field: &str, value: Option<i64>) {
    if value.is_some_and(|value| !(0..=10_000_000).contains(&value)) {
        problems.push(FieldError::new(field, "range", "must be 0 to 10000000"));
    }
}

/// Kiểm biến thể và gom mọi lỗi. `kind`: hàng số và dịch vụ không có cân nặng hay đặt
/// trước.
pub(crate) fn check_variant(
    problems: &mut Vec<FieldError>,
    input: &NewVariant,
    kind: ProductKind,
) -> VariantChecked {
    let sku = input.sku.trim().to_owned();
    check_length(problems, "sku", &sku, 1, 64);
    if sku.chars().any(char::is_control) {
        problems.push(FieldError::new("sku", "format", "must not contain control characters"));
    }
    let barcode = input.barcode.as_deref().map(str::trim).filter(|code| !code.is_empty());
    if let Some(code) = barcode {
        if code.len() > 32 || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            problems.push(FieldError::new(
                "barcode",
                "format",
                "must be up to 32 letters, digits or `-`",
            ));
        } else if !gtin_valid(code) {
            problems.push(FieldError::new("barcode", "check_digit", "has a wrong check digit"));
        }
    }
    for (field, value) in [
        ("weight_grams", input.weight_grams),
        ("length_mm", input.length_mm),
        ("width_mm", input.width_mm),
        ("height_mm", input.height_mm),
    ] {
        check_measure(problems, field, value);
    }
    match (input.net_quantity, input.net_unit.as_deref()) {
        (None, None) => {}
        (Some(quantity), Some(unit)) => {
            if !(1..=10_000_000).contains(&quantity) {
                problems.push(FieldError::new("net_quantity", "range", "must be 1 to 10000000"));
            }
            if !NET_UNITS.contains(&unit) {
                problems.push(FieldError::new(
                    "net_unit",
                    "one_of",
                    "must be `g`, `kg`, `ml`, `l`, `m` or `piece`",
                ));
            }
        }
        _ => problems.push(FieldError::new(
            "net_quantity",
            "pair",
            "give `net_quantity` and `net_unit` together, or neither",
        )),
    }
    let mode = input.sale_mode.unwrap_or(SaleMode::InStock);
    let shipped = matches!(kind, ProductKind::Physical | ProductKind::Bundle);
    if mode == SaleMode::Preorder {
        // Ngày có hàng phải sau hôm nay. So theo ngày UTC: lệch múi giờ của nút chỉ làm
        // ranh giới sớm / muộn vài giờ, không cho đặt một ngày đã qua.
        let today = Timestamp::now().date_utc();
        if input.preorder_available_on.is_none_or(|day| day <= today) {
            problems.push(FieldError::new(
                "preorder_available_on",
                "catalog.preorder_date_invalid",
                "must be a date after today",
            ));
        }
        if input.preorder_limit.is_some_and(|limit| limit <= 0) {
            problems.push(FieldError::new(
                "preorder_limit",
                "catalog.preorder_limit_invalid",
                "must be greater than 0",
            ));
        }
    }
    if !shipped && mode != SaleMode::InStock {
        problems.push(FieldError::new(
            "sale_mode",
            "not_shipped",
            "digital products and services are always `in_stock`",
        ));
    }
    for (locale, message) in &input.preorder_messages {
        check_length(problems, &format!("preorder_messages.{locale}"), message, 0, 500);
    }
    let preorder = mode == SaleMode::Preorder;
    VariantChecked {
        sku_key: sku_key(&sku),
        sku,
        barcode: barcode.map(str::to_owned),
        option_value_ids: input.option_value_ids.clone(),
        active: input.active.unwrap_or(true),
        sale_mode: sale_mode_str(mode),
        preorder_available_on: input.preorder_available_on.filter(|_| preorder),
        preorder_limit: input.preorder_limit.filter(|_| preorder),
        preorder_ends_at: input.preorder_ends_at.filter(|_| preorder).map(crate::service::micros),
        preorder_messages: (preorder && !input.preorder_messages.is_empty())
            .then(|| texts_json(&input.preorder_messages)),
        weight_grams: input.weight_grams.filter(|_| shipped),
        net_quantity: input.net_quantity,
        net_unit: input.net_unit.clone(),
        length_mm: input.length_mm.filter(|_| shipped),
        width_mm: input.width_mm.filter(|_| shipped),
        height_mm: input.height_mm.filter(|_| shipped),
        image_media_id: input.image_media_id,
    }
}

/// `option_key`: ID giá trị tuỳ chọn sắp tăng, nối `,`.
fn option_key(ids: &[Uuid]) -> String {
    let mut ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    ids.sort();
    ids.join(",")
}

/// Vi phạm unique khi ghi biến thể thành lỗi 409 dễ hiểu.
fn variant_conflict(error: Error, checked: &VariantChecked) -> Error {
    match unique_message(&error) {
        Some(message) if message.contains("barcode") => {
            errors::barcode_taken(checked.barcode.as_deref().unwrap_or_default())
        }
        Some(message) if message.contains("option") => errors::option_combination_taken(),
        Some(_) => errors::sku_taken(&checked.sku),
        None => error,
    }
}

pub(crate) async fn insert_variant(
    transaction: &TenantTx,
    tenant: &TenantContext,
    product_id: Uuid,
    checked: &VariantChecked,
    position: i32,
) -> Result<VariantRow, Error> {
    let now = now();
    let row = VariantRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        product_id,
        sku: checked.sku.clone(),
        sku_key: checked.sku_key.clone(),
        barcode: checked.barcode.clone(),
        option_key: option_key(&checked.option_value_ids),
        position,
        active: checked.active,
        sale_mode: checked.sale_mode.to_owned(),
        preorder_available_on: checked.preorder_available_on,
        preorder_limit: checked.preorder_limit,
        preorder_ends_at: checked.preorder_ends_at,
        preorder_messages: checked.preorder_messages.clone(),
        weight_grams: checked.weight_grams,
        net_quantity: checked.net_quantity,
        net_unit: checked.net_unit.clone(),
        length_mm: checked.length_mm,
        width_mm: checked.width_mm,
        height_mm: checked.height_mm,
        image_media_id: checked.image_media_id,
        created_at: now,
        updated_at: now,
    };
    transaction
        .insert(row.clone())
        .exec()
        .await
        .map_err(|error| variant_conflict(error, checked))?;
    Ok(row)
}

/// Những gì audit (và module nghe event) cần biết về một biến thể.
/// `org_id`: đơn vị của sản phẩm chứa biến thể (bảng biến thể không giữ cột này).
pub(crate) fn snapshot(row: &VariantRow, org_id: Uuid) -> events::VariantSnapshot {
    events::VariantSnapshot {
        id: row.id,
        org_id,
        product_id: row.product_id,
        sku: row.sku.clone(),
        barcode: row.barcode.clone(),
        active: row.active,
        sale_mode: row.sale_mode.clone(),
        preorder_available_on: row.preorder_available_on,
        preorder_limit: row.preorder_limit,
        weight_grams: row.weight_grams,
        updated_at: row.updated_at,
    }
}

/// Tuỳ chọn của sản phẩm, theo thứ tự.
pub(crate) async fn options_of(
    connection: &impl Handle<Access = InTenant>,
    product_id: Uuid,
) -> Result<Vec<OptionDetail>, Error> {
    let options = connection
        .find::<OptionRow>()
        .filter(OptionRow::PRODUCT_ID.eq(product_id))
        .order_asc(OptionRow::POSITION)
        .all()
        .await?;
    let values = connection
        .find::<OptionValueRow>()
        .filter(OptionValueRow::PRODUCT_ID.eq(product_id))
        .order_asc(OptionValueRow::POSITION)
        .all()
        .await?;
    Ok(options
        .into_iter()
        .map(|option| {
            let values =
                values.iter().filter(|value| value.option_id == option.id).cloned().collect();
            OptionDetail { option, values }
        })
        .collect())
}

/// Mỗi tuỳ chọn có đúng một giá trị trong `ids`.
fn check_combination(options: &[OptionDetail], ids: &[Uuid]) -> Result<(), Error> {
    let complete = ids.len() == options.len()
        && options.iter().all(|option| {
            option.values.iter().filter(|value| ids.contains(&value.id)).count() == 1
        });
    if complete {
        Ok(())
    } else {
        Err(Error::validation(vec![FieldError::new(
            "option_value_ids",
            "combination",
            "must hold exactly one value of each option of the product",
        )]))
    }
}

/// Biến thể trong `ids` còn là thành phần của một combo thì không xoá được (`catalog.variant_in_bundle`): combo
/// trỏ tới biến thể không còn thì bán ra không trừ được kho, không chụp được giá thành phần.
async fn ensure_not_in_bundle(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    // Khoá biến thể trước khi đọc thành phần: lệnh sửa thành phần cũng khoá biến thể thành phần, nên một combo đang
    // được ghi thêm biến thể này thì lệnh xoá chờ nó commit rồi mới đọc (và thấy) thành phần đó.
    transaction
        .find::<VariantRow>()
        .filter(VariantRow::ID.is_in(ids.iter().copied()))
        .for_update()
        .order_asc(VariantRow::ID)
        .all()
        .await?;
    let used = transaction
        .find::<BundleComponentRow>()
        .filter(BundleComponentRow::COMPONENT_VARIANT_ID.is_in(ids.iter().copied()))
        .order_asc(BundleComponentRow::ID)
        .limit(1)
        .all()
        .await?;
    match used.first() {
        Some(part) => {
            Err(errors::variant_in_bundle(part.component_variant_id, part.bundle_variant_id))
        }
        None => Ok(()),
    }
}

/// Xoá mọi phần của sản phẩm `product_id` (khi xoá sản phẩm).
pub(crate) async fn delete_product_parts(
    transaction: &TenantTx,
    product_id: Uuid,
) -> Result<(), Error> {
    let variant_ids: Vec<Uuid> = transaction
        .find::<VariantRow>()
        .filter(VariantRow::PRODUCT_ID.eq(product_id))
        .select((VariantRow::ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    ensure_not_in_bundle(transaction, &variant_ids).await?;
    transaction
        .delete::<BundleComponentRow>()
        .filter(BundleComponentRow::BUNDLE_VARIANT_ID.is_in(variant_ids))
        .exec()
        .await?;
    transaction.delete::<VariantRow>().filter(VariantRow::PRODUCT_ID.eq(product_id)).exec().await?;
    transaction
        .delete::<VariantAttributeRow>()
        .filter(VariantAttributeRow::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    transaction
        .delete::<MediaAltRow>()
        .filter(MediaAltRow::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    transaction
        .delete::<OptionValueRow>()
        .filter(OptionValueRow::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    transaction.delete::<OptionRow>().filter(OptionRow::PRODUCT_ID.eq(product_id)).exec().await?;
    transaction
        .delete::<TranslationRow>()
        .filter(TranslationRow::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    transaction
        .delete::<ProductCategoryRow>()
        .filter(ProductCategoryRow::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    transaction
        .delete::<ProductMediaRow>()
        .filter(ProductMediaRow::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    Ok(())
}

/// Thay đổi cho biến thể; trường `None` giữ nguyên, `Some(None)` xoá giá trị.
#[derive(Debug, Clone, Default)]
pub(crate) struct VariantChanges {
    pub sku: Option<String>,
    pub barcode: Option<Option<String>>,
    pub option_value_ids: Option<Vec<Uuid>>,
    pub active: Option<bool>,
    pub sale_mode: Option<SaleMode>,
    pub preorder_available_on: Option<Option<Date>>,
    pub preorder_limit: Option<Option<i64>>,
    pub preorder_ends_at: Option<Option<Timestamp>>,
    pub preorder_messages: Option<BTreeMap<String, String>>,
    pub weight_grams: Option<Option<i64>>,
    pub net_quantity: Option<Option<i64>>,
    pub net_unit: Option<Option<String>>,
    pub length_mm: Option<Option<i64>>,
    pub width_mm: Option<Option<i64>>,
    pub height_mm: Option<Option<i64>>,
    pub image_media_id: Option<Option<Uuid>>,
    pub position: Option<i32>,
}

impl VariantChanges {
    /// Biến thể sau khi áp thay đổi, để kiểm lại như biến thể mới.
    fn apply(self, row: &VariantRow) -> NewVariant {
        NewVariant {
            sku: self.sku.unwrap_or_else(|| row.sku.clone()),
            barcode: self.barcode.unwrap_or_else(|| row.barcode.clone()),
            option_value_ids: self.option_value_ids.unwrap_or_else(|| {
                row.option_key.split(',').filter_map(|id| Uuid::parse_str(id).ok()).collect()
            }),
            active: Some(self.active.unwrap_or(row.active)),
            sale_mode: Some(self.sale_mode.unwrap_or_else(|| parse_sale_mode(&row.sale_mode))),
            preorder_available_on: self.preorder_available_on.unwrap_or(row.preorder_available_on),
            preorder_limit: self.preorder_limit.unwrap_or(row.preorder_limit),
            preorder_ends_at: self.preorder_ends_at.unwrap_or(row.preorder_ends_at),
            preorder_messages: self.preorder_messages.unwrap_or_else(|| {
                row.preorder_messages.as_deref().map(texts_of).unwrap_or_default()
            }),
            weight_grams: self.weight_grams.unwrap_or(row.weight_grams),
            net_quantity: self.net_quantity.unwrap_or(row.net_quantity),
            net_unit: self.net_unit.unwrap_or_else(|| row.net_unit.clone()),
            length_mm: self.length_mm.unwrap_or(row.length_mm),
            width_mm: self.width_mm.unwrap_or(row.width_mm),
            height_mm: self.height_mm.unwrap_or(row.height_mm),
            image_media_id: self.image_media_id.unwrap_or(row.image_media_id),
        }
    }
}

impl CatalogService {
    /// Thay cả tập tuỳ chọn của sản phẩm. Giá trị đang được biến thể dùng mà bị bỏ thì
    /// `catalog.option_value_in_use`.
    pub(crate) async fn put_options(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        options: Vec<OptionInput>,
    ) -> Result<ProductDetail, Error> {
        let mut problems = Vec::new();
        if options.len() > MAX_OPTIONS {
            problems.push(
                FieldError::new("options", "length", "must have at most {max} options")
                    .with_param("max", MAX_OPTIONS),
            );
        }
        for (index, option) in options.iter().enumerate() {
            if option.names.is_empty() {
                problems.push(FieldError::new(
                    format!("options[{index}].names"),
                    "required",
                    "give the option a name in at least one language",
                ));
            }
            if option.values.is_empty() || option.values.len() > MAX_VALUES {
                problems.push(
                    FieldError::new(
                        format!("options[{index}].values"),
                        "length",
                        "must have 1 to {max} values",
                    )
                    .with_param("max", MAX_VALUES),
                );
            }
            for (locale, name) in &option.names {
                self.locale(tenant, locale).await?;
                check_length(
                    &mut problems,
                    &format!("options[{index}].names.{locale}"),
                    name,
                    1,
                    100,
                );
            }
            for (value_index, value) in option.values.iter().enumerate() {
                for (locale, label) in &value.labels {
                    self.locale(tenant, locale).await?;
                    let field = format!("options[{index}].values[{value_index}].labels.{locale}");
                    check_length(&mut problems, &field, label, 1, 100);
                }
            }
        }
        fail_if_any(problems)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        let existing = options_of(&transaction, id).await?;
        transaction
            .delete::<OptionValueRow>()
            .filter(OptionValueRow::PRODUCT_ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<OptionRow>().filter(OptionRow::PRODUCT_ID.eq(id)).exec().await?;
        for (position, input) in options.iter().enumerate() {
            // Giữ ID đã có (nếu là của sản phẩm này) để biến thể vẫn trỏ đúng.
            let option_id = input
                .id
                .filter(|id| existing.iter().any(|option| option.option.id == *id))
                .unwrap_or_else(Uuid::now_v7);
            let option = OptionRow {
                id: option_id,
                tenant_id: TenantKey::new(tenant.id()),
                product_id: id,
                position: i32::try_from(position).unwrap_or(i32::MAX),
                names: texts_json(&input.names),
            };
            transaction.insert(option).exec().await?;
            for (value_position, value) in input.values.iter().enumerate() {
                let value_id = value
                    .id
                    .filter(|id| {
                        existing.iter().flat_map(|option| &option.values).any(|v| v.id == *id)
                    })
                    .unwrap_or_else(Uuid::now_v7);
                let value = OptionValueRow {
                    id: value_id,
                    tenant_id: TenantKey::new(tenant.id()),
                    product_id: id,
                    option_id,
                    position: i32::try_from(value_position).unwrap_or(i32::MAX),
                    labels: texts_json(&value.labels),
                };
                transaction.insert(value).exec().await?;
            }
        }
        // Biến thể giữ giá trị còn tồn tại; tuỳ chọn mới mà biến thể chưa có giá trị thì nhận giá
        // trị đầu của tuỳ chọn đó (như các nền tảng lớn). Giá trị bị bỏ mà biến thể còn dùng thì
        // chặn: người dùng phải đổi biến thể trước.
        let new_options = options_of(&transaction, id).await?;
        let variants =
            transaction.find::<VariantRow>().filter(VariantRow::PRODUCT_ID.eq(id)).all().await?;
        let all_values: Vec<Uuid> =
            new_options.iter().flat_map(|option| option.values.iter().map(|v| v.id)).collect();
        let old_values: Vec<Uuid> =
            existing.iter().flat_map(|option| option.values.iter().map(|v| v.id)).collect();
        for row in &variants {
            let mut ids: Vec<Uuid> =
                row.option_key.split(',').filter_map(|id| Uuid::parse_str(id).ok()).collect();
            if ids.iter().any(|id| old_values.contains(id) && !all_values.contains(id)) {
                return Err(Error::conflict(
                    "catalog.option_value_in_use",
                    "Variant `{sku}` still uses an option value you removed. Change the variant \
                     first.",
                )
                .with_param("sku", &row.sku));
            }
            ids.retain(|id| all_values.contains(id));
            for option in &new_options {
                let has = option.values.iter().any(|value| ids.contains(&value.id));
                if let (false, Some(first)) = (has, option.values.first()) {
                    ids.push(first.id);
                }
            }
            let key = option_key(&ids);
            if key != row.option_key {
                transaction
                    .update::<VariantRow>()
                    .set(VariantRow::OPTION_KEY, key)
                    .set(VariantRow::UPDATED_AT, now())
                    .filter(VariantRow::ID.eq(row.id))
                    .exec()
                    .await
                    .map_err(|error| {
                        if autoxide_kernel::db::is_unique_violation(&error) {
                            errors::option_combination_taken()
                        } else {
                            error
                        }
                    })?;
            }
        }
        let after = self.touch(&transaction, tenant, actor, &before, None).await?;
        transaction.commit().await?;
        self.detail_latest(tenant, after).await
    }

    /// Thêm biến thể cho sản phẩm. Quá một biến thể cần tính năng `catalog.variants`.
    pub(crate) async fn create_variant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        product_id: Uuid,
        input: NewVariant,
    ) -> Result<VariantRow, Error> {
        self.require_feature(tenant, &VARIANTS_FEATURE).await?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let product =
            self.product_for_write(&transaction, principal, product_id, &PRODUCTS_WRITE).await?;
        let mut problems = Vec::new();
        let checked = check_variant(&mut problems, &input, parse_kind(&product.kind));
        fail_if_any(problems)?;
        let options = options_of(&transaction, product_id).await?;
        check_combination(&options, &checked.option_value_ids)?;
        let count = transaction
            .find::<VariantRow>()
            .filter(VariantRow::PRODUCT_ID.eq(product_id))
            .count()
            .await?;
        let position = i32::try_from(count).unwrap_or(i32::MAX);
        let row = insert_variant(&transaction, tenant, product_id, &checked, position).await?;
        let event = events::VariantCreated(Change::created(snapshot(&row, product.org_id)));
        self.outbox
            .record(&transaction, tenant, actor, events::product_subject(product_id), &event)
            .await?;
        self.touch(&transaction, tenant, actor, &product, None).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Biến thể `id` cùng sản phẩm của nó, trong transaction ghi, đã kiểm quyền ghi.
    pub(crate) async fn variant_for_write(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(VariantRow, ProductRow), Error> {
        let found = transaction
            .find::<VariantRow>()
            .filter(VariantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::variant_not_found(id))?;
        let product = self
            .product_for_write(transaction, principal, found.product_id, &PRODUCTS_WRITE)
            .await
            .map_err(|error| {
                if error.code() == "catalog.product_not_found" {
                    errors::variant_not_found(id)
                } else {
                    error
                }
            })?;
        // Đọc lại biến thể sau khi đã khoá sản phẩm: lệnh sửa biến thể chen trước vừa commit thì
        // bản này thấy giá trị mới (vd ngày đặt trước), không phát lại event "đã đổi".
        let row = transaction
            .find::<VariantRow>()
            .filter(VariantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::variant_not_found(id))?;
        Ok((row, product))
    }

    /// Sửa biến thể `id`. Ngày đặt trước đổi thì phát thêm `catalog.preorder_date_changed`.
    pub(crate) async fn update_variant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: VariantChanges,
        expected: Option<Timestamp>,
    ) -> Result<VariantRow, Error> {
        let actor = Actor::from(principal);
        let position = changes.position;
        let transaction = tenant.db().begin_write().await?;
        let (before, product) = self.variant_for_write(&transaction, principal, id).await?;
        let input = changes.apply(&before);
        let mut problems = Vec::new();
        let checked = check_variant(&mut problems, &input, parse_kind(&product.kind));
        fail_if_any(problems)?;
        let options = options_of(&transaction, product.id).await?;
        check_combination(&options, &checked.option_value_ids)?;
        let mut after = before.clone();
        after.sku = checked.sku.clone();
        after.sku_key = checked.sku_key.clone();
        after.barcode = checked.barcode.clone();
        after.option_key = option_key(&checked.option_value_ids);
        after.active = checked.active;
        after.sale_mode = checked.sale_mode.to_owned();
        after.preorder_available_on = checked.preorder_available_on;
        after.preorder_limit = checked.preorder_limit;
        after.preorder_ends_at = checked.preorder_ends_at;
        after.preorder_messages = checked.preorder_messages.clone();
        after.weight_grams = checked.weight_grams;
        after.net_quantity = checked.net_quantity;
        after.net_unit = checked.net_unit.clone();
        after.length_mm = checked.length_mm;
        after.width_mm = checked.width_mm;
        after.height_mm = checked.height_mm;
        after.image_media_id = checked.image_media_id;
        if let Some(position) = position {
            after.position = position;
        }
        after.updated_at = now();
        if crate::preorder_stop::stops(&before, &after) {
            crate::preorder_stop::check(&transaction, principal, product.org_id).await?;
        }
        // Dòng sản phẩm đã khoá: mọi lệnh sửa biến thể của nó nối đuôi, ghi cả dòng không mất thay đổi của ai.
        let mut update = set_fields!(transaction.update::<VariantRow>(), after, VariantRow {
            sku => SKU,
            sku_key => SKU_KEY,
            barcode => BARCODE,
            option_key => OPTION_KEY,
            active => ACTIVE,
            sale_mode => SALE_MODE,
            preorder_available_on => PREORDER_AVAILABLE_ON,
            preorder_limit => PREORDER_LIMIT,
            preorder_ends_at => PREORDER_ENDS_AT,
            preorder_messages => PREORDER_MESSAGES,
            weight_grams => WEIGHT_GRAMS,
            net_quantity => NET_QUANTITY,
            net_unit => NET_UNIT,
            length_mm => LENGTH_MM,
            width_mm => WIDTH_MM,
            height_mm => HEIGHT_MM,
            image_media_id => IMAGE_MEDIA_ID,
            position => POSITION,
            updated_at => UPDATED_AT,
        })
        .filter(VariantRow::ID.eq(id));
        if let Some(expected) = expected {
            update = update.filter(VariantRow::UPDATED_AT.eq(expected));
        }
        let changed = update.exec().await.map_err(|error| variant_conflict(error, &checked))?;
        if changed == 0 {
            return Err(autoxide_kernel::version::changed());
        }
        let subject = events::product_subject(product.id);
        let event = events::VariantUpdated(Change::updated(
            snapshot(&before, product.org_id),
            snapshot(&after, product.org_id),
        ));
        self.outbox.record(&transaction, tenant, actor, subject.clone(), &event).await?;
        if before.preorder_available_on != after.preorder_available_on
            && before.sale_mode == "preorder"
        {
            let event = events::PreorderDateChanged(Change::updated(
                snapshot(&before, product.org_id),
                snapshot(&after, product.org_id),
            ));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        self.queue_products(&transaction, tenant, vec![product.id]).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá biến thể `id`; sản phẩm phải còn ít nhất một biến thể.
    pub(crate) async fn delete_variant(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let (row, product) = self.variant_for_write(&transaction, principal, id).await?;
        let count = transaction
            .find::<VariantRow>()
            .filter(VariantRow::PRODUCT_ID.eq(product.id))
            .count()
            .await?;
        if count <= 1 {
            return Err(errors::variant_required());
        }
        if crate::preorder_stop::deleting_stops(&row) {
            crate::preorder_stop::check(&transaction, principal, product.org_id).await?;
        }
        ensure_not_in_bundle(&transaction, &[id]).await?;
        transaction
            .delete::<BundleComponentRow>()
            .filter(BundleComponentRow::BUNDLE_VARIANT_ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<VariantRow>().filter(VariantRow::ID.eq(id)).exec().await?;
        transaction
            .delete::<VariantAttributeRow>()
            .filter(VariantAttributeRow::VARIANT_ID.eq(id))
            .exec()
            .await?;
        transaction
            .update::<ProductMediaRow>()
            .set(ProductMediaRow::VARIANT_ID, None::<Uuid>)
            .filter(ProductMediaRow::VARIANT_ID.eq(Some(id)))
            .exec()
            .await?;
        let event = events::VariantDeleted(Change::deleted(snapshot(&row, product.org_id)));
        self.outbox
            .record(&transaction, tenant, actor, events::product_subject(product.id), &event)
            .await?;
        self.touch(&transaction, tenant, actor, &product, None).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Biến thể theo SKU hay mã vạch, trong phạm vi đọc của người gọi.
    pub(crate) async fn find_variants_by_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        code: &str,
    ) -> Result<Vec<VariantRow>, Error> {
        let db = tenant.db();
        let read = db.read();
        let code = code.trim();
        let rows = read
            .find::<VariantRow>()
            .filter(
                Cond::any()
                    .with(VariantRow::SKU_KEY.eq(sku_key(code)))
                    .with(VariantRow::BARCODE.eq(Some(code.to_owned()))),
            )
            .all()
            .await?;
        let mut found = Vec::new();
        for row in rows {
            let Some(product) =
                read.find::<ProductRow>().filter(ProductRow::ID.eq(row.product_id)).one().await?
            else {
                continue;
            };
            if readable(principal, &read, &PRODUCTS_READ, product.org_id, || {
                errors::variant_not_found(row.id)
            })
            .await
            .is_ok()
            {
                found.push(row);
            }
        }
        Ok(found)
    }

    /// Thay cả tập thành phần của biến thể combo `id`. Combo không chứa combo khác, chính nó hay
    /// dịch vụ (`catalog.bundle_invalid`).
    pub(crate) async fn put_components(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        components: Vec<BundleComponent>,
    ) -> Result<Vec<BundleComponent>, Error> {
        self.require_feature(tenant, &BUNDLES_FEATURE).await?;
        let mut problems = Vec::new();
        if components.is_empty() || components.len() > MAX_COMPONENTS {
            problems.push(
                FieldError::new("components", "length", "must have 1 to {max} components")
                    .with_param("max", MAX_COMPONENTS),
            );
        }
        for (index, component) in components.iter().enumerate() {
            if !(1..=10_000).contains(&component.quantity) {
                problems.push(FieldError::new(
                    format!("components[{index}].quantity"),
                    "range",
                    "must be 1 to 10000",
                ));
            }
        }
        let mut seen = std::collections::HashSet::new();
        if components.iter().any(|component| !seen.insert(component.variant_id)) {
            problems.push(FieldError::new("components", "duplicate", "list each variant once"));
        }
        fail_if_any(problems)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let (row, product) = self.variant_for_write(&transaction, principal, id).await?;
        if parse_kind(&product.kind) != ProductKind::Bundle {
            return Err(errors::bundle_invalid());
        }
        let ids: Vec<Uuid> = components.iter().map(|component| component.variant_id).collect();
        if ids.contains(&row.id) {
            return Err(errors::bundle_invalid());
        }
        // Khoá biến thể thành phần: lệnh xoá biến thể (khoá nó rồi kiểm thành phần combo) đang chạy thì chờ nó xong
        // và thấy biến thể đã mất, thay vì ghi combo trỏ tới biến thể vừa xoá.
        let parts = transaction
            .find::<VariantRow>()
            .filter(VariantRow::ID.is_in(ids.clone()))
            .for_update()
            .order_asc(VariantRow::ID)
            .all()
            .await?;
        if let Some(missing) = ids.iter().find(|id| !parts.iter().any(|part| part.id == **id)) {
            return Err(errors::variant_not_found(*missing));
        }
        let product_ids: Vec<Uuid> = parts.iter().map(|part| part.product_id).collect();
        let products: Vec<(Uuid, String, Uuid)> = transaction
            .find::<ProductRow>()
            .filter(ProductRow::ID.is_in(product_ids))
            .select((ProductRow::ID, ProductRow::KIND, ProductRow::ORG_ID))
            .all()
            .await?;
        // Thành phần phải là hàng người gọi đọc được: không thì combo của nút B trỏ vào hàng của nút A, và nút A không
        // xoá được hàng của chính mình ("đang trong combo"). Ngoài phạm vi báo như không có.
        for part in &parts {
            if let Some((_, _, org)) =
                products.iter().find(|(product, _, _)| *product == part.product_id)
            {
                readable(principal, &transaction, &PRODUCTS_READ, *org, || {
                    errors::variant_not_found(part.id)
                })
                .await?;
            }
        }
        let kinds: HashMap<Uuid, String> =
            products.into_iter().map(|(product, kind, _)| (product, kind)).collect();
        let bad = parts.iter().any(|part| {
            matches!(
                kinds.get(&part.product_id).map(String::as_str),
                Some("bundle" | "service") | None
            )
        });
        if bad {
            return Err(errors::bundle_invalid());
        }
        transaction
            .delete::<BundleComponentRow>()
            .filter(BundleComponentRow::BUNDLE_VARIANT_ID.eq(id))
            .exec()
            .await?;
        for component in &components {
            let part = BundleComponentRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                bundle_variant_id: id,
                component_variant_id: component.variant_id,
                quantity: component.quantity,
            };
            transaction.insert(part).exec().await?;
        }
        self.touch(&transaction, tenant, actor, &product, None).await?;
        transaction.commit().await?;
        Ok(components)
    }

    /// Thành phần của các combo `variant_ids` (đọc, không kiểm quyền — dùng sau khi đã kiểm).
    pub(crate) async fn components_of(
        &self,
        tenant: &TenantContext,
        variant_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<BundleComponent>>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<BundleComponentRow>()
            .filter(BundleComponentRow::BUNDLE_VARIANT_ID.is_in(variant_ids.iter().copied()))
            .order_asc(BundleComponentRow::ID)
            .all()
            .await?;
        let mut out: HashMap<Uuid, Vec<BundleComponent>> = HashMap::new();
        for row in rows {
            out.entry(row.bundle_variant_id).or_default().push(BundleComponent {
                variant_id: row.component_variant_id,
                quantity: row.quantity,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{gtin_valid, sku_key};

    #[test]
    fn kiem_chu_so_gtin() {
        assert!(gtin_valid("8934563138165"));
        assert!(!gtin_valid("8934563138166"));
        assert!(gtin_valid("ABC-123"));
        assert!(gtin_valid("96385074"));
    }

    #[test]
    fn sku_so_khong_phan_biet_hoa_thuong_va_khoang_trang() {
        assert_eq!(sku_key(" ao-thun m "), "AO-THUNM");
    }
}

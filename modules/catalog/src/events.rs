//! Event module `catalog` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module; ghi
//! CÙNG transaction với thay đổi (luật kiến trúc 3). Tên event là hằng trong `api::events` để
//! module khác nghe đúng tên.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::api::events as names;

/// Một loại event: tên + payload.
macro_rules! event {
    ($kind:ident, $payload:ty, $name:expr) => {
        /// Payload of this event.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub $payload);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

/// A product, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProductSnapshot {
    /// The product.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The kind of product.
    pub kind: String,
    /// `draft`, `active`, `hidden` or `archived`.
    pub status: String,
    /// The tax category.
    pub tax_category: String,
    /// Warranty in months; `null` when it has none.
    pub warranty_months: Option<i32>,
    /// How ready the product is to be put on sale.
    pub readiness: String,
    /// The locale of the default texts.
    pub default_locale: String,
    /// When it last changed.
    pub updated_at: Timestamp,
}

/// A variant, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VariantSnapshot {
    /// The variant.
    pub id: Uuid,
    /// The organization unit of its product.
    pub org_id: Uuid,
    /// The product.
    pub product_id: Uuid,
    /// The stock-keeping unit code.
    pub sku: String,
    /// The barcode; `null` when it has none.
    pub barcode: Option<String>,
    /// Whether the variant can be sold.
    pub active: bool,
    /// `stock`, `backorder` or `preorder`.
    pub sale_mode: String,
    /// When a pre-order variant becomes available.
    pub preorder_available_on: Option<Date>,
    /// How many pre-orders are taken.
    pub preorder_limit: Option<i64>,
    /// Weight in grams.
    pub weight_grams: Option<i64>,
    /// When it last changed.
    pub updated_at: Timestamp,
}

/// A price list, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PriceListSnapshot {
    /// The price list.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The name.
    pub name: String,
    /// The currency of its prices.
    pub currency: String,
    /// Whether its prices include tax.
    pub tax_inclusive: bool,
    /// Who the list is for.
    pub audience: String,
    /// The customer group, when the list is for one group.
    pub customer_group: Option<String>,
    /// The priority among lists.
    pub priority: i32,
    /// Whether the list is in use.
    pub active: bool,
}

/// A price that was written.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct WrittenPrice {
    /// The variant.
    pub variant_id: Uuid,
    /// The price line.
    pub price_id: Uuid,
    /// Amount in minor units, as an integer string.
    pub amount: String,
    /// The currency code.
    pub currency: String,
    /// When the price starts to apply.
    pub valid_from: Timestamp,
    /// When it stops applying.
    pub valid_to: Option<Timestamp>,
}

/// Prices that were written to a list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PriceChangedSnapshot {
    /// The price list.
    pub price_list_id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The bulk price change that wrote them; absent for prices added by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_id: Option<Uuid>,
    /// The prices.
    pub prices: Vec<WrittenPrice>,
}

/// Prices that came into force.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PriceEffectiveSnapshot {
    /// The variants whose price came into force.
    pub variant_ids: Vec<Uuid>,
    /// Start of the period looked at.
    pub from: Timestamp,
    /// End of the period looked at.
    pub to: Timestamp,
}

/// A category, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CategoryFields {
    /// The category.
    pub id: Uuid,
    /// The parent category; `null` for a top-level one.
    pub parent_id: Option<Uuid>,
    /// How deep it is in the tree.
    pub depth: i32,
    /// Its position among siblings.
    pub position: i32,
    /// Whether it is shown.
    pub visible: bool,
}

/// The rules of a category changed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CategoryRulesChanged {
    /// The category.
    pub id: Uuid,
    /// Always `true`.
    pub rules_changed: bool,
}

/// A category: its attributes, or a note that its rules changed.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum CategorySnapshot {
    /// The category's attributes.
    Fields(CategoryFields),
    /// Its rules changed.
    RulesChanged(CategoryRulesChanged),
}

/// A collection, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CollectionFields {
    /// The kind of collection (`manual` or `rule`).
    pub kind: String,
    /// How its products are sorted.
    pub sort: String,
    /// The status of the collection.
    pub status: String,
    /// The organization unit that owns it.
    pub org_id: Uuid,
}

/// A collection that was given other products.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CollectionProducts {
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// How many products it holds now.
    pub products: usize,
}

/// A collection: its attributes, or a note that its products were replaced.
#[derive(Debug, Serialize, Schema)]
#[serde(untagged)]
pub(crate) enum CollectionSnapshot {
    /// The collection's attributes.
    Fields(CollectionFields),
    /// Its products were replaced.
    Products(CollectionProducts),
}

/// An import or export that finished.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TransferSnapshot {
    /// The transfer.
    pub transfer_id: Uuid,
    /// The organization unit that asked for it; `null` for the whole tenant.
    pub org_id: Option<Uuid>,
    /// The status of the transfer.
    pub status: String,
    /// Rows read or written.
    pub total_rows: i64,
    /// Rows that succeeded.
    pub ok_rows: i64,
    /// How many errors were found.
    pub error_count: usize,
}

/// A price shown on a product list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DisplayPrice {
    /// Amount in minor units, as an integer string.
    pub amount: String,
    /// The currency code.
    pub currency: String,
}

/// The price a product list shows for a product.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DisplayPriceSnapshot {
    /// The organization unit.
    pub org_id: Uuid,
    /// The product.
    pub product_id: Uuid,
    /// The price shown; `null` when the product shows none.
    pub price: Option<DisplayPrice>,
}

/// A download right that was given. Never carries the download token.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct GrantSnapshot {
    /// The grant.
    pub grant_id: Uuid,
    /// The digital file.
    pub asset_id: Uuid,
    /// The variant.
    pub variant_id: Uuid,
    /// The order line.
    pub order_line_id: Uuid,
    /// How many downloads are left.
    pub remaining: i64,
    /// When the right expires.
    pub expires_at: Timestamp,
}

/// Download rights given for a paid order.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DownloadsIssuedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit of the grants; `null` when they span several.
    pub org_id: Option<Uuid>,
    /// The buyer.
    pub buyer_id: Option<Uuid>,
    /// The grants.
    pub grants: Vec<GrantSnapshot>,
}

/// Download rights of an order that were revoked.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DownloadsRevokedSnapshot {
    /// The order.
    pub order_id: Uuid,
    /// The organization unit of the grants; `null` when they span several.
    pub org_id: Option<Uuid>,
    /// How many grants were revoked.
    pub revoked: u64,
    /// Why they were revoked.
    pub reason: String,
}

event!(ProductCreated, Change<ProductSnapshot>, names::PRODUCT_CREATED);
event!(ProductUpdated, Change<ProductSnapshot>, names::PRODUCT_UPDATED);
event!(ProductStatusChanged, Change<ProductSnapshot>, names::PRODUCT_STATUS_CHANGED);
event!(ProductArchived, Change<ProductSnapshot>, names::PRODUCT_ARCHIVED);
event!(ProductDeleted, Change<ProductSnapshot>, names::PRODUCT_DELETED);
event!(VariantCreated, Change<VariantSnapshot>, names::VARIANT_CREATED);
event!(VariantUpdated, Change<VariantSnapshot>, names::VARIANT_UPDATED);
event!(VariantDeleted, Change<VariantSnapshot>, names::VARIANT_DELETED);
event!(PriceChanged, Change<PriceChangedSnapshot>, names::PRICE_CHANGED);
event!(PriceEffective, Change<PriceEffectiveSnapshot>, names::PRICE_EFFECTIVE);
event!(CategoryChanged, Change<CategorySnapshot>, "catalog.category_changed");
event!(PreorderDateChanged, Change<VariantSnapshot>, "catalog.preorder_date_changed");
event!(PriceListChanged, Change<PriceListSnapshot>, "catalog.price_list_changed");
event!(CollectionChanged, Change<CollectionSnapshot>, "catalog.collection_changed");
event!(ImportCompleted, Change<TransferSnapshot>, "catalog.import_completed");
event!(DisplayPriceChanged, Change<DisplayPriceSnapshot>, names::DISPLAY_PRICE_CHANGED);
event!(ExportCompleted, Change<TransferSnapshot>, "catalog.export_completed");
event!(DownloadsIssued, Change<DownloadsIssuedSnapshot>, "catalog.downloads_issued");
event!(DownloadsRevoked, Change<DownloadsRevokedSnapshot>, "catalog.downloads_revoked");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<DownloadsIssued>(
            "Download rights of a digital product were given for a paid order (`after.grants`; \
             never the download token).",
        )
        .about_unit(),
        EventInfo::of::<DownloadsRevoked>(
            "Download rights of an order were revoked (order cancelled or refunded, or by staff).",
        )
        .about_unit(),
        EventInfo::of::<ProductCreated>("A product was created.").about_unit(),
        EventInfo::of::<ProductUpdated>("A product's details, texts or images changed.")
            .about_unit(),
        EventInfo::of::<ProductStatusChanged>(
            "A product's sale status changed (draft, active, inactive, archived).",
        )
        .about_unit(),
        EventInfo::of::<ProductArchived>("A product was archived.").about_unit(),
        EventInfo::of::<ProductDeleted>("A product that was never on sale was deleted.")
            .about_unit(),
        EventInfo::of::<VariantCreated>("A product variant was created.").about_unit(),
        EventInfo::of::<VariantUpdated>(
            "A variant's SKU, barcode, sale mode, size or weight changed.",
        )
        .about_unit(),
        EventInfo::of::<VariantDeleted>("A product variant was deleted.").about_unit(),
        EventInfo::of::<PriceChanged>(
            "Prices were added to a price list (price list, variant, new price, start).",
        )
        .about_unit(),
        EventInfo::of::<PriceEffective>(
            "A scheduled price started or a temporary price ended (variants, time window).",
        )
        .about_tenant(),
        EventInfo::of::<CategoryChanged>("A category was created, changed, moved or deleted.")
            .about_tenant(),
        EventInfo::of::<PriceListChanged>(
            "A price list was created or changed (name, priority, customer group, on / off).",
        )
        .about_unit(),
        EventInfo::of::<PreorderDateChanged>(
            "The expected availability date of a pre-order variant changed.",
        )
        .about_unit(),
        EventInfo::of::<DisplayPriceChanged>(
            "The public price of a product on a website changed (unit, product, price before and \
             after; `null` when not on sale there).",
        )
        .about_unit(),
        EventInfo::of::<ImportCompleted>(
            "A CSV import finished (status, rows read, rows written, error count).",
        )
        .about_unit(),
        EventInfo::of::<ExportCompleted>("A CSV export finished (status, rows written).")
            .about_unit(),
        EventInfo::of::<CollectionChanged>(
            "A product collection was created, changed, given other products or deleted.",
        )
        .about_unit(),
    ]
}

/// Chủ thể (subject) của event về sản phẩm `id`.
pub(crate) fn product_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("catalog.product:{id}"))
}

/// Chủ thể của event về bảng giá `id`.
pub(crate) fn price_list_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("catalog.price_list:{id}"))
}

/// Chủ thể của event về danh mục `id`.
pub(crate) fn category_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("catalog.category:{id}"))
}

/// Chủ thể của event về bộ sưu tập `id`.
pub(crate) fn collection_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("catalog.collection:{id}"))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn value<T: Serialize>(payload: &T) -> Value {
        serde_json::to_value(payload).unwrap()
    }

    #[test]
    fn moi_event_co_schema_payload() {
        for event in all() {
            assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
        }
    }

    /// Payload có kiểu phải cho ra đúng JSON như khi còn dựng bằng `json!` (hợp đồng với module khác).
    #[test]
    fn payload_giu_nguyen_json() {
        let (id, org, other) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let at = Timestamp::now();
        // Danh mục: thuộc tính, hoặc ghi chú đổi quy tắc.
        let fields = CategorySnapshot::Fields(CategoryFields {
            id,
            parent_id: None,
            depth: 0,
            position: 1,
            visible: true,
        });
        assert_eq!(
            value(&CategoryChanged(Change::created(fields))),
            json!({"after": {"id": id, "parent_id": null, "depth": 0, "position": 1, "visible": true}})
        );
        let rules =
            CategorySnapshot::RulesChanged(CategoryRulesChanged { id, rules_changed: true });
        assert_eq!(
            value(&CategoryChanged(Change::created(rules))),
            json!({"after": {"id": id, "rules_changed": true}})
        );
        // Bộ sưu tập: thuộc tính (`before` có khi sửa, vắng khi tạo), hoặc số sản phẩm.
        let collection = |status: &str| {
            CollectionSnapshot::Fields(CollectionFields {
                kind: "manual".to_owned(),
                sort: "newest".to_owned(),
                status: status.to_owned(),
                org_id: org,
            })
        };
        let collection_json = |status: &str| json!({"kind": "manual", "sort": "newest", "status": status, "org_id": org});
        assert_eq!(
            value(&CollectionChanged(Change::updated(collection("draft"), collection("active")))),
            json!({"before": collection_json("draft"), "after": collection_json("active")})
        );
        assert_eq!(
            value(&CollectionChanged(Change::created(CollectionSnapshot::Products(
                CollectionProducts { org_id: org, products: 3 }
            )))),
            json!({"after": {"org_id": org, "products": 3}})
        );
        // Giá: `change_id` chỉ có khi đổi giá hàng loạt.
        let price = || WrittenPrice {
            variant_id: id,
            price_id: other,
            amount: "1200".to_owned(),
            currency: "VND".to_owned(),
            valid_from: at,
            valid_to: None,
        };
        let price_json = json!({"variant_id": id, "price_id": other, "amount": "1200",
            "currency": "VND", "valid_from": at, "valid_to": null});
        let by_hand = PriceChangedSnapshot {
            price_list_id: id,
            org_id: org,
            change_id: None,
            prices: vec![price()],
        };
        assert_eq!(
            value(&PriceChanged(Change::created(by_hand))),
            json!({"after": {"price_list_id": id, "org_id": org, "prices": [price_json]}})
        );
        let bulk = PriceChangedSnapshot {
            price_list_id: id,
            org_id: org,
            change_id: Some(other),
            prices: vec![price()],
        };
        assert_eq!(
            value(&PriceChanged(Change::created(bulk))),
            json!({"after": {"price_list_id": id, "org_id": org, "change_id": other,
                "prices": [price_json]}})
        );
        assert_eq!(
            value(&PriceEffective(Change::created(PriceEffectiveSnapshot {
                variant_ids: vec![id],
                from: at,
                to: at,
            }))),
            json!({"after": {"variant_ids": [id], "from": at, "to": at}})
        );
        // Giá hiển thị: `price` có thể `null`.
        let shown = |price: Option<DisplayPrice>| DisplayPriceSnapshot {
            org_id: org,
            product_id: id,
            price,
        };
        let change = Change::updated(
            shown(None),
            shown(Some(DisplayPrice { amount: "5".to_owned(), currency: "VND".to_owned() })),
        );
        assert_eq!(
            value(&DisplayPriceChanged(change)),
            json!({"before": {"org_id": org, "product_id": id, "price": null},
                   "after": {"org_id": org, "product_id": id,
                             "price": {"amount": "5", "currency": "VND"}}})
        );
        // Quyền tải: `org_id` là `null` khi đơn có nhiều đơn vị.
        let issued = DownloadsIssuedSnapshot {
            order_id: id,
            org_id: None,
            buyer_id: Some(other),
            grants: vec![GrantSnapshot {
                grant_id: id,
                asset_id: other,
                variant_id: id,
                order_line_id: other,
                remaining: 3,
                expires_at: at,
            }],
        };
        assert_eq!(
            value(&DownloadsIssued(Change::created(issued))),
            json!({"after": {"order_id": id, "org_id": null, "buyer_id": other, "grants": [
                {"grant_id": id, "asset_id": other, "variant_id": id, "order_line_id": other,
                 "remaining": 3, "expires_at": at}]}})
        );
        let revoked = DownloadsRevokedSnapshot {
            order_id: id,
            org_id: Some(org),
            revoked: 2,
            reason: "refunded".to_owned(),
        };
        assert_eq!(
            value(&DownloadsRevoked(Change::created(revoked))),
            json!({"after": {"order_id": id, "org_id": org, "revoked": 2, "reason": "refunded"}})
        );
        let transfer = TransferSnapshot {
            transfer_id: id,
            org_id: None,
            status: "done".to_owned(),
            total_rows: 10,
            ok_rows: 9,
            error_count: 1,
        };
        assert_eq!(
            value(&ImportCompleted(Change::created(transfer))),
            json!({"after": {"transfer_id": id, "org_id": null, "status": "done",
                "total_rows": 10, "ok_rows": 9, "error_count": 1}})
        );
        let variant = VariantSnapshot {
            id,
            org_id: org,
            product_id: other,
            sku: "SKU".to_owned(),
            barcode: None,
            active: true,
            sale_mode: "stock".to_owned(),
            preorder_available_on: None,
            preorder_limit: None,
            weight_grams: Some(5),
            updated_at: at,
        };
        assert_eq!(
            value(&VariantDeleted(Change::deleted(variant))),
            json!({"before": {"id": id, "org_id": org, "product_id": other, "sku": "SKU",
                "barcode": null, "active": true, "sale_mode": "stock",
                "preorder_available_on": null, "preorder_limit": null, "weight_grams": 5,
                "updated_at": at}})
        );
        let product = ProductSnapshot {
            id,
            org_id: org,
            kind: "physical".to_owned(),
            status: "draft".to_owned(),
            tax_category: "standard".to_owned(),
            warranty_months: None,
            readiness: "incomplete".to_owned(),
            default_locale: "vi".to_owned(),
            updated_at: at,
        };
        assert_eq!(
            value(&ProductCreated(Change::created(product))),
            json!({"after": {"id": id, "org_id": org, "kind": "physical", "status": "draft",
                "tax_category": "standard", "warranty_months": null, "readiness": "incomplete",
                "default_locale": "vi", "updated_at": at}})
        );
        let list = PriceListSnapshot {
            id,
            org_id: org,
            name: "Retail".to_owned(),
            currency: "VND".to_owned(),
            tax_inclusive: true,
            audience: "everyone".to_owned(),
            customer_group: None,
            priority: 0,
            active: true,
        };
        assert_eq!(
            value(&PriceListChanged(Change::created(list))),
            json!({"after": {"id": id, "org_id": org, "name": "Retail", "currency": "VND",
                "tax_inclusive": true, "audience": "everyone", "customer_group": null,
                "priority": 0, "active": true}})
        );
    }
}

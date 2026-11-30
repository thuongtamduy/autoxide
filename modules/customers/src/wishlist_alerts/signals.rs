//! Tín hiệu từ `catalog` (giá) và `inventory` (tồn) → hàng đợi báo yêu thích. Event chỉ là tín hiệu:
//! đọc lại giá / tồn hiện tại theo lô, không tin số trong event đến trễ hay đến lại. Không gửi ở đây.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, Sub, TenantKey, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;
use uuid::Uuid;

use super::{BACK_IN_STOCK, PRICE_DROP, cooling, dropped};
use crate::entity::{wishlist_alert_queue, wishlist_alert_setting, wishlist_item};
use crate::service::{CustomersService, now};

/// Hồ sơ đang bật loại `kind` (câu con, để lọc dòng yêu thích trong database).
// Câu con dựng từ handle đọc của khách: kernel tự lọc theo khách của handle.
fn enabled(read: &TenantRead<'_>, kind: &str) -> Sub<wishlist_alert_setting::Model, Uuid> {
    let column = if kind == BACK_IN_STOCK {
        wishlist_alert_setting::Model::BACK_IN_STOCK
    } else {
        wishlist_alert_setting::Model::PRICE_DROP
    };
    read.sub(wishlist_alert_setting::Model::PROFILE_ID).filter(column.eq(true))
}

impl CustomersService {
    /// Ghi (hay cập nhật) một dòng hàng đợi.
    async fn enqueue_alert(
        &self,
        tenant: &TenantContext,
        row: &wishlist_item::Model,
        kind: &str,
        variant: Option<Uuid>,
        price: Option<Money>,
    ) -> Result<(), Error> {
        // Một câu ghi: transaction ngắn.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(wishlist_alert_queue::Model {
                tenant_id: TenantKey::new(tenant.id()),
                profile_id: row.profile_id,
                product_id: row.product_id,
                variant_key: row.variant_key.clone(),
                kind: kind.to_owned(),
                variant_id: variant,
                price_minor: price.map(|money| money.minor()),
                currency: price.map(|money| money.currency().code().to_owned()),
                queued_at: now(),
            })
            .on_conflict_update(
                [
                    wishlist_alert_queue::Model::TENANT_ID.key(),
                    wishlist_alert_queue::Model::PROFILE_ID.key(),
                    wishlist_alert_queue::Model::PRODUCT_ID.key(),
                    wishlist_alert_queue::Model::VARIANT_KEY.key(),
                    wishlist_alert_queue::Model::KIND.key(),
                ],
                [
                    wishlist_alert_queue::Model::VARIANT_ID.updated(),
                    wishlist_alert_queue::Model::PRICE_MINOR.updated(),
                    wishlist_alert_queue::Model::CURRENCY.updated(),
                ],
            )
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Giá của các sản phẩm `products` có thể đã đổi: dòng yêu thích của người bật `price_drop` giảm
    /// đủ ngưỡng so với mốc → xếp hàng. Chưa có mốc / khác tiền tệ → đặt mốc, không báo.
    pub(crate) async fn price_signal(
        &self,
        tenant: &TenantContext,
        products: &[Uuid],
    ) -> Result<u64, Error> {
        let Some(catalog) = &self.catalog else { return Ok(0) };
        let at = now();
        let mut queued = 0;
        let db = tenant.db();
        let read = db.read();
        for chunk in products.chunks(autoxide_catalog::api::MAX_IDS) {
            let rows = read
                .find::<wishlist_item::Model>()
                .filter(wishlist_item::Model::PRODUCT_ID.is_in(chunk.iter().copied()))
                .filter(wishlist_item::Model::PROFILE_ID.in_sub(enabled(&read, PRICE_DROP)))
                .all()
                .await?;
            let variants: Vec<Uuid> = rows
                .iter()
                .filter_map(|row| row.variant_id)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mut prices = autoxide_catalog::api::DisplayPrices::default();
            for part in variants.chunks(autoxide_catalog::api::MAX_IDS) {
                let found = catalog.display_prices(tenant, &[], part).await?;
                prices.variants.extend(found.variants);
            }
            prices.products = catalog.display_prices(tenant, chunk, &[]).await?.products;
            for row in &rows {
                let current = match row.variant_id {
                    Some(variant) => prices.variants.get(&variant),
                    None => prices.products.get(&row.product_id),
                };
                let Some(current) = current.copied() else { continue };
                let baseline = match (row.baseline_price_minor, row.baseline_currency.as_deref()) {
                    (Some(minor), Some(currency)) if currency == current.currency().code() => minor,
                    _ => {
                        self.set_baseline(tenant, row, current, false).await?;
                        continue;
                    }
                };
                if dropped(current.minor(), baseline, self.config.price_drop_min_bp)
                    && !cooling(row.price_drop_alerted_at, at)
                {
                    self.enqueue_alert(tenant, row, PRICE_DROP, row.variant_id, Some(current))
                        .await?;
                    queued += 1;
                }
            }
        }
        Ok(queued)
    }

    /// Biến thể `variant` vừa có hàng lại: dòng theo biến thể đó và dòng theo sản phẩm của nó, của
    /// người bật `back_in_stock`, trừ người đã tự đăng ký báo có hàng ở `inventory` (một lần có hàng
    /// một tin, D-237).
    pub(crate) async fn stock_signal(
        &self,
        tenant: &TenantContext,
        variant: Uuid,
    ) -> Result<u64, Error> {
        let Some(inventory) = &self.inventory else { return Ok(0) };
        let product = match &self.catalog {
            Some(catalog) => catalog
                .variants(tenant, &[variant], None)
                .await?
                .first()
                .map(|snapshot| snapshot.product_id),
            None => None,
        };
        let mut matches = Cond::any().with(wishlist_item::Model::VARIANT_ID.eq(Some(variant)));
        if let Some(product) = product {
            matches = matches.with(
                Cond::all()
                    .with(wishlist_item::Model::PRODUCT_ID.eq(product))
                    .with(wishlist_item::Model::VARIANT_KEY.eq(String::new())),
            );
        }
        let db = tenant.db();
        let read = db.read();
        let rows = read
            .find::<wishlist_item::Model>()
            .filter(matches)
            .filter(wishlist_item::Model::PROFILE_ID.in_sub(enabled(&read, BACK_IN_STOCK)))
            .all()
            .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        let owners: HashMap<Uuid, Uuid> = read
            .find::<wishlist_alert_setting::Model>()
            .filter(
                wishlist_alert_setting::Model::PROFILE_ID
                    .is_in(rows.iter().map(|row| row.profile_id)),
            )
            .all()
            .await?
            .into_iter()
            .map(|setting| (setting.profile_id, setting.user_id))
            .collect();
        let at = now();
        let mut queued = 0;
        for row in &rows {
            let Some(user) = owners.get(&row.profile_id) else { continue };
            if cooling(row.back_in_stock_alerted_at, at) {
                continue;
            }
            if inventory.restock_alerts_of(tenant, *user, &[variant]).await?.contains(&variant) {
                continue;
            }
            self.enqueue_alert(tenant, row, BACK_IN_STOCK, Some(variant), None).await?;
            queued += 1;
        }
        Ok(queued)
    }
}

/// ID trong một mảng JSON (`["…", …]`), bỏ phần không phải UUID.
fn ids(value: &Value) -> Vec<Uuid> {
    value
        .as_array()
        .map(|items| {
            items.iter().filter_map(|item| item.as_str()?.parse().ok()).collect::<Vec<Uuid>>()
        })
        .unwrap_or_default()
}

/// Bên nghe event giá của `catalog` và tồn của `inventory`.
pub(crate) struct AlertSignals(pub Arc<CustomersService>);

impl AlertSignals {
    /// Biến thể → sản phẩm (qua `catalog`).
    async fn products_of(
        &self,
        tenant: &TenantContext,
        variants: Vec<Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        let Some(catalog) = &self.0.catalog else { return Ok(Vec::new()) };
        let mut products = BTreeSet::new();
        for chunk in variants.chunks(autoxide_catalog::api::MAX_IDS) {
            for snapshot in catalog.variants(tenant, chunk, None).await? {
                products.insert(snapshot.product_id);
            }
        }
        Ok(products.into_iter().collect())
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for AlertSignals {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        use autoxide_catalog::api::events as catalog;
        let tenant = &event.tenant;
        let after = &event.payload["after"];
        let products = match event.name.as_str() {
            catalog::DISPLAY_PRICE_CHANGED => {
                after["product_id"].as_str().and_then(|id| id.parse().ok()).into_iter().collect()
            }
            catalog::PRICE_CHANGED => {
                let variants = after["prices"]
                    .as_array()
                    .map(|prices| {
                        prices
                            .iter()
                            .filter_map(|price| price["variant_id"].as_str()?.parse().ok())
                            .collect()
                    })
                    .unwrap_or_default();
                self.products_of(tenant, variants).await?
            }
            catalog::PRICE_EFFECTIVE => {
                self.products_of(tenant, ids(&after["variant_ids"])).await?
            }
            autoxide_inventory::api::events::LEVEL_CHANGED => {
                let before = event.payload["before"]["available"].as_i64().unwrap_or(0);
                let now_available = after["available"].as_i64().unwrap_or(0);
                if before <= 0
                    && now_available > 0
                    && let Some(variant) =
                        after["variant_id"].as_str().and_then(|id| id.parse().ok())
                {
                    self.0.stock_signal(tenant, variant).await?;
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.0.price_signal(tenant, &products).await?;
        Ok(())
    }
}

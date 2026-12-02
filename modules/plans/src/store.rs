//! Mua thuê bao trong ứng dụng qua App Store và Google Play (bước 69 P4).
//!
//! - Nhà vận hành nối mã sản phẩm của cửa hàng với một gói (`plans_store_product`).
//! - App của khách mua trong cửa hàng rồi gửi bằng chứng mua lên (`POST /plans/store/purchases`):
//!   kiểm với cửa hàng qua `dyn StorePurchases` (kernel), gắn chuỗi thuê bao của cửa hàng với khách
//!   (`plans_store_purchase`), rồi đặt thuê bao của khách lên gói đó tới lúc cửa hàng nói hết hạn.
//! - Cửa hàng báo gia hạn, hết hạn, hoàn tiền qua webhook có chữ ký
//!   (`POST /plans/store/notifications/{store}`); mỗi thông báo chỉ xử lý một lần
//!   (`plans_store_notification`).
//!
//! Thuê bao do cửa hàng thu tiền không có giá của nhà vận hành (`price_id` rỗng: không lập kỳ thanh
//! toán, không hoá đơn) và luôn `cancel_at_period_end`: cửa hàng không báo gia hạn thì vòng đời tự
//! huỷ khi hết kỳ — không bao giờ thành gói miễn phí. Hoàn tiền / thu hồi: huỷ ngay (chỉ đọc).
//! Tiền do Apple / Google thu và giữ.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::{AllTenantsTx, Executor, Handle, Queries as _};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{DEFAULT_TENANT, TenantId};
use autoxide_kernel::unstable::store::{AppStore, PurchaseState, StorePurchase, StorePurchases};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{plan, subscription};
use crate::events;
use crate::service::{
    PlansService, invalid_transition, key, now, plan_not_active, plan_not_found,
    saved_subscription, subscription_json,
};

pub(crate) mod entity {
    pub(crate) mod product {
        use autoxide_kernel::db::Record;
        use autoxide_kernel::time::Timestamp;
        use uuid::Uuid;

        #[derive(Record, Clone, Debug, PartialEq, Eq)]
        #[record(table = "plans_store_product", scope = global)]
        pub struct Model {
            #[record(primary_key)]
            pub id: Uuid,
            /// `app_store` hay `google_play`.
            pub store: String,
            pub product_id: String,
            pub plan_id: Uuid,
            pub created_at: Timestamp,
            pub updated_at: Timestamp,
        }
    }

    pub(crate) mod purchase {
        use autoxide_kernel::db::{Record, TenantKey};
        use autoxide_kernel::time::Timestamp;
        use uuid::Uuid;

        #[derive(Record, Clone, Debug, PartialEq, Eq)]
        #[record(table = "plans_store_purchase", scope = tenant)]
        pub struct Model {
            #[record(primary_key)]
            pub id: Uuid,
            pub tenant_id: TenantKey,
            pub store: String,
            /// Mã gốc của chuỗi thuê bao ở cửa hàng: một chuỗi chỉ gắn với một khách.
            pub original_transaction_id: String,
            pub transaction_id: String,
            pub product_id: String,
            /// `active`, `expired`, `refunded` hay `revoked`.
            pub state: String,
            pub expires_at: Option<Timestamp>,
            pub sandbox: bool,
            pub created_at: Timestamp,
            pub updated_at: Timestamp,
        }
    }

    pub(crate) mod notification {
        use autoxide_kernel::db::Record;
        use autoxide_kernel::time::Timestamp;
        use uuid::Uuid;

        #[derive(Record, Clone, Debug, PartialEq, Eq)]
        #[record(table = "plans_store_notification", scope = global)]
        pub struct Model {
            #[record(primary_key)]
            pub id: Uuid,
            pub store: String,
            pub notification_id: String,
            pub received_at: Timestamp,
        }
    }
}

use entity::{notification, product, purchase};

/// Bảng của phần này (mặt điều khiển, như mọi bảng `plans_*`).
pub(crate) const TABLES: [&str; 3] =
    ["plans_store_product", "plans_store_purchase", "plans_store_notification"];

fn state_name(state: PurchaseState) -> &'static str {
    match state {
        PurchaseState::Active => "active",
        PurchaseState::Expired => "expired",
        PurchaseState::Refunded => "refunded",
        PurchaseState::Revoked => "revoked",
    }
}

pub(crate) fn unknown_store(store: &str) -> Error {
    Error::not_found(
        "plans.store_unknown",
        "There is no app store `{store}`; use `app_store` or `google_play`.",
    )
    .with_param("store", store)
}

fn store_unavailable(store: AppStore) -> Error {
    Error::unavailable(
        "plans.store_unavailable",
        "Purchases through `{store}` are not set up on this server.",
    )
    .with_param("store", store.as_str())
}

fn product_unknown(store: AppStore, product: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "plans.store_product_unknown",
        "Product `{product}` of `{store}` is not linked to a plan. The operator links it with \
         `PUT /api/v1/plans/store/products/{store}/{product}`.",
    )
    .with_param("store", store.as_str())
    .with_param("product", product)
}

fn purchase_taken() -> Error {
    Error::conflict(
        "plans.store_purchase_taken",
        "This purchase already pays for another tenant's subscription.",
    )
}

fn purchase_inactive() -> Error {
    Error::conflict(
        "plans.store_purchase_inactive",
        "The store says this purchase is no longer active (expired, refunded or revoked).",
    )
}

pub(crate) fn store_billed() -> Error {
    Error::conflict(
        "plans.store_billed",
        "This subscription is paid through an app store: change, cancel or resume it in the store.",
    )
}

impl PlansService {
    fn store(&self, store: AppStore) -> Result<Arc<dyn StorePurchases>, Error> {
        self.stores
            .iter()
            .find(|connector| connector.store() == store)
            .cloned()
            .ok_or_else(|| store_unavailable(store))
    }

    /// Nối sản phẩm `product_id` của cửa hàng `store` với gói chính `plan_id` (thay nối cũ).
    pub(crate) async fn link_store_product(
        &self,
        store: AppStore,
        product_id: &str,
        plan_id: Uuid,
    ) -> Result<product::Model, Error> {
        let product_id = product_id.trim();
        if product_id.is_empty() || product_id.chars().count() > 200 {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "product_id",
                "length",
                "must be 1 to 200 characters",
            )]));
        }
        let transaction = self.control.begin_write().await?;
        let chosen = transaction
            .find::<plan::Model>()
            .filter(plan::Model::ID.eq(plan_id))
            .one()
            .await?
            .ok_or_else(|| plan_not_found(plan_id))?;
        if chosen.kind != "base" {
            return Err(crate::service::addon_not_allowed(&chosen.code));
        }
        let at = now();
        transaction
            .insert(product::Model {
                id: Uuid::now_v7(),
                store: store.as_str().to_owned(),
                product_id: product_id.to_owned(),
                plan_id,
                created_at: at,
                updated_at: at,
            })
            .on_conflict_update(
                [product::Model::STORE.key(), product::Model::PRODUCT_ID.key()],
                [product::Model::PLAN_ID.updated(), product::Model::UPDATED_AT.updated()],
            )
            .exec()
            .await?;
        let row = find_product(&transaction, store, product_id).await?;
        transaction.commit().await?;
        row.ok_or_else(|| Error::internal("store product vanished"))
    }

    /// Mọi sản phẩm đã nối, theo cửa hàng và mã.
    /// Sản phẩm đã nối, theo mã sản phẩm của cửa hàng rồi ID (cùng mã ở App Store và Google Play
    /// đứng cạnh nhau); keyset trong database (index `plans_store_product_page_idx`).
    pub(crate) async fn store_products(
        &self,
        page: &PageRequest,
    ) -> Result<Page<product::Model>, Error> {
        self.control
            .read()
            .find::<product::Model>()
            .page_by(
                product::Model::PRODUCT_ID,
                |row| row.product_id.clone(),
                product::Model::ID,
                page,
            )
            .await
    }

    /// Bỏ nối sản phẩm (thuê bao đang chạy giữ gói cũ tới hết kỳ).
    pub(crate) async fn unlink_store_product(
        &self,
        store: AppStore,
        product_id: &str,
    ) -> Result<(), Error> {
        // Transaction ghi ngắn (trước đây câu autocommit).
        let transaction = self.control.begin_write().await?;
        transaction
            .delete::<product::Model>()
            .filter(product::Model::STORE.eq(store.as_str().to_owned()))
            .filter(product::Model::PRODUCT_ID.eq(product_id.to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Khách `tenant` gửi bằng chứng mua `proof` của cửa hàng `store`: kiểm với cửa hàng rồi đặt
    /// thuê bao. Gửi lại cùng giao dịch không cấp thêm gì.
    pub(crate) async fn claim_store_purchase(
        &self,
        actor: Actor,
        tenant: TenantId,
        store: AppStore,
        proof: &str,
    ) -> Result<(), Error> {
        if tenant == DEFAULT_TENANT {
            return Err(crate::service::platform_exempt());
        }
        // Gọi cửa hàng NGOÀI transaction ghi (luật dữ liệu).
        let purchase = self.store(store)?.verify(proof).await?;
        if purchase.state != PurchaseState::Active
            || purchase.expires_at.is_some_and(|end| end <= now())
        {
            return Err(purchase_inactive());
        }
        self.apply_store_purchase(actor, Some(tenant), &purchase).await
    }

    /// Thông báo máy chủ của cửa hàng `store` (đã kiểm chữ ký): áp trạng thái mới. Thông báo đã xử
    /// lý, hay của giao dịch không gắn với khách nào, thì bỏ qua.
    pub(crate) async fn store_notification(
        &self,
        store: AppStore,
        headers: &axum::http::HeaderMap,
        body: &[u8],
    ) -> Result<(), Error> {
        let notification = self.store(store)?.notification(headers, body).await?;
        if notification.purchase.store != store {
            return Err(autoxide_kernel::unstable::store::signature_invalid());
        }
        // Đánh dấu đã nhận trong transaction ghi ngắn (trước đây câu autocommit), commit trước khi xử lý.
        let transaction = self.control.begin_write().await?;
        let fresh = transaction
            .insert(notification::Model {
                id: Uuid::now_v7(),
                store: store.as_str().to_owned(),
                notification_id: notification.id.clone(),
                received_at: now(),
            })
            .on_conflict_do_nothing([
                notification::Model::STORE.key(),
                notification::Model::NOTIFICATION_ID.key(),
            ])
            .exec()
            .await?;
        transaction.commit().await?;
        if fresh == 0 {
            tracing::info!(store = store.as_str(), "store notification received again; skipped");
            return Ok(());
        }
        let applied =
            self.apply_store_purchase(Actor::system(), None, &notification.purchase).await;
        if applied.is_err() {
            // Xử lý hỏng: quên thông báo để cửa hàng gửi lại thì làm lại.
            let transaction = self.control.begin_write().await?;
            transaction
                .delete::<notification::Model>()
                .filter(notification::Model::STORE.eq(store.as_str().to_owned()))
                .filter(notification::Model::NOTIFICATION_ID.eq(notification.id))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        applied
    }

    /// Ghi giao dịch và đặt thuê bao theo nó. `tenant`: khách gửi bằng chứng (lần đầu gắn chuỗi);
    /// `None`: thông báo của cửa hàng — dùng khách đã gắn, chưa gắn ai thì bỏ qua.
    async fn apply_store_purchase(
        &self,
        actor: Actor,
        tenant: Option<TenantId>,
        bought: &StorePurchase,
    ) -> Result<(), Error> {
        let at = now();
        // Chuỗi thuê bao của cửa hàng có thể đã gắn với khách khác: tìm trên mọi khách.
        let transaction = self.every("apply a store purchase").begin_write().await?;
        let existing = transaction
            .find::<purchase::Model>()
            .for_update()
            .filter(purchase::Model::STORE.eq(bought.store.as_str().to_owned()))
            .filter(
                purchase::Model::ORIGINAL_TRANSACTION_ID.eq(bought.original_transaction_id.clone()),
            )
            .one()
            .await?;
        let owner = match (&existing, tenant) {
            (Some(row), Some(tenant)) if row.tenant_id != key(tenant) => {
                return Err(purchase_taken());
            }
            (Some(row), _) => TenantId::from_uuid(row.tenant_id.as_uuid()),
            (None, Some(tenant)) => tenant,
            (None, None) => {
                tracing::info!(
                    store = bought.store.as_str(),
                    "store notification for an unknown purchase; skipped"
                );
                return Ok(());
            }
        };
        let linked = find_product(&transaction, bought.store, &bought.product_id).await?;
        let plan_id = match (&linked, bought.state) {
            (Some(row), _) => Some(row.plan_id),
            (None, PurchaseState::Active) => {
                return Err(product_unknown(bought.store, &bought.product_id));
            }
            (None, _) => None,
        };
        match &existing {
            // Ghi mọi cột đổi được (như `ActiveModel` cũ đặt đủ cột); `tenant_id` không đổi (chuỗi đã gắn khách này).
            Some(row) => {
                transaction
                    .update::<purchase::Model>()
                    .set(purchase::Model::STORE, bought.store.as_str().to_owned())
                    .set(
                        purchase::Model::ORIGINAL_TRANSACTION_ID,
                        bought.original_transaction_id.clone(),
                    )
                    .set(purchase::Model::TRANSACTION_ID, bought.transaction_id.clone())
                    .set(purchase::Model::PRODUCT_ID, bought.product_id.clone())
                    .set(purchase::Model::STATE, state_name(bought.state).to_owned())
                    .set(purchase::Model::EXPIRES_AT, bought.expires_at)
                    .set(purchase::Model::SANDBOX, bought.sandbox)
                    .set(purchase::Model::CREATED_AT, row.created_at)
                    .set(purchase::Model::UPDATED_AT, at)
                    .filter(purchase::Model::ID.eq(row.id))
                    .filter(purchase::Model::TENANT_ID.eq(key(owner)))
                    .exec()
                    .await?;
            }
            None => {
                transaction
                    .insert(purchase::Model {
                        id: Uuid::now_v7(),
                        tenant_id: key(owner),
                        store: bought.store.as_str().to_owned(),
                        original_transaction_id: bought.original_transaction_id.clone(),
                        transaction_id: bought.transaction_id.clone(),
                        product_id: bought.product_id.clone(),
                        state: state_name(bought.state).to_owned(),
                        expires_at: bought.expires_at,
                        sandbox: bought.sandbox,
                        created_at: at,
                        updated_at: at,
                    })
                    .exec()
                    .await?;
            }
        }
        self.set_store_subscription(&transaction, actor, owner, bought, plan_id, at).await?;
        transaction.commit().await?;
        self.cache.forget(owner);
        tracing::info!(tenant_id = %owner, store = bought.store.as_str(), state = state_name(bought.state), "store purchase applied");
        Ok(())
    }

    /// Đặt thuê bao của `tenant` theo giao dịch `bought` (trong transaction của bên gọi).
    async fn set_store_subscription(
        &self,
        connection: &AllTenantsTx,
        actor: Actor,
        tenant: TenantId,
        bought: &StorePurchase,
        plan_id: Option<Uuid>,
        at: Timestamp,
    ) -> Result<(), Error> {
        let subject = format!("plans.subscription:{tenant}");
        let current = crate::lifecycle::lock_subscription(connection, tenant).await?;
        let active = bought.state == PurchaseState::Active;
        let end = bought.expires_at.unwrap_or(at + Duration::from_hours(24 * 36500));
        match (current, active) {
            (None, false) => return Ok(()),
            (None, true) => {
                let plan_id =
                    plan_id.ok_or_else(|| Error::internal("active purchase without a plan"))?;
                check_store_plan(connection, plan_id).await?;
                let row = subscription::Model {
                    id: Uuid::now_v7(),
                    tenant_id: key(tenant),
                    plan_id,
                    price_id: None,
                    status: "active".to_owned(),
                    current_period_start: at,
                    current_period_end: end,
                    trial_ends_at: None,
                    grace_ends_at: None,
                    suspended_at: None,
                    canceled_at: None,
                    delete_after: None,
                    cancel_at_period_end: true,
                    scheduled_plan_id: None,
                    scheduled_price_id: None,
                    trial_used: false,
                    billing_email: None,
                    created_at: at,
                    updated_at: at,
                };
                connection.insert(row.clone()).exec().await?;
                let event = events::SubscriptionCreated(json!({
                    "tenant_id": tenant, "subscription": subscription_json(&row), "store": bought.store.as_str(),
                }));
                self.record(connection, actor, subject.clone(), &event).await?;
            }
            (Some(sub), _) if sub.status == "deleted" => {
                return Err(invalid_transition(&sub.status));
            }
            (Some(sub), true) => {
                let plan_id =
                    plan_id.ok_or_else(|| Error::internal("active purchase without a plan"))?;
                if plan_id != sub.plan_id {
                    check_store_plan(connection, plan_id).await?;
                }
                let before = subscription_json(&sub);
                let from = sub.status.clone();
                let renewing =
                    sub.status == "active" && sub.price_id.is_none() && sub.cancel_at_period_end;
                let mut row = connection
                    .update::<subscription::Model>()
                    .set(subscription::Model::PLAN_ID, plan_id)
                    .set(subscription::Model::PRICE_ID, None)
                    .set(subscription::Model::STATUS, "active".to_owned());
                if !renewing {
                    row = row.set(subscription::Model::CURRENT_PERIOD_START, at);
                }
                let row = saved_subscription(
                    row.set(subscription::Model::CURRENT_PERIOD_END, end)
                        .set(subscription::Model::CANCEL_AT_PERIOD_END, true)
                        .set(subscription::Model::SCHEDULED_PLAN_ID, None)
                        .set(subscription::Model::SCHEDULED_PRICE_ID, None)
                        .set(subscription::Model::GRACE_ENDS_AT, None)
                        .set(subscription::Model::SUSPENDED_AT, None)
                        .set(subscription::Model::CANCELED_AT, None)
                        .set(subscription::Model::DELETE_AFTER, None)
                        .set(subscription::Model::UPDATED_AT, at)
                        .filter(subscription::Model::ID.eq(sub.id))
                        .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
                        .returning()
                        .await?,
                )?;
                let event = events::SubscriptionPlanChanged(json!({
                    "tenant_id": tenant, "before": before, "after": subscription_json(&row), "store": bought.store.as_str(),
                }));
                self.record(connection, actor, subject.clone(), &event).await?;
                self.status_event(connection, actor, &subject, tenant, &from, &row.status).await?;
            }
            (Some(sub), false) => {
                let from = sub.status.clone();
                let revoke =
                    matches!(bought.state, PurchaseState::Refunded | PurchaseState::Revoked);
                if from == "canceled" || !(revoke || sub.price_id.is_none()) {
                    return Ok(());
                }
                let retention = connection
                    .find::<plan::Model>()
                    .filter(plan::Model::ID.eq(sub.plan_id))
                    .one()
                    .await?
                    .map_or(30, |row| row.retention_days);
                let mut row = connection.update::<subscription::Model>();
                if revoke {
                    // Hoàn tiền / thu hồi: thôi quyền dùng ngay (chỉ đọc, giữ dữ liệu).
                    row = row
                        .set(subscription::Model::STATUS, "canceled".to_owned())
                        .set(subscription::Model::CANCELED_AT, Some(at))
                        .set(
                            subscription::Model::DELETE_AFTER,
                            Some(at + Duration::from_hours(24 * (i64::from(retention)))),
                        );
                } else {
                    // Hết hạn, không gia hạn: vòng đời huỷ khi hết kỳ.
                    row = row
                        .set(subscription::Model::CANCEL_AT_PERIOD_END, true)
                        .set(subscription::Model::CURRENT_PERIOD_END, end.min(at));
                }
                let row = saved_subscription(
                    row.set(subscription::Model::UPDATED_AT, at)
                        .filter(subscription::Model::ID.eq(sub.id))
                        .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
                        .returning()
                        .await?,
                )?;
                self.status_event(connection, actor, &subject, tenant, &from, &row.status).await?;
            }
        }
        let event = events::EntitlementsChanged(json!({ "tenant_id": tenant }));
        self.record(connection, actor, subject, &event).await
    }

    async fn status_event<C: Executor>(
        &self,
        connection: &C,
        actor: Actor,
        subject: &str,
        tenant: TenantId,
        from: &str,
        to: &str,
    ) -> Result<(), Error> {
        if from == to {
            return Ok(());
        }
        let event =
            events::SubscriptionStatusChanged(json!({"tenant_id": tenant, "from": from, "to": to}));
        self.record(connection, actor, subject.to_owned(), &event).await
    }

    /// Khách tự đổi / huỷ / tiếp tục thuê bao: thuê bao đang do cửa hàng thu tiền thì phải làm trong
    /// cửa hàng (`plans.store_billed`) — không thì "tiếp tục" thành gói không ai thu tiền.
    pub(crate) async fn ensure_not_store_billed(&self, tenant: TenantId) -> Result<(), Error> {
        let read = self.every("check whether a tenant is billed by an app store").read();
        let bought = read
            .find::<purchase::Model>()
            .filter(purchase::Model::TENANT_ID.eq(key(tenant)))
            .one()
            .await?;
        if bought.is_none() {
            return Ok(());
        }
        // Thuê bao không có giá của nhà vận hành mà khách từng mua qua cửa hàng: kể cả khi giao
        // dịch đã hết hạn / hoàn tiền, "tiếp tục" ở đây sẽ thành gói miễn phí — mua lại trong cửa hàng.
        let sub = read
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
            .one()
            .await?;
        match sub {
            Some(sub) if sub.price_id.is_none() => Err(store_billed()),
            _ => Ok(()),
        }
    }

    /// Giao dịch cửa hàng của `tenant`, mới trước.
    /// Giao dịch mua của khách `tenant`, đổi gần nhất trước (theo `updated_at` rồi ID, mặc định
    /// `desc`); keyset trong database (index `plans_store_purchase_page_idx`). Dòng được cửa hàng cập
    /// nhật trong lúc duyệt có thể nhảy trang — như mọi danh sách sắp theo giá trị đổi được.
    pub(crate) async fn store_purchases(
        &self,
        tenant: TenantId,
        page: &PageRequest,
    ) -> Result<Page<purchase::Model>, Error> {
        self.every("list the store purchases of a tenant")
            .read()
            .find::<purchase::Model>()
            .filter(purchase::Model::TENANT_ID.eq(key(tenant)))
            .page_by(purchase::Model::UPDATED_AT, |row| row.updated_at, purchase::Model::ID, page)
            .await
    }
}

/// Sản phẩm `product_id` của cửa hàng `store` đã nối, nếu có.
async fn find_product<H: Handle>(
    connection: &H,
    store: AppStore,
    product_id: &str,
) -> Result<Option<product::Model>, Error> {
    connection
        .find::<product::Model>()
        .filter(product::Model::STORE.eq(store.as_str().to_owned()))
        .filter(product::Model::PRODUCT_ID.eq(product_id.to_owned()))
        .one()
        .await
}

/// Gói `plan_id` phải còn bán.
async fn check_store_plan<H: Handle>(connection: &H, plan_id: Uuid) -> Result<(), Error> {
    let chosen = connection
        .find::<plan::Model>()
        .filter(plan::Model::ID.eq(plan_id))
        .one()
        .await?
        .ok_or_else(|| plan_not_found(plan_id))?;
    if chosen.status != "active" {
        return Err(plan_not_active(&chosen.code));
    }
    Ok(())
}

/// Migration của phần mua trong ứng dụng.
pub(crate) fn migration() -> Box<dyn autoxide_kernel::migration::prelude::MigrationTrait> {
    Box::new(CreateStore)
}

struct CreateStore;

mod create {
    use autoxide_kernel::migration::prelude::*;

    impl MigrationName for super::CreateStore {
        fn name(&self) -> &str {
            "m0015_create_store"
        }
    }

    async fn index(
        manager: &SchemaManager<'_>,
        table: &str,
        name: &str,
        columns: &[&str],
        unique: bool,
    ) -> Result<(), DbErr> {
        let mut index = Index::create();
        index.name(name).table(Alias::new(table));
        for column in columns {
            index.col(Alias::new(*column));
        }
        if unique {
            index.unique();
        }
        manager.create_index(index.to_owned()).await
    }

    #[async_trait::async_trait]
    impl MigrationTrait for super::CreateStore {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            manager
                .create_table(
                    Table::create()
                        .table("plans_store_product")
                        .col(schema::pk_uuid("id"))
                        .col(schema::string_len("store", 16))
                        .col(schema::string_len("product_id", 200))
                        .col(schema::uuid("plan_id"))
                        .col(schema::timestamp_with_time_zone("created_at"))
                        .col(schema::timestamp_with_time_zone("updated_at"))
                        .to_owned(),
                )
                .await?;
            index(
                manager,
                "plans_store_product",
                "plans_store_product_unique",
                &["store", "product_id"],
                true,
            )
            .await?;
            manager
                .create_table(
                    Table::create()
                        .table("plans_store_purchase")
                        .col(schema::pk_uuid("id"))
                        .col(schema::uuid("tenant_id"))
                        .col(schema::string_len("store", 16))
                        .col(schema::string_len("original_transaction_id", 200))
                        .col(schema::string_len("transaction_id", 200))
                        .col(schema::string_len("product_id", 200))
                        .col(schema::string_len("state", 16))
                        .col(schema::timestamp_with_time_zone_null("expires_at"))
                        .col(schema::boolean("sandbox"))
                        .col(schema::timestamp_with_time_zone("created_at"))
                        .col(schema::timestamp_with_time_zone("updated_at"))
                        .to_owned(),
                )
                .await?;
            index(
                manager,
                "plans_store_purchase",
                "plans_store_purchase_unique",
                &["store", "original_transaction_id"],
                true,
            )
            .await?;
            index(
                manager,
                "plans_store_purchase",
                "plans_store_purchase_tenant_idx",
                &["tenant_id", "state"],
                false,
            )
            .await?;
            manager
                .create_table(
                    Table::create()
                        .table("plans_store_notification")
                        .col(schema::pk_uuid("id"))
                        .col(schema::string_len("store", 16))
                        .col(schema::string_len("notification_id", 200))
                        .col(schema::timestamp_with_time_zone("received_at"))
                        .to_owned(),
                )
                .await?;
            index(
                manager,
                "plans_store_notification",
                "plans_store_notification_unique",
                &["store", "notification_id"],
                true,
            )
            .await
        }

        async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            for table in super::TABLES.iter().rev() {
                manager.drop_table(Table::drop().table(Alias::new(*table)).to_owned()).await?;
            }
            Ok(())
        }
    }
}

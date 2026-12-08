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

use autoxide_kernel::db::{AllTenantsTx, Executor, Handle, Queries as _, is_unique_violation};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::store::{AppStore, PurchaseState, StorePurchase, StorePurchases};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use uuid::Uuid;

use crate::entity::{plan, subscription};
use crate::events::{self, SubscriptionSnapshot};
use crate::service::{
    PlansService, invalid_transition, key, now, plan_not_active, plan_not_found, saved_subscription,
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

fn sandbox_purchase() -> Error {
    Error::conflict(
        "plans.store_sandbox_purchase",
        "This purchase was made in the store's test environment, which nobody pays for; this server does not \
         accept test purchases. The operator sets `AUTOXIDE_PLANS_STORE_SANDBOX=true` while the store reviews the app.",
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
        // Giao dịch ở môi trường thử của cửa hàng (TestFlight, tài khoản thử) không ai trả tiền: chỉ nhận khi nhà vận
        // hành bật `AUTOXIDE_PLANS_STORE_SANDBOX` (lúc cửa hàng duyệt app) — không thì là gói trả tiền miễn phí.
        if purchase.sandbox && !self.store_sandbox {
            return Err(sandbox_purchase());
        }
        match self.apply_store_purchase(actor, Some(tenant), &purchase, None).await {
            // Hai lần gửi cùng chuỗi đồng thời: lần sau chèn trùng dòng mua (unique) — chạy lại, giờ thấy dòng đã có
            // (cùng khách: như gửi lại; khách khác: `store_purchase_taken`), không trả 500.
            Err(error) if is_unique_violation(&error) => {
                self.apply_store_purchase(actor, Some(tenant), &purchase, None).await
            }
            other => other,
        }
    }

    /// Thông báo máy chủ của cửa hàng `store` (đã kiểm chữ ký): áp trạng thái mới. Thông báo đã xử
    /// lý, hay của giao dịch không gắn với khách nào, thì bỏ qua.
    pub(crate) async fn store_notification(
        &self,
        store: AppStore,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<(), Error> {
        let notification = self.store(store)?.notification(headers, body).await?;
        if notification.purchase.store != store {
            return Err(autoxide_kernel::unstable::store::signature_invalid());
        }
        // Dấu "đã nhận" ghi trong cùng transaction với việc áp thông báo: hỏng giữa chừng thì cả hai cùng mất, cửa
        // hàng gửi lại thì làm lại (trước đây dấu commit trước, chết giữa chừng là mất thông báo mãi).
        let marker = (store, notification.id.as_str());
        self.apply_store_purchase(Actor::system(), None, &notification.purchase, Some(marker)).await
    }

    /// Ghi giao dịch và đặt thuê bao theo nó. `tenant`: khách gửi bằng chứng (lần đầu gắn chuỗi);
    /// `None`: thông báo của cửa hàng — dùng khách đã gắn, chưa gắn ai thì bỏ qua.
    async fn apply_store_purchase(
        &self,
        actor: Actor,
        tenant: Option<TenantId>,
        bought: &StorePurchase,
        marker: Option<(AppStore, &str)>,
    ) -> Result<(), Error> {
        let at = now();
        // Chuỗi thuê bao của cửa hàng có thể đã gắn với khách khác: tìm trên mọi khách.
        let transaction = self.every(&crate::cross_tenant::STORE_PURCHASES)?.begin_write().await?;
        if let Some((store, id)) = marker {
            let fresh = transaction
                .insert(notification::Model {
                    id: Uuid::now_v7(),
                    store: store.as_str().to_owned(),
                    notification_id: id.to_owned(),
                    received_at: at,
                })
                .on_conflict_do_nothing([
                    notification::Model::STORE.key(),
                    notification::Model::NOTIFICATION_ID.key(),
                ])
                .exec()
                .await?;
            if fresh == 0 {
                transaction.rollback().await?;
                tracing::info!(
                    store = store.as_str(),
                    "store notification received again; skipped"
                );
                return Ok(());
            }
        }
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
        if let Some(row) = &existing
            && superseded(row, bought)
        {
            transaction.commit().await?;
            tracing::info!(tenant_id = %owner, store = bought.store.as_str(), "store purchase older than the one recorded; skipped");
            return Ok(());
        }
        // Giao dịch thử qua thông báo (chuỗi đã nhận lúc cờ bật, cửa hàng gia hạn thử sau khi tắt): không áp.
        if marker.is_some() && bought.sandbox && !self.store_sandbox {
            transaction.commit().await?;
            tracing::info!(tenant_id = %owner, store = bought.store.as_str(), "store test-environment notification skipped: test purchases are not accepted");
            return Ok(());
        }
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
        let mut voided = Vec::new();
        if self.governs_subscription(&transaction, owner, tenant.is_none(), bought, at).await? {
            voided = self
                .set_store_subscription(&transaction, actor, owner, bought, plan_id, at)
                .await?;
        } else {
            tracing::info!(tenant_id = %owner, store = bought.store.as_str(), "store purchase recorded; it does not pay for the current subscription");
        }
        transaction.commit().await?;
        self.cache.forget(owner);
        for period in voided {
            self.cancel_period_payments(period).await;
        }
        tracing::info!(tenant_id = %owner, store = bought.store.as_str(), state = state_name(bought.state), "store purchase applied");
        Ok(())
    }

    /// Giao dịch `bought` có đang trả tiền cho thuê bao của `tenant` không (thuê bao không lưu chuỗi nào trả cho nó):
    /// - thông báo của cửa hàng (`notified`) mà thuê bao đang do nhà vận hành thu tiền (có `price_id`) → không: chuỗi cũ
    ///   hoàn tiền / hết hạn / gia hạn không được huỷ hay đổi thuê bao khách đang trả qua cổng;
    /// - khách còn một chuỗi khác đang hiệu lực, hết hạn muộn hơn → không: chuỗi đó trả cho thuê bao (đổi máy, mua lại).
    async fn governs_subscription(
        &self,
        connection: &AllTenantsTx,
        tenant: TenantId,
        notified: bool,
        bought: &StorePurchase,
        at: Timestamp,
    ) -> Result<bool, Error> {
        // Khoá thuê bao trước khi đọc các chuỗi khác (cả khi khách tự gửi): thông báo của chuỗi khác chạy song song đợi.
        let sub = crate::lifecycle::lock_subscription(connection, tenant).await?;
        if notified && sub.is_some_and(|sub| sub.price_id.is_some()) {
            return Ok(false);
        }
        // Chuỗi không còn hiệu lực (hết hạn, hoàn tiền, thu hồi) chỉ trả tới bây giờ, dù hạn cũ của nó muộn hơn.
        let mine = match bought.state {
            PurchaseState::Active => bought.expires_at.unwrap_or(at),
            _ => at,
        };
        let others = connection
            .find::<purchase::Model>()
            .filter(purchase::Model::TENANT_ID.eq(key(tenant)))
            .filter(purchase::Model::STATE.eq(state_name(PurchaseState::Active).to_owned()))
            .all()
            .await?;
        Ok(!others.iter().any(|row| {
            !(row.store == bought.store.as_str()
                && row.original_transaction_id == bought.original_transaction_id)
                && row.expires_at.is_none_or(|end| end > mine && end > at)
        }))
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
    ) -> Result<Vec<Uuid>, Error> {
        let subject = format!("plans.subscription:{tenant}");
        let mut voided = Vec::new();
        let current = crate::lifecycle::lock_subscription(connection, tenant).await?;
        let active = bought.state == PurchaseState::Active;
        let end = bought.expires_at.unwrap_or(at + Duration::from_hours(24 * 36500));
        match (current, active) {
            (None, false) => return Ok(voided),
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
                let event = events::SubscriptionCreated {
                    tenant_id: tenant.as_uuid(),
                    subscription: SubscriptionSnapshot::of(&row),
                    store: Some(bought.store.as_str().to_owned()),
                };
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
                // Cửa hàng thu tiền từ nay: kỳ còn mở của nhà vận hành (kỳ đầu, gia hạn, tỉ lệ) không còn đòi — không
                // để job coi là nợ (khoá khách đã trả cửa hàng) hay nhắc trả lần hai.
                voided = self.void_open_periods(connection, &sub).await?;
                let before = SubscriptionSnapshot::of(&sub);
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
                let event = events::SubscriptionPlanChanged {
                    tenant_id: tenant.as_uuid(),
                    before,
                    after: SubscriptionSnapshot::of(&row),
                    store: Some(bought.store.as_str().to_owned()),
                    scheduled: None,
                };
                self.record(connection, actor, subject.clone(), &event).await?;
                self.status_event(connection, actor, &subject, tenant, &from, &row.status).await?;
            }
            (Some(sub), false) => {
                let from = sub.status.clone();
                let revoke =
                    matches!(bought.state, PurchaseState::Refunded | PurchaseState::Revoked);
                if from == "canceled" || !(revoke || sub.price_id.is_none()) {
                    return Ok(voided);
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
        let event = events::EntitlementsChanged { tenant_id: tenant.as_uuid() };
        self.record(connection, actor, subject, &event).await?;
        Ok(voided)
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
        let event = events::SubscriptionStatusChanged {
            tenant_id: tenant.as_uuid(),
            from: from.to_owned(),
            to: to.to_owned(),
        };
        self.record(connection, actor, subject.to_owned(), &event).await
    }

    /// Khách tự đổi / huỷ / tiếp tục thuê bao: thuê bao đang do cửa hàng thu tiền thì phải làm trong
    /// cửa hàng (`plans.store_billed`) — không thì "tiếp tục" thành gói không ai thu tiền.
    pub(crate) async fn ensure_not_store_billed(&self, tenant: TenantId) -> Result<(), Error> {
        // Chốt chặn trước lệnh ghi: bản mới nhất (giao dịch vừa gắn mà bản sao chưa thấy vẫn phải chặn).
        let read = self.control.tenant(tenant).read_latest();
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
        self.control
            .tenant(tenant)
            .read()
            .find::<purchase::Model>()
            .filter(purchase::Model::TENANT_ID.eq(key(tenant)))
            .page_by(purchase::Model::UPDATED_AT, |row| row.updated_at, purchase::Model::ID, page)
            .await
    }
}

/// Giao dịch `bought` đã cũ so với dòng mua `row` đang lưu của cùng chuỗi (thông báo đến trễ, gửi lại, bằng chứng cũ):
/// - cùng giao dịch: đã hoàn tiền / thu hồi thì bản "còn hiệu lực" hay "hết hạn" của nó đến sau là cũ — không mở lại;
/// - giao dịch khác: chỉ cũ khi dòng đang lưu còn hiệu lực, cùng sản phẩm, và hạn của `bought` sớm hơn (gia hạn cũ, hết hạn
///   hay hoàn tiền của kỳ trước). Mua lại sau khi hoàn tiền / hết hạn, hay đổi sản phẩm (nâng / hạ gói trong cửa hàng —
///   cùng chuỗi, hạn có thể sớm hơn) luôn áp.
fn superseded(row: &purchase::Model, bought: &StorePurchase) -> bool {
    if row.transaction_id == bought.transaction_id {
        return matches!(row.state.as_str(), "refunded" | "revoked")
            && matches!(bought.state, PurchaseState::Active | PurchaseState::Expired);
    }
    row.state == state_name(PurchaseState::Active)
        && row.product_id == bought.product_id
        && matches!((row.expires_at, bought.expires_at), (Some(stored), Some(sent)) if sent < stored)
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

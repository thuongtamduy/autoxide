//! Giữ chân người mua (bước 47 mục 5): danh sách yêu thích (gộp danh sách của trình duyệt khi đăng
//! nhập), sản phẩm vừa xem, nhắc giỏ bỏ dở.
//!
//! Nhắc giỏ là tin QUẢNG CÁO (NĐ 91/2020/NĐ-CP — cần đối chiếu văn bản gốc): chỉ lên lịch khi người
//! mua có đồng ý `marketing` trong sổ đồng ý của `compliance`, kiểm lại ngay trước khi gửi, dừng ngay
//! khi rút đồng ý hay khi người đó đặt đơn; `notifications` áp khung giờ và link huỷ nhận.

use autoxide_kernel::time::Duration;
use std::sync::Arc;

use autoxide_compliance::api::{ConsentKey, ConsentSubject};
use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Recipient,
};
use autoxide_orders::api::events as orders;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{cart_reminder, recent_view, reminder_rule, wishlist_item};
use crate::events::{CartReminderSent, CartReminderSnapshot};
use crate::profiles::subject;
use crate::service::{CustomersService, now};
use autoxide_kernel::event::Change;

pub(crate) const SEND_CART_REMINDER: &str = "customers.send_cart_reminder";
pub(crate) const PURGE_RECENT_VIEWS: &str = "customers.purge_recent_views";

const SCHEDULED: &str = "scheduled";
const SENT: &str = "sent";
const CANCELLED: &str = "cancelled";
const SKIPPED: &str = "skipped_no_consent";

/// Tin nhắc giỏ: quảng cáo, chỉ gửi khi có đồng ý.
pub(crate) const CART_REMINDER: NotificationKind = NotificationKind::new(
    Category::Marketing,
    &[Channel::Email, Channel::Zns, Channel::WebPush, Channel::MobilePush, Channel::InApp],
    NotificationTemplate::new(
        "customers.cart_reminder",
        "You left items in your cart",
        "The items you chose are still waiting in your cart. Finish your order when you are ready.",
        "Items waiting in your cart",
    ),
);

fn wishlist_full(max: u64) -> Error {
    Error::new(
        ErrorKind::Validation,
        "customers.wishlist_full",
        "A wishlist holds at most {max} products.",
    )
    .with_param("max", max)
}

fn marketing() -> ConsentKey {
    ConsentKey::new("marketing", "", "")
}

/// Một dòng yêu thích người mua gửi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WishlistEntry {
    pub product_id: Uuid,
    pub variant_id: Option<Uuid>,
}

fn variant_key(variant: Option<Uuid>) -> String {
    variant.map(|id| id.to_string()).unwrap_or_default()
}

impl CustomersService {
    /// Một trang yêu thích của người mua, thêm gần nhất trước (theo ID: UUIDv7 cấp lúc thêm, cùng lúc với
    /// `added_at`; dòng cũ được cấp theo thứ tự `added_at` ở migration `m0013`), keyset trong database
    /// (index `customers_wishlist_items_page`).
    pub(crate) async fn wishlist_page(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        page: &PageRequest,
    ) -> Result<Page<wishlist_item::Model>, Error> {
        let profile = self.me(tenant, user).await?;
        tenant
            .db()
            .read()
            .find::<wishlist_item::Model>()
            .filter(wishlist_item::Model::PROFILE_ID.eq(profile.id))
            .page_keyed(wishlist_item::Model::ID, |row| row.id.unwrap_or_default(), page)
            .await
    }

    /// Cả danh sách sau khi thêm / gộp (trả về cho `POST`): có trần `wishlist_max` lúc ghi, đọc bằng
    /// `ORDER BY` + `LIMIT` trong SQL.
    pub(crate) async fn wishlist(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Vec<wishlist_item::Model>, Error> {
        let profile = self.me(tenant, user).await?;
        tenant
            .db()
            .read()
            .find::<wishlist_item::Model>()
            .filter(wishlist_item::Model::PROFILE_ID.eq(profile.id))
            .order_desc(wishlist_item::Model::ID)
            .limit(self.config.wishlist_max)
            .all()
            .await
    }

    /// Thêm các dòng vào danh sách (bỏ trùng). `strict`: vượt trần → lỗi; không thì thêm tới trần
    /// rồi thôi (gộp danh sách của trình duyệt).
    pub(crate) async fn add_to_wishlist(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        entries: &[WishlistEntry],
        strict: bool,
    ) -> Result<Vec<wishlist_item::Model>, Error> {
        let profile = self.me(tenant, user).await?;
        let transaction = tenant.db().begin_write().await?;
        // `count()` trả `i64` (không bao giờ âm); so với trần kiểu `u64`.
        let mut count = u64::try_from(
            transaction
                .find::<wishlist_item::Model>()
                .filter(wishlist_item::Model::PROFILE_ID.eq(profile.id))
                .count()
                .await?,
        )
        .unwrap_or(0);
        for entry in entries {
            let key = variant_key(entry.variant_id);
            let exists = transaction
                .find::<wishlist_item::Model>()
                .filter(wishlist_item::Model::PROFILE_ID.eq(profile.id))
                .filter(wishlist_item::Model::PRODUCT_ID.eq(entry.product_id))
                .filter(wishlist_item::Model::VARIANT_KEY.eq(key.clone()))
                .exists()
                .await?;
            if exists {
                continue;
            }
            if count >= self.config.wishlist_max {
                if strict {
                    return Err(wishlist_full(self.config.wishlist_max));
                }
                break;
            }
            transaction
                .insert(wishlist_item::Model {
                    id: Some(Uuid::now_v7()),
                    tenant_id: TenantKey::new(tenant.id()),
                    profile_id: profile.id,
                    product_id: entry.product_id,
                    variant_key: key,
                    variant_id: entry.variant_id,
                    added_at: now(),
                    baseline_price_minor: None,
                    baseline_currency: None,
                    baseline_at: None,
                    back_in_stock_alerted_at: None,
                    price_drop_alerted_at: None,
                })
                .on_conflict_do_nothing([
                    wishlist_item::Model::TENANT_ID.key(),
                    wishlist_item::Model::PROFILE_ID.key(),
                    wishlist_item::Model::PRODUCT_ID.key(),
                    wishlist_item::Model::VARIANT_KEY.key(),
                ])
                .exec()
                .await?;
            count += 1;
        }
        transaction.commit().await?;
        // Giá mốc cho báo giảm giá: đọc `catalog` sau commit. Lỗi đọc giá không làm hỏng
        // việc thêm; mốc được đặt ở lần đầu thấy giá.
        if let Err(error) = self.fill_baselines(tenant, profile.id).await {
            tracing::warn!(error = %error, "wishlist baseline prices not read");
        }
        self.wishlist(tenant, user).await
    }

    /// Bỏ sản phẩm (mọi biến thể) khỏi danh sách.
    pub(crate) async fn remove_from_wishlist(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        product: Uuid,
    ) -> Result<(), Error> {
        let profile = self.me(tenant, user).await?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<wishlist_item::Model>()
            .filter(wishlist_item::Model::PROFILE_ID.eq(profile.id))
            .filter(wishlist_item::Model::PRODUCT_ID.eq(product))
            .exec()
            .await?;
        transaction.commit().await
    }

    pub(crate) async fn recently_viewed(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        page: &PageRequest,
    ) -> Result<Page<recent_view::Model>, Error> {
        // Không (còn) đồng ý: không trả lịch sử xem, kể cả dòng lưu trước khi cần đồng ý.
        if !self.recent_views_allowed(tenant, user).await? {
            // Danh sách rỗng (không đọc database): `page_of` cho đúng dạng trang.
            return autoxide_kernel::pagination::page_of(
                Vec::new(),
                |row: &recent_view::Model| row.product_id.to_string(),
                page,
            );
        }
        let profile = self.me(tenant, user).await?;
        let db = tenant.db();
        let read = db.read();
        let select = read
            .find::<recent_view::Model>()
            .filter(recent_view::Model::PROFILE_ID.eq(profile.id))
            .filter(
                recent_view::Model::VIEWED_AT
                    .gte(now() - Duration::from_hours(24 * self.config.recent_views_days)),
            );
        // Theo lúc xem rồi sản phẩm (duy nhất trong danh sách của một hồ sơ: khoá chính tenant, hồ sơ, sản
        // phẩm), keyset trong database (index `customers_recent_views_page`). Số dòng đã có trần lúc ghi
        // (`record_view` giữ tối đa `recent_views_max`). Xem lại một sản phẩm đưa nó lên đầu: trong lúc
        // duyệt nó có thể nhảy trang — chấp nhận, như mọi danh sách sắp theo giá trị đổi được.
        select
            .page_by_keyed(
                recent_view::Model::VIEWED_AT,
                |row| row.viewed_at,
                recent_view::Model::PRODUCT_ID,
                |row| row.product_id,
                page,
            )
            .await
    }

    /// Ghi một lần xem (xem lại: đưa lên đầu); giữ tối đa `RECENT_VIEWS_MAX` sản phẩm. Chỉ khi người mua đồng ý
    /// `customers.recently_viewed` (lịch sử xem là dữ liệu nhạy cảm, xem `recent_views.rs`); không thì không lưu gì,
    /// trả `false`.
    pub(crate) async fn record_view(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        product: Uuid,
    ) -> Result<bool, Error> {
        if !self.recent_views_allowed(tenant, user).await? {
            return Ok(false);
        }
        let profile = self.me(tenant, user).await?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(recent_view::Model {
                tenant_id: TenantKey::new(tenant.id()),
                profile_id: profile.id,
                product_id: product,
                viewed_at: now(),
            })
            .on_conflict_update(
                [
                    recent_view::Model::TENANT_ID.key(),
                    recent_view::Model::PROFILE_ID.key(),
                    recent_view::Model::PRODUCT_ID.key(),
                ],
                [recent_view::Model::VIEWED_AT.updated()],
            )
            .exec()
            .await?;
        let all: Vec<(Uuid, autoxide_kernel::time::Timestamp)> = transaction
            .find::<recent_view::Model>()
            .filter(recent_view::Model::PROFILE_ID.eq(profile.id))
            .select((recent_view::Model::PRODUCT_ID, recent_view::Model::VIEWED_AT))
            .order_desc(recent_view::Model::VIEWED_AT)
            .all()
            .await?;
        let old: Vec<Uuid> = all
            .into_iter()
            .skip(usize::try_from(self.config.recent_views_max).unwrap_or(50))
            .map(|(id, _)| id)
            .collect();
        if !old.is_empty() {
            transaction
                .delete::<recent_view::Model>()
                .filter(recent_view::Model::PROFILE_ID.eq(profile.id))
                .filter(recent_view::Model::PRODUCT_ID.is_in(old))
                .exec()
                .await?;
        }
        transaction.commit().await?;
        // Người mua rút đồng ý đúng lúc đang ghi (event rút đã chạy trước khi dòng này commit): hỏi lại, xoá nếu đã rút.
        if !self.recent_views_allowed(tenant, user).await? {
            self.forget_views_of(tenant, user).await?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Xoá lần xem cũ hơn `RECENT_VIEWS_DAYS` của mọi khách trong database (job hằng ngày).
    pub(crate) async fn purge_recent_views(&self, all: AllTenants<'_>) -> Result<u64, Error> {
        purge_recent_views(self.config.recent_views_days, all).await
    }

    // --- Nhắc giỏ bỏ dở ----------------------------------------------------------------------

    pub(crate) async fn add_reminder_rule(
        &self,
        tenant: &TenantContext,
        delays: Vec<i64>,
        enabled: bool,
    ) -> Result<reminder_rule::Model, Error> {
        let mut problems = Vec::new();
        if delays.is_empty()
            || delays.len() > 5
            || delays.iter().any(|minutes| !(15..=10_080).contains(minutes))
        {
            problems.push(autoxide_kernel::error::FieldError::new(
                "delays_minutes",
                "invalid",
                "must be 1 to 5 delays of 15 to 10080 minutes",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let mut delays = delays;
        delays.sort_unstable();
        delays.dedup();
        let at = now();
        let rule = reminder_rule::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            delays_minutes: json!(delays).to_string(),
            enabled,
            effective_from: at,
            created_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(rule.clone()).exec().await?;
        transaction.commit().await?;
        Ok(rule)
    }

    pub(crate) async fn reminder_rules(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<reminder_rule::Model>, Error> {
        // Mỗi phiên bản có hiệu lực từ lúc tạo (`effective_from` = `created_at`, đặt cùng lúc sinh id
        // UUIDv7), nên thứ tự id là thứ tự hiệu lực: keyset theo id (index `customers_reminder_rules_page`).
        tenant.db().read().find::<reminder_rule::Model>().page(reminder_rule::Model::ID, page).await
    }

    async fn has_marketing_consent(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<bool, Error> {
        match &self.consents {
            Some(consents) => {
                consents.is_granted(tenant.id(), &ConsentSubject::User(user), &marketing()).await
            }
            None => Ok(false),
        }
    }

    /// `orders.cart_abandoned`: lên lịch nhắc theo quy tắc hiện hành — chỉ khi có đồng ý.
    async fn cart_abandoned(&self, tenant: &TenantContext, after: &Value) -> Result<(), Error> {
        let (Some(cart), Some(user)) = (
            after["cart_id"].as_str().and_then(|id| id.parse::<Uuid>().ok()),
            after["buyer_user_id"].as_str().and_then(|id| id.parse::<Uuid>().ok()),
        ) else {
            // Khách vãng lai: không có đồng ý ghi trong sổ — không nhắc.
            return Ok(());
        };
        let Some(rule) = tenant
            .db()
            .read()
            .find::<reminder_rule::Model>()
            .filter(reminder_rule::Model::EFFECTIVE_FROM.lte(now()))
            .order_desc(reminder_rule::Model::EFFECTIVE_FROM)
            .one()
            .await?
            .filter(|rule| rule.enabled)
        else {
            return Ok(());
        };
        let org = after["org_id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok())
            .map_or_else(|| root_of(tenant.id()), OrgId::from_uuid);
        let profile = self.profile_for_user(tenant, user, org, Actor::system()).await?;
        let consent = self.has_marketing_consent(tenant, user).await?;
        let delays: Vec<i64> = serde_json::from_str(&rule.delays_minutes).unwrap_or_default();
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let rows: Vec<(i32, i64)> = if consent {
            delays
                .iter()
                .enumerate()
                .map(|(step, minutes)| (i32::try_from(step).unwrap_or(0) + 1, *minutes))
                .collect()
        } else {
            vec![(0, 0)]
        };
        for (step, minutes) in rows {
            let run_at = at + Duration::from_mins(minutes);
            let inserted = transaction
                .insert(cart_reminder::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    cart_id: cart,
                    profile_id: profile.id,
                    user_id: user,
                    step,
                    run_at,
                    status: if consent { SCHEDULED } else { SKIPPED }.to_owned(),
                    created_at: at,
                    updated_at: at,
                })
                .on_conflict_do_nothing([
                    cart_reminder::Model::TENANT_ID.key(),
                    cart_reminder::Model::CART_ID.key(),
                    cart_reminder::Model::STEP.key(),
                ])
                .exec()
                .await?;
            if inserted == 1 && consent {
                let job = SendCartReminder { cart_id: cart, step };
                let options = EnqueueOptions::default()
                    .run_at(run_at)
                    .unique_key(format!("cart:{cart}:{step}"));
                self.jobs.enqueue(&transaction, tenant, &job, options).await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Huỷ mọi nhắc đang chờ của `user` (đặt đơn, rút đồng ý).
    pub(crate) async fn cancel_reminders(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<u64, Error> {
        let transaction = tenant.db().begin_write().await?;
        let cancelled = transaction
            .update::<cart_reminder::Model>()
            .set(cart_reminder::Model::STATUS, CANCELLED.to_owned())
            .set(cart_reminder::Model::UPDATED_AT, now())
            .filter(cart_reminder::Model::USER_ID.eq(user))
            .filter(cart_reminder::Model::STATUS.eq(SCHEDULED.to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(cancelled)
    }

    /// Rút đồng ý `marketing`: người nào có nhắc đang chờ mà không còn đồng ý thì huỷ ngay.
    async fn consent_withdrawn(
        &self,
        tenant: &TenantContext,
        payload: &Value,
    ) -> Result<(), Error> {
        if payload["purpose"].as_str() != Some("marketing") {
            return Ok(());
        }
        // Mỗi người một lần (`GROUP BY` thay `DISTINCT`).
        let users: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<cart_reminder::Model>()
            .filter(cart_reminder::Model::STATUS.eq(SCHEDULED.to_owned()))
            .select((cart_reminder::Model::USER_ID,))
            .group_by(cart_reminder::Model::USER_ID)
            .all()
            .await?
            .into_iter()
            .map(|(value,)| value)
            .collect();
        for user in users {
            if !self.has_marketing_consent(tenant, user).await? {
                self.cancel_reminders(tenant, user).await?;
            }
        }
        Ok(())
    }

    /// Gửi một lần nhắc: kiểm lại trạng thái và đồng ý ngay trước khi gửi; `dedupe_key` theo giỏ
    /// và bước nên chạy lại không gửi hai lần.
    async fn send_cart_reminder(
        &self,
        tenant: &TenantContext,
        cart: Uuid,
        step: i32,
    ) -> Result<(), Error> {
        let Some(row) = tenant
            .db()
            .read()
            .find::<cart_reminder::Model>()
            .filter(cart_reminder::Model::CART_ID.eq(cart))
            .filter(cart_reminder::Model::STEP.eq(step))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.status != SCHEDULED {
            return Ok(());
        }
        if !self.has_marketing_consent(tenant, row.user_id).await? {
            self.cancel_reminders(tenant, row.user_id).await?;
            return Ok(());
        }
        let Some(notifier) = &self.notifier else { return Ok(()) };
        let notification = Notification::new(
            CART_REMINDER.template.key,
            Recipient::User(row.user_id),
            json!({"cart_id": cart}),
            format!("customers.cart_reminder:{cart}:{step}"),
        );
        notifier.notify(tenant.id(), notification).await?;
        let transaction = tenant.db().begin_write().await?;
        let changed = transaction
            .update::<cart_reminder::Model>()
            .set(cart_reminder::Model::STATUS, SENT.to_owned())
            .set(cart_reminder::Model::UPDATED_AT, now())
            .filter(cart_reminder::Model::ID.eq(row.id))
            .filter(cart_reminder::Model::STATUS.eq(SCHEDULED.to_owned()))
            .exec()
            .await?;
        if changed == 1 {
            let org_id = crate::loyalty::points::profile_org(&transaction, row.profile_id).await?;
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(subject(row.profile_id)),
                    &CartReminderSent(Change::created(CartReminderSnapshot {
                        profile_id: row.profile_id,
                        org_id,
                        cart_id: cart,
                        step,
                    })),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Job gửi một lần nhắc giỏ.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SendCartReminder {
    pub cart_id: Uuid,
    pub step: i32,
}

impl Job for SendCartReminder {
    const KIND: &'static str = SEND_CART_REMINDER;
}

pub(crate) struct SendCartReminderJob(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SendCartReminderJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("reminder job without tenant"))?;
        let input: SendCartReminder =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.send_cart_reminder(tenant, input.cart_id, input.step).await
    }
}

/// Xoá lần xem cũ hơn `recent_views_days` ngày của mọi khách trong database. Dùng chung cho module bật (service) và
/// tắt ([`DormantPurgeRecentViewsJob`]).
async fn purge_recent_views(recent_views_days: i64, all: AllTenants<'_>) -> Result<u64, Error> {
    let cutoff = now() - Duration::from_hours(24 * recent_views_days);
    // Job hằng ngày, xoá lượt xem cũ của mọi khách trên database (handle quét mọi khách, lý do `customers.purge_recent_views`).
    let transaction = all.begin_write().await?;
    let removed = transaction
        .delete::<recent_view::Model>()
        .filter(recent_view::Model::VIEWED_AT.lt(cutoff))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(removed)
}

/// Job dọn theo hạn khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với
/// lúc bật, chỉ cần số ngày giữ — lịch sử xem hàng của một người không được giữ quá hạn chỉ vì module tắt.
pub(crate) struct DormantPurgeRecentViewsJob(pub i64);

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurgeRecentViewsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&crate::cross_tenant::PURGE_RECENT_VIEWS)?;
        let removed = purge_recent_views(self.0, all).await?;
        if removed > 0 {
            tracing::info!(removed, "old recently viewed products removed (module turned off)");
        }
        Ok(())
    }
}

pub(crate) struct PurgeRecentViewsJob(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeRecentViewsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&crate::cross_tenant::PURGE_RECENT_VIEWS)?;
        let removed = self.0.purge_recent_views(all).await?;
        if removed > 0 {
            tracing::info!(removed, "old recently viewed products removed");
        }
        Ok(())
    }
}

/// Bên nghe `orders.cart_abandoned`, `orders.order_placed` (huỷ nhắc) và `compliance.consent_withdrawn`.
pub(crate) struct EngagementEvents(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for EngagementEvents {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let tenant = &event.tenant;
        match event.name.as_str() {
            orders::CART_ABANDONED => self.0.cart_abandoned(tenant, &event.payload["after"]).await,
            orders::ORDER_PLACED => {
                if let Some(user) = event.payload["after"]["buyer_user_id"]
                    .as_str()
                    .and_then(|id| id.parse::<Uuid>().ok())
                {
                    self.0.cancel_reminders(tenant, user).await?;
                }
                Ok(())
            }
            autoxide_compliance::api::CONSENT_WITHDRAWN => {
                if event.payload["purpose"].as_str() == Some(crate::api::RECENTLY_VIEWED_PURPOSE) {
                    let consent =
                        event.payload["consent_id"].as_str().and_then(|id| id.parse::<Uuid>().ok());
                    self.0.forget_withdrawn_views(tenant, consent).await?;
                }
                self.0.consent_withdrawn(tenant, &event.payload).await?;
                self.0.alert_consent_withdrawn(tenant, &event.payload).await
            }
            _ => Ok(()),
        }
    }
}

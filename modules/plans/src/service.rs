//! Service của module `plans`: gói, giá, thuê bao, gói thêm, ghi đè, và quyền dùng gộp lại của mỗi
//! khách. Handler REST, tool MCP và bên cung cấp `dyn Entitlements` chỉ gọi vào đây.
//!
//! Mọi bảng ở database điều khiển (`databases.control()`); event ghi dưới khách nền tảng.

use autoxide_kernel::time;
use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Access, AllTenants, ControlPlane, Executor, Handle, Queries as _, TenantKey, Tx, count,
    is_unique_violation,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{MAX_LIMIT, NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    EntitlementsHandle, TenantAccess, TenantEntitlements,
};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, DatabaseRegistry};
use uuid::Uuid;

use crate::entity::{
    addon, grant, plan, plan_feature, plan_limit, plan_module, price, settings, subscription,
};
use crate::events;
use crate::merge::{self, Grants, Override, OverrideKind};

mod errors;
mod overrides;
mod subscriptions;
pub(crate) use errors::*;
pub(crate) use subscriptions::*;

/// Giờ hiện tại, cắt ở micro giây (độ chính xác của cột thời gian trên cả hai database).
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Giá trị cột `tenant_id` của khách `tenant` (bảng `plans_*` có `tenant_id`). Handle `all_tenants` không tự lọc khách:
/// câu của một khách trên handle đó lọc `tenant_id` bằng giá trị này (trên `ControlPlane::tenant` thì thừa, vô hại).
pub(crate) fn key(tenant: TenantId) -> TenantKey {
    TenantKey::new(tenant)
}

/// Dữ liệu để tạo hay thay một gói.
#[derive(Debug, Clone, Default)]
pub(crate) struct PlanInput {
    pub code: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub status: String,
    pub is_default: bool,
    pub trial_days: i32,
    pub grace_days: i32,
    pub suspend_days: i32,
    pub retention_days: i32,
    pub renewal_lead_days: i32,
    pub placement: String,
    pub requires_kyc: bool,
    pub sample_data: bool,
    pub self_signup: bool,
    pub modules: Vec<String>,
    pub features: Vec<String>,
    pub limits: BTreeMap<String, Option<i64>>,
}

/// Một gói kèm module, tính năng, hạn mức và giá của nó.
#[derive(Debug, Clone)]
pub(crate) struct PlanRow {
    pub plan: plan::Model,
    pub grants: Grants,
    pub prices: Vec<price::Model>,
    /// Số khách đang dùng gói (chỉ cho nhà vận hành; `None` ở catalog công khai).
    pub subscribers: Option<i64>,
}

/// Một giá mới của gói.
#[derive(Debug, Clone)]
pub(crate) struct PriceInput {
    pub kind: String,
    pub interval: String,
    pub interval_count: i32,
    pub amount: Money,
    pub limit_key: Option<String>,
    pub included: i64,
    pub tax_category: Option<String>,
}

/// Gán gói cho một khách (nhà vận hành).
#[derive(Debug, Clone)]
pub(crate) struct AssignInput {
    pub plan_id: Uuid,
    pub price_id: Option<Uuid>,
    /// Cho dùng thử nếu gói có và khách chưa dùng thử lần nào.
    pub trial: bool,
    /// `None`: giữ gói thêm đang có; `Some`: thay hẳn bằng danh sách này.
    pub addons: Option<Vec<(Uuid, i32)>>,
}

/// Thuê bao kèm gói thêm.
#[derive(Debug, Clone)]
pub(crate) struct SubscriptionRow {
    pub subscription: subscription::Model,
    pub addons: Vec<addon::Model>,
    /// Mã và tên của gói chính (kể cả gói đã ngừng bán).
    pub plan: Option<(String, String)>,
}

/// Một ghi đè mới.
#[derive(Debug, Clone)]
pub(crate) struct OverrideInput {
    pub kind: String,
    pub key: String,
    pub enabled: Option<bool>,
    pub max_value: Option<i64>,
    pub reason: String,
    pub expires_at: Option<Timestamp>,
}

/// Lọc danh sách ghi đè của mọi khách.
#[derive(Debug, Clone, Default)]
pub(crate) struct OverrideFilter {
    pub tenant_id: Option<Uuid>,
    pub kind: Option<String>,
    pub key: Option<String>,
    pub active: Option<bool>,
}

/// Lọc danh sách thuê bao.
#[derive(Debug, Clone, Default)]
pub(crate) struct SubscriptionFilter {
    pub status: Option<String>,
    pub plan_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
}

pub(crate) struct PlansService {
    pub databases: DatabaseRegistry,
    /// Handle của mặt điều khiển (bảng `plans_*`).
    pub control: ControlPlane,
    pub outbox: Outbox,
    pub entitlements: EntitlementsHandle,
    pub cache: Cache,
    /// Hạn của một chỗ giữ chưa xác nhận.
    pub hold: time::Duration,
    /// Sổ khách của kernel: khoá hẳn khách (`suspend`, xoá sau thời hạn lưu).
    pub tenants: Option<Arc<autoxide_kernel::unstable::tenancy::TenantAdmin>>,
    /// Gửi mail nhắc thanh toán (module `mail`); `None` thì không nhắc.
    pub mailer: Option<Arc<dyn autoxide_kernel::unstable::mail::Mailer>>,
    pub translations: autoxide_kernel::i18n::Translations,
    /// `AUTOXIDE_PLANS_REMINDER_DAYS`: nhắc trước hạn chừng này ngày.
    pub reminder_days: Vec<u32>,
    /// Xuất dữ liệu khách của kernel: tự xin một lượt khi thuê bao bị huỷ.
    pub exports: Option<Arc<autoxide_kernel::unstable::tenancy::TenantExports>>,
    /// Kiểm địa chỉ của hồ sơ xuất hoá đơn (module `address`); `None` thì không nhận địa chỉ.
    pub units: Option<Arc<dyn autoxide_address::api::AdministrativeUnits>>,
    /// Hàng đợi job của module (cấp phát khách chạy nền).
    pub jobs: autoxide_kernel::job::JobQueue,
    /// Mời quản trị viên của khách mới (module `auth`); `None` thì bước mời báo lỗi.
    pub invitations: Option<Arc<dyn autoxide_auth::api::Invitations>>,
    /// Lập hoá đơn thuê bao (module `invoices`); `None` thì kỳ không có hoá đơn.
    pub invoices: Option<Arc<dyn autoxide_invoices::api::Invoices>>,
    /// Thu tiền thuê bao qua cổng thanh toán (module `ledger`); `None` thì chỉ thu tay.
    pub ledger: Option<Arc<dyn autoxide_ledger::api::Ledger>>,
    /// `AUTOXIDE_PLANS_TAX_CATEGORY`: nhóm thuế của dòng thuê bao trên hoá đơn.
    pub tax_category: String,
    /// Thông báo tới quản trị viên khách (module `notifications`); `None` thì không báo.
    pub notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
    /// Định danh người đăng ký khách mới (module `compliance`); `None` thì gói `requires_kyc` không
    /// mở cho tự đăng ký.
    pub kyc: Option<Arc<dyn autoxide_compliance::api::KycGate>>,
    /// Ghi chấp nhận điều khoản của người đăng ký (module `compliance`); `None` thì bỏ qua.
    pub acceptance: Option<Arc<dyn autoxide_compliance::api::AcceptanceGate>>,
    /// Chống spam cho đăng ký công khai (kernel).
    pub guard: Arc<autoxide_kernel::unstable::antispam::SpamGuard>,
    /// `AUTOXIDE_PLANS_SIGNUP*`.
    pub signup: crate::config::SignupConfig,
    /// Kết nối tới cửa hàng ứng dụng (bước 69 P4), module kết nối góp; rỗng: không mua trong app.
    pub stores: Vec<std::sync::Arc<dyn autoxide_kernel::unstable::store::StorePurchases>>,
}

/// Bộ nhớ đệm quyền dùng theo khách trong tiến trình (`AUTOXIDE_PLANS_CACHE_SECONDS`): quyền dùng
/// đổi ở máy chủ khác có hiệu lực ở đây sau tối đa chừng này.
pub(crate) struct Cache {
    ttl: Duration,
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không giữ qua `.await`.
    entries: Mutex<HashMap<TenantId, (Instant, Arc<TenantEntitlements>)>>,
}

impl Cache {
    pub(crate) fn new(ttl: Duration) -> Self {
        Cache { ttl, entries: Mutex::default() }
    }

    fn get(&self, tenant: TenantId) -> Option<Arc<TenantEntitlements>> {
        if self.ttl.is_zero() {
            return None;
        }
        let entries = self.entries.lock().ok()?;
        entries
            .get(&tenant)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, value)| value.clone())
    }

    fn put(&self, tenant: TenantId, value: Arc<TenantEntitlements>) {
        if self.ttl.is_zero() {
            return;
        }
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(tenant, (Instant::now(), value));
        }
    }

    pub(crate) fn forget(&self, tenant: TenantId) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(&tenant);
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

impl PlansService {
    /// Handle đọc / ghi bảng `plans_*` có `tenant_id` (và bảng global cùng transaction) trên database điều khiển, mọi
    /// khách — không tự lọc khách: câu nào chỉ về một khách tự lọc `tenant_id = key(tenant)`. Dùng cho quét nhiều khách
    /// và cho transaction ghi event (outbox dưới khách nền tảng — chốt lúc chạy chặn trên `ControlPlane::tenant`); việc
    /// khác của một khách đi qua `self.control.tenant(..)`. `reason`: vì sao (số đo
    /// `kernel_all_tenant_queries{module="plans"}`).
    pub(crate) fn every(&self, reason: &'static str) -> AllTenants<'_> {
        self.control.all_tenants(reason)
    }

    /// Ghi `event` dưới khách nền tảng, trong `connection` (transaction của thay đổi).
    pub(crate) async fn record<C: Executor, E: Event>(
        &self,
        connection: &C,
        actor: Actor,
        subject: String,
        event: &E,
    ) -> Result<(), Error> {
        let platform = self.databases.default_tenant();
        self.outbox.record(connection, &platform, actor, Some(subject), event).await
    }

    // ---- Gói -------------------------------------------------------------------------------

    /// Mọi gói (cả nháp và đã ngừng bán), mới trước.
    pub(crate) async fn list_plans(&self, page: &PageRequest) -> Result<Page<PlanRow>, Error> {
        let page = self.control.read().find::<plan::Model>().page(plan::Model::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let mut details = self.details(&ids, false).await?;
        let counts = self.subscriber_counts(&ids).await?;
        Ok(page.map(|plan| {
            let (grants, prices) = details.remove(&plan.id).unwrap_or_default();
            let subscribers = Some(counts.get(&plan.id).copied().unwrap_or(0));
            PlanRow { plan, grants, prices, subscribers }
        }))
    }

    /// Gói `base` / `addon` đang bán, kèm giá đang dùng — cho trang đăng ký (công khai). Theo mã
    /// (thứ tự tự nhiên; mã duy nhất), keyset trong database (index `plans_plan_catalog_idx`).
    pub(crate) async fn catalog(&self, page: &PageRequest) -> Result<Page<PlanRow>, Error> {
        let page = self
            .control
            .read()
            .find::<plan::Model>()
            .filter(plan::Model::STATUS.eq("active".to_owned()))
            .page_by(plan::Model::CODE, |row| row.code.clone(), plan::Model::ID, page)
            .await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let mut details = self.details(&ids, true).await?;
        Ok(page.map(|plan| {
            let (grants, prices) = details.remove(&plan.id).unwrap_or_default();
            PlanRow { plan, grants, prices, subscribers: None }
        }))
    }

    /// Mọi gói đang bán (việc nội bộ: gói nào cung cấp một quyền dùng) — duyệt hết các trang của
    /// [`Self::catalog`] bên trong, không cắt.
    pub(crate) async fn catalog_all(&self) -> Result<Vec<PlanRow>, Error> {
        let mut found = Vec::new();
        let mut cursor = None;
        loop {
            let limit = Some(MAX_LIMIT.to_string());
            let request =
                PageRequest::try_from(NaturalOrderPageQuery::new(limit, cursor.take(), None))?;
            let page = self.catalog(&request).await?;
            found.extend(page.data);
            match page.pagination.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(found),
            }
        }
    }

    pub(crate) async fn get_plan(&self, id: Uuid) -> Result<PlanRow, Error> {
        let plan = self
            .control
            .read()
            .find::<plan::Model>()
            .filter(plan::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| plan_not_found(id))?;
        let (grants, prices) = self.details(&[id], false).await?.remove(&id).unwrap_or_default();
        let subscribers = Some(self.subscriber_counts(&[id]).await?.get(&id).copied().unwrap_or(0));
        Ok(PlanRow { plan, grants, prices, subscribers })
    }

    /// Số khách đang dùng mỗi gói `ids`: thuê bao chưa huỷ có gói chính là nó, cộng thuê bao chưa
    /// huỷ giữ nó làm gói thêm. Hai câu `GROUP BY`, không phụ thuộc số gói.
    async fn subscriber_counts(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, i64>, Error> {
        let mut counts: HashMap<Uuid, i64> = HashMap::new();
        if ids.is_empty() {
            return Ok(counts);
        }
        // Đếm trên mọi khách (số khách dùng mỗi gói).
        let read = self.every("count the subscribers of plans").read();
        let live = ["trialing", "active", "past_due", "suspended"].map(str::to_owned);
        let base: Vec<(Uuid, i64)> = read
            .find::<subscription::Model>()
            .filter(subscription::Model::PLAN_ID.is_in(ids.iter().copied()))
            .filter(subscription::Model::STATUS.is_in(live.clone()))
            .select((subscription::Model::PLAN_ID, count()))
            .group_by(subscription::Model::PLAN_ID)
            .all()
            .await?;
        // Gói thêm: chỉ của khách còn thuê bao chưa huỷ.
        let live_tenants = read
            .sub(subscription::Model::TENANT_ID)
            .filter(subscription::Model::STATUS.is_in(live));
        let addons: Vec<(Uuid, i64)> = read
            .find::<addon::Model>()
            .filter(addon::Model::PLAN_ID.is_in(ids.iter().copied()))
            .filter(addon::Model::TENANT_ID.in_sub(live_tenants))
            .select((addon::Model::PLAN_ID, count()))
            .group_by(addon::Model::PLAN_ID)
            .all()
            .await?;
        for (id, count) in base.into_iter().chain(addons) {
            *counts.entry(id).or_default() += count;
        }
        Ok(counts)
    }

    /// Module, tính năng, hạn mức và giá của các gói `ids` (ba + một câu, không phụ thuộc số gói).
    async fn details(
        &self,
        ids: &[Uuid],
        active_prices_only: bool,
    ) -> Result<HashMap<Uuid, (Grants, Vec<price::Model>)>, Error> {
        let mut found: HashMap<Uuid, (Grants, Vec<price::Model>)> = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        let read = self.control.read();
        let grants = self.grants(ids).await?;
        for (id, grants) in grants {
            found.entry(id).or_default().0 = grants;
        }
        let mut prices =
            read.find::<price::Model>().filter(price::Model::PLAN_ID.is_in(ids.iter().copied()));
        if active_prices_only {
            prices = prices.filter(price::Model::ACTIVE.eq(true));
        }
        for row in prices.order_asc(price::Model::ID).all().await? {
            found.entry(row.plan_id).or_default().1.push(row);
        }
        Ok(found)
    }

    /// Phần quyền dùng của các gói `ids`.
    async fn grants(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, Grants>, Error> {
        let read = self.control.read();
        let mut found: HashMap<Uuid, Grants> =
            ids.iter().map(|id| (*id, Grants::default())).collect();
        let modules = read
            .find::<plan_module::Model>()
            .filter(plan_module::Model::PLAN_ID.is_in(ids.iter().copied()));
        for row in modules.all().await? {
            found.entry(row.plan_id).or_default().modules.insert(row.module);
        }
        let features = read
            .find::<plan_feature::Model>()
            .filter(plan_feature::Model::PLAN_ID.is_in(ids.iter().copied()));
        for row in features.all().await? {
            found.entry(row.plan_id).or_default().features.insert(row.feature);
        }
        let limits = read
            .find::<plan_limit::Model>()
            .filter(plan_limit::Model::PLAN_ID.is_in(ids.iter().copied()));
        for row in limits.all().await? {
            found.entry(row.plan_id).or_default().limits.insert(row.limit_key, row.max_value);
        }
        Ok(found)
    }

    pub(crate) async fn create_plan(
        &self,
        actor: Actor,
        input: PlanInput,
    ) -> Result<PlanRow, Error> {
        let input = self.check_plan(input)?;
        let id = Uuid::now_v7();
        let at = now();
        let transaction = self.control.begin_write().await?;
        if input.is_default {
            clear_default(&transaction).await?;
        }
        transaction
            .insert(plan_row(id, &input, at, at))
            .exec()
            .await
            .map_err(|error| code_taken(error, &input.code))?;
        write_grants(&transaction, id, &input).await?;
        let plan = plan_snapshot(id, &input);
        self.record(&transaction, actor, format!("plans.plan:{id}"), &events::PlanCreated { plan })
            .await?;
        transaction.commit().await?;
        tracing::info!(plan_id = %id, code = %input.code, "plan created");
        self.get_plan(id).await
    }

    /// Thay toàn bộ gói `id` (không đổi được `kind` khi đã có khách dùng). Tính năng, hạn mức mới
    /// có hiệu lực với mọi khách đang dùng gói sau thời gian của bộ nhớ đệm.
    pub(crate) async fn update_plan(
        &self,
        actor: Actor,
        id: Uuid,
        input: PlanInput,
        expected: Option<Timestamp>,
    ) -> Result<PlanRow, Error> {
        let input = self.check_plan(input)?;
        // Đọc thuê bao của mọi khách (`in_use`) trong cùng transaction.
        let transaction = self.every("check whether a plan is in use").begin_write().await?;
        let current = lock_plan(&transaction, id).await?;
        if expected.is_some_and(|expected| expected != current.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        if current.status == "retired" && input.status != "retired" {
            return Err(plan_not_active(&current.code));
        }
        if current.kind != input.kind && in_use(&transaction, id).await? {
            return Err(plan_in_use());
        }
        if input.kind == "addon" && plan_has_prices(&transaction, id).await? {
            return Err(addon_not_priced());
        }
        if input.is_default {
            clear_default(&transaction).await?;
        }
        let before = events::PlanSummary {
            code: current.code.clone(),
            name: current.name.clone(),
            status: current.status.clone(),
        };
        // Mọi cột của gói (như `ActiveModel` cũ đặt đủ cột), trừ `id`.
        let row = plan_row(id, &input, current.created_at, now());
        transaction
            .update::<plan::Model>()
            .set(plan::Model::CODE, row.code)
            .set(plan::Model::NAME, row.name)
            .set(plan::Model::DESCRIPTION, row.description)
            .set(plan::Model::KIND, row.kind)
            .set(plan::Model::STATUS, row.status)
            .set(plan::Model::IS_DEFAULT, row.is_default)
            .set(plan::Model::TRIAL_DAYS, row.trial_days)
            .set(plan::Model::GRACE_DAYS, row.grace_days)
            .set(plan::Model::SUSPEND_DAYS, row.suspend_days)
            .set(plan::Model::RETENTION_DAYS, row.retention_days)
            .set(plan::Model::RENEWAL_LEAD_DAYS, row.renewal_lead_days)
            .set(plan::Model::PLACEMENT, row.placement)
            .set(plan::Model::REQUIRES_KYC, row.requires_kyc)
            .set(plan::Model::SAMPLE_DATA, row.sample_data)
            .set(plan::Model::SELF_SIGNUP, row.self_signup)
            .set(plan::Model::CREATED_AT, row.created_at)
            .set(plan::Model::UPDATED_AT, row.updated_at)
            .filter(plan::Model::ID.eq(id))
            .exec()
            .await
            .map_err(|error| code_taken(error, &input.code))?;
        transaction
            .delete::<plan_module::Model>()
            .filter(plan_module::Model::PLAN_ID.eq(id))
            .exec()
            .await?;
        transaction
            .delete::<plan_feature::Model>()
            .filter(plan_feature::Model::PLAN_ID.eq(id))
            .exec()
            .await?;
        transaction
            .delete::<plan_limit::Model>()
            .filter(plan_limit::Model::PLAN_ID.eq(id))
            .exec()
            .await?;
        write_grants(&transaction, id, &input).await?;
        let event =
            events::PlanUpdated::Replaced { before, after: Box::new(plan_snapshot(id, &input)) };
        self.record(&transaction, actor, format!("plans.plan:{id}"), &event).await?;
        transaction.commit().await?;
        self.cache.clear();
        self.get_plan(id).await
    }

    /// Ngừng bán gói `id`: khách đang dùng vẫn giữ; không gán được cho khách mới.
    pub(crate) async fn retire_plan(&self, actor: Actor, id: Uuid) -> Result<PlanRow, Error> {
        let transaction = self.control.begin_write().await?;
        let current = lock_plan(&transaction, id).await?;
        if current.status != "retired" {
            transaction
                .update::<plan::Model>()
                .set(plan::Model::STATUS, "retired".to_owned())
                .set(plan::Model::IS_DEFAULT, false)
                .set(plan::Model::UPDATED_AT, now())
                .filter(plan::Model::ID.eq(id))
                .exec()
                .await?;
            let event = events::PlanRetired { plan: events::PlanRef { id, code: current.code } };
            self.record(&transaction, actor, format!("plans.plan:{id}"), &event).await?;
        }
        transaction.commit().await?;
        self.cache.clear();
        self.get_plan(id).await
    }

    pub(crate) async fn add_price(
        &self,
        actor: Actor,
        plan_id: Uuid,
        input: PriceInput,
    ) -> Result<PlanRow, Error> {
        let mut problems = Vec::new();
        if !["recurring", "metered"].contains(&input.kind.as_str()) {
            problems.push(one_of("kind", &["recurring", "metered"]));
        }
        if !["month", "year"].contains(&input.interval.as_str()) {
            problems.push(one_of("interval", &["month", "year"]));
        }
        if !(1..=12).contains(&input.interval_count) {
            problems.push(range("interval_count", 1, 12));
        }
        if input.amount.is_negative() {
            problems.push(range("amount", 0, i64::MAX));
        }
        if input.included < 0 {
            problems.push(range("included", 0, i64::MAX));
        }
        match (&input.kind[..], &input.limit_key) {
            ("metered", Some(key)) => {
                let metered = self.entitlements.catalog().limit(key).is_some_and(|found| {
                    matches!(
                        found.limit.kind(),
                        autoxide_kernel::unstable::entitlement::LimitKind::Metered { .. }
                    )
                });
                if !metered {
                    problems.push(FieldError::new(
                        "limit_key",
                        "unknown",
                        "must be a metered limit a module declares",
                    ));
                }
            }
            ("metered", None) => problems.push(FieldError::new(
                "limit_key",
                "required",
                "a metered price needs `limit_key`",
            )),
            (_, Some(_)) => problems.push(FieldError::new(
                "limit_key",
                "not_allowed",
                "only a metered price has `limit_key`",
            )),
            _ => {}
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = self.control.begin_write().await?;
        let current = lock_plan(&transaction, plan_id).await?;
        if current.kind == "addon" {
            return Err(addon_not_priced());
        }
        let id = Uuid::now_v7();
        transaction
            .insert(price::Model {
                id,
                plan_id,
                kind: input.kind,
                interval: input.interval,
                interval_count: input.interval_count,
                amount_minor: input.amount.minor(),
                amount_currency: input.amount.currency().code().to_owned(),
                limit_key: input.limit_key,
                included: input.included,
                tax_category: input.tax_category,
                active: true,
                created_at: now(),
            })
            .exec()
            .await?;
        touch(&transaction, &current).await?;
        let event = events::PlanUpdated::PriceAdded { plan_id, price_added: id };
        self.record(&transaction, actor, format!("plans.plan:{plan_id}"), &event).await?;
        transaction.commit().await?;
        self.get_plan(plan_id).await
    }

    /// Tắt giá `id`: không bán theo giá này nữa; thuê bao đang dùng giữ tới khi đổi gói.
    pub(crate) async fn deactivate_price(&self, actor: Actor, id: Uuid) -> Result<PlanRow, Error> {
        let transaction = self.control.begin_write().await?;
        let row = transaction
            .find::<price::Model>()
            .filter(price::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| price_not_found(id))?;
        if row.active {
            let plan_id = row.plan_id;
            transaction
                .update::<price::Model>()
                .set(price::Model::ACTIVE, false)
                .filter(price::Model::ID.eq(id))
                .exec()
                .await?;
            if let Some(current) =
                transaction.find::<plan::Model>().filter(plan::Model::ID.eq(plan_id)).one().await?
            {
                touch(&transaction, &current).await?;
            }
            let event = events::PlanUpdated::PriceDeactivated { plan_id, price_deactivated: id };
            self.record(&transaction, actor, format!("plans.plan:{plan_id}"), &event).await?;
            transaction.commit().await?;
            return self.get_plan(plan_id).await;
        }
        let plan_id = row.plan_id;
        transaction.commit().await?;
        self.get_plan(plan_id).await
    }

    /// Kiểm và chuẩn hoá đầu vào của gói; gom mọi lỗi để báo một lần.
    fn check_plan(&self, mut input: PlanInput) -> Result<PlanInput, Error> {
        let catalog = self.entitlements.catalog();
        let mut problems = Vec::new();
        input.code = input.code.trim().to_owned();
        input.name = input.name.trim().to_owned();
        let code_ok = input.code.len() <= 64
            && input.code.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && input
                .code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !code_ok {
            problems.push(FieldError::new("code", "pattern", "must match `[a-z][a-z0-9_-]{0,63}`"));
        }
        if input.name.is_empty() || input.name.chars().count() > 200 {
            problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
        }
        if input.description.chars().count() > 5000 {
            problems.push(FieldError::new(
                "description",
                "length",
                "must be at most 5000 characters long",
            ));
        }
        if !["base", "addon"].contains(&input.kind.as_str()) {
            problems.push(one_of("kind", &["base", "addon"]));
        }
        if !["draft", "active"].contains(&input.status.as_str()) {
            problems.push(one_of("status", &["draft", "active"]));
        }
        if input.is_default && (input.kind != "base" || input.status != "active") {
            problems.push(FieldError::new(
                "is_default",
                "not_allowed",
                "only an active base plan can be the default",
            ));
        }
        if input.self_signup && input.kind != "base" {
            problems.push(FieldError::new(
                "self_signup",
                "not_allowed",
                "only a base plan can be chosen at sign-up",
            ));
        }
        for (field, value) in [
            ("trial_days", input.trial_days),
            ("grace_days", input.grace_days),
            ("suspend_days", input.suspend_days),
            ("retention_days", input.retention_days),
            ("renewal_lead_days", input.renewal_lead_days),
        ] {
            if !(0..=3650).contains(&value) {
                problems.push(range(field, 0, 3650));
            }
        }
        if !["shared", "dedicated"].contains(&input.placement.as_str()) {
            problems.push(one_of("placement", &["shared", "dedicated"]));
        }
        input.modules.sort();
        input.modules.dedup();
        input.features.sort();
        input.features.dedup();
        for (index, module) in input.modules.iter().enumerate() {
            if !catalog.modules().contains(&module.as_str()) {
                problems.push(FieldError::new(
                    format!("modules[{index}]"),
                    "unknown",
                    "no installed module has this name",
                ));
            }
        }
        for (index, feature) in input.features.iter().enumerate() {
            if catalog.feature(feature).is_none() {
                problems.push(FieldError::new(
                    format!("features[{index}]"),
                    "unknown",
                    "no module declares this feature",
                ));
            }
        }
        for (key, value) in &input.limits {
            if catalog.limit(key).is_none() {
                problems.push(FieldError::new(
                    format!("limits.{key}"),
                    "unknown",
                    "no module declares this limit",
                ));
            } else if value.is_some_and(|value| value < 0) {
                problems.push(range(&format!("limits.{key}"), 0, i64::MAX));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Gói chính bật module nào thì phải bật cả module nó cần (gói thêm đi kèm một gói chính).
        if input.kind == "base" {
            for module in &input.modules {
                for needed in catalog.requires(module) {
                    if !catalog.is_always_enabled(needed)
                        && !input.modules.iter().any(|m| m == needed)
                    {
                        return Err(Error::new(
                            ErrorKind::Validation,
                            "plans.module_dependency_missing",
                            "The module `{module}` needs the module `{requires}` in the same plan.",
                        )
                        .with_param("module", module.clone())
                        .with_param("requires", needed));
                    }
                }
            }
        }
        Ok(input)
    }

    // ---- Thuê bao -------------------------------------------------------------------------

    // ---- Ghi đè ---------------------------------------------------------------------------

    // ---- Quyền dùng -----------------------------------------------------------------------
}

fn plan_row(
    id: Uuid,
    input: &PlanInput,
    created_at: Timestamp,
    updated_at: Timestamp,
) -> plan::Model {
    plan::Model {
        id,
        code: input.code.clone(),
        name: input.name.clone(),
        description: input.description.clone(),
        kind: input.kind.clone(),
        status: input.status.clone(),
        is_default: input.is_default,
        trial_days: input.trial_days,
        grace_days: input.grace_days,
        suspend_days: input.suspend_days,
        retention_days: input.retention_days,
        renewal_lead_days: input.renewal_lead_days,
        placement: input.placement.clone(),
        requires_kyc: input.requires_kyc,
        sample_data: input.sample_data,
        self_signup: input.self_signup,
        created_at,
        updated_at,
    }
}

/// Đọc và khoá gói `id` tới hết `transaction` (`SELECT … FOR UPDATE` trên Postgres).
async fn lock_plan<A: Access>(transaction: &Tx<A>, id: Uuid) -> Result<plan::Model, Error> {
    transaction
        .find::<plan::Model>()
        .for_update()
        .filter(plan::Model::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| plan_not_found(id))
}

/// Có khách nào đang dùng gói `id` (gói chính hay gói thêm) không — trên mọi khách.
async fn in_use<H: Handle<Access = autoxide_kernel::db::EveryTenant>>(
    connection: &H,
    id: Uuid,
) -> Result<bool, Error> {
    let main = connection
        .find::<subscription::Model>()
        .filter(subscription::Model::PLAN_ID.eq(id))
        .filter(subscription::Model::STATUS.ne("deleted".to_owned()))
        .exists()
        .await?;
    let extra =
        connection.find::<addon::Model>().filter(addon::Model::PLAN_ID.eq(id)).exists().await?;
    Ok(main || extra)
}

/// Bỏ cờ mặc định của mọi gói, sau khi khoá dòng cố định của `plans_settings`: hai request đặt
/// gói mặc định cùng lúc nối đuôi nhau, cuối cùng chỉ một gói mang cờ.
async fn clear_default<A: Access>(transaction: &Tx<A>) -> Result<(), Error> {
    transaction
        .find::<settings::Model>()
        .for_update()
        .filter(settings::Model::ID.eq(Some(1)))
        .one()
        .await?;
    transaction
        .update::<plan::Model>()
        .set(plan::Model::IS_DEFAULT, false)
        .filter(plan::Model::IS_DEFAULT.eq(true))
        .exec()
        .await?;
    transaction
        .update::<settings::Model>()
        .set(settings::Model::UPDATED_AT, Some(now()))
        .filter(settings::Model::ID.eq(Some(1)))
        .exec()
        .await?;
    Ok(())
}

async fn write_grants<A: Access>(
    transaction: &Tx<A>,
    id: Uuid,
    input: &PlanInput,
) -> Result<(), Error> {
    for module in &input.modules {
        transaction
            .insert(plan_module::Model { plan_id: id, module: module.clone() })
            .exec()
            .await?;
    }
    for feature in &input.features {
        transaction
            .insert(plan_feature::Model { plan_id: id, feature: feature.clone() })
            .exec()
            .await?;
    }
    for (key, value) in &input.limits {
        transaction
            .insert(plan_limit::Model { plan_id: id, limit_key: key.clone(), max_value: *value })
            .exec()
            .await?;
    }
    Ok(())
}

/// Đổi `updated_at` của gói (giá đổi là gói đổi: `ETag` mới).
async fn touch<A: Access>(transaction: &Tx<A>, current: &plan::Model) -> Result<(), Error> {
    transaction
        .update::<plan::Model>()
        .set(plan::Model::UPDATED_AT, now())
        .filter(plan::Model::ID.eq(current.id))
        .exec()
        .await?;
    Ok(())
}

fn plan_snapshot(id: Uuid, input: &PlanInput) -> events::PlanSnapshot {
    events::PlanSnapshot {
        id,
        code: input.code.clone(),
        name: input.name.clone(),
        kind: input.kind.clone(),
        status: input.status.clone(),
        is_default: input.is_default,
        modules: input.modules.clone(),
        features: input.features.clone(),
        limits: input.limits.clone(),
    }
}

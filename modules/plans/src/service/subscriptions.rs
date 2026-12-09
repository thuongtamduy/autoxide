//! Thuê bao của khách: đọc, liệt kê, gán gói (đổi gói, add-on, kỳ thanh toán).

use super::*;
use crate::events::SubscriptionSnapshot;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;

impl PlansService {
    pub(crate) async fn subscription(
        &self,
        tenant: TenantId,
    ) -> Result<Option<SubscriptionRow>, Error> {
        subscription_in(&self.control.tenant(tenant).read(), tenant).await
    }

    /// Thuê bao của khách `tenant` sau một lệnh ghi: đọc bản đã commit mới nhất (bản sao đọc có thể chưa thấy thuê bao
    /// vừa ghi — trả 404 sai cho lệnh đã thành công).
    pub(crate) async fn written_subscription(
        &self,
        tenant: TenantId,
    ) -> Result<Option<SubscriptionRow>, Error> {
        subscription_in(&self.control.tenant(tenant).read_latest(), tenant).await
    }
}

/// Thuê bao của khách `tenant` kèm gói thêm và mã, tên gói, đọc qua `read`.
async fn subscription_in<H: Queries>(
    read: &H,
    tenant: TenantId,
) -> Result<Option<SubscriptionRow>, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    {
        let Some(subscription) = read
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
            .one()
            .await?
        else {
            return Ok(None);
        };
        let addons = read
            .find::<addon::Model>()
            .filter(addon::Model::TENANT_ID.eq(key(tenant)))
            .order_asc(addon::Model::PLAN_ID)
            .all()
            .await?;
        let plan = read
            .find::<plan::Model>()
            .filter(plan::Model::ID.eq(subscription.plan_id))
            .one()
            .await?
            .map(|row| (row.code, row.name));
        Ok(Some(SubscriptionRow { subscription, addons, plan }))
    }
}

impl PlansService {
    pub(crate) async fn list_subscriptions(
        &self,
        filter: &SubscriptionFilter,
        page: &PageRequest,
    ) -> Result<Page<SubscriptionRow>, Error> {
        // Nhà vận hành: thuê bao của mọi khách.
        let read = self.every(&crate::cross_tenant::STAFF_SUBSCRIPTIONS)?.read();
        let mut select = read.find::<subscription::Model>();
        if let Some(status) = &filter.status {
            select = select.filter(subscription::Model::STATUS.eq(status.clone()));
        }
        if let Some(plan_id) = filter.plan_id {
            select = select.filter(subscription::Model::PLAN_ID.eq(plan_id));
        }
        if let Some(tenant_id) = filter.tenant_id {
            select = select
                .filter(subscription::Model::TENANT_ID.eq(key(TenantId::from_uuid(tenant_id))));
        }
        let page = select.page(subscription::Model::ID, page).await?;
        let names = self.plan_names(page.data.iter().map(|row| row.plan_id)).await?;
        Ok(page.map(|subscription| {
            let plan = names.get(&subscription.plan_id).cloned();
            SubscriptionRow { subscription, addons: Vec::new(), plan }
        }))
    }

    /// Thuê bao (không kèm gói thêm) của các khách `tenants`, kèm mã và tên gói (hai câu).
    pub(crate) async fn subscriptions_of(
        &self,
        tenants: &[TenantId],
    ) -> Result<Vec<SubscriptionRow>, Error> {
        if tenants.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .every(&crate::cross_tenant::TENANT_LIST)?
            .read()
            .find::<subscription::Model>()
            .filter(subscription::Model::TENANT_ID.is_in(tenants.iter().map(|id| key(*id))))
            .all()
            .await?;
        let names = self.plan_names(rows.iter().map(|row| row.plan_id)).await?;
        Ok(rows
            .into_iter()
            .map(|subscription| {
                let plan = names.get(&subscription.plan_id).cloned();
                SubscriptionRow { subscription, addons: Vec::new(), plan }
            })
            .collect())
    }

    /// Mã và tên của các gói `ids` (một câu).
    pub(crate) async fn plan_names(
        &self,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<HashMap<Uuid, (String, String)>, Error> {
        let ids: std::collections::BTreeSet<Uuid> = ids.into_iter().collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        Ok(self
            .control
            .read()
            .find::<plan::Model>()
            .filter(plan::Model::ID.is_in(ids))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, (row.code, row.name)))
            .collect())
    }

    /// Nhà vận hành gán gói cho khách `tenant`: lần đầu tạo thuê bao (dùng thử khi gói có và khách
    /// chưa dùng thử), sau đó đổi gói / giá ngay. Khách nền tảng không bao giờ có thuê bao.
    pub(crate) async fn assign(
        &self,
        actor: Actor,
        tenant: TenantId,
        input: AssignInput,
    ) -> Result<SubscriptionRow, Error> {
        if tenant == DEFAULT_TENANT {
            return Err(platform_exempt());
        }
        // Khách phải tồn tại (lỗi 404 của kernel khi không có).
        self.open(tenant, &crate::cross_tenant::STAFF_SUBSCRIPTIONS).await?;
        let at = now();
        let transaction =
            self.every(&crate::cross_tenant::STAFF_SUBSCRIPTIONS)?.begin_write().await?;
        let chosen = transaction
            .find::<plan::Model>()
            .filter(plan::Model::ID.eq(input.plan_id))
            .one()
            .await?
            .ok_or_else(|| plan_not_found(input.plan_id))?;
        if chosen.kind != "base" {
            return Err(addon_not_allowed(&chosen.code));
        }
        if chosen.status != "active" {
            return Err(plan_not_active(&chosen.code));
        }
        let chosen_price = match input.price_id {
            Some(price_id) => {
                let found = transaction
                    .find::<price::Model>()
                    .filter(price::Model::ID.eq(price_id))
                    .one()
                    .await?
                    .filter(|row| row.plan_id == chosen.id && row.active && row.kind == "recurring")
                    .ok_or_else(|| price_not_found(price_id))?;
                Some(found)
            }
            None if plan_has_prices(&transaction, chosen.id).await? => {
                return Err(price_required());
            }
            None => None,
        };
        if let Some(addons) = &input.addons {
            for (plan_id, quantity) in addons {
                let extra = transaction
                    .find::<plan::Model>()
                    .filter(plan::Model::ID.eq(*plan_id))
                    .one()
                    .await?
                    .ok_or_else(|| plan_not_found(*plan_id))?;
                if extra.kind != "addon" {
                    return Err(addon_not_allowed(&extra.code));
                }
                if extra.status != "active" {
                    return Err(plan_not_active(&extra.code));
                }
                if !(1..=1000).contains(quantity) {
                    return Err(Error::validation(vec![range("addons.quantity", 1, 1000)]));
                }
            }
        }
        let current = transaction
            .find::<subscription::Model>()
            .for_update()
            .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
            .one()
            .await?;
        let period_end = period_end(at, chosen_price.as_ref())?;
        let subject = format!("plans.subscription:{tenant}");
        // Kỳ gia hạn kế đã lập theo giá cũ thì lập lại theo giá vừa gán (như khách tự đổi gói); kỳ đã huỷ thì huỷ lượt
        // thu còn chờ của nó sau commit.
        let mut voided = None;
        let row = match current {
            None => {
                let trial = input.trial && chosen.trial_days > 0;
                let trial_ends =
                    trial.then(|| at + Duration::from_hours(24 * (i64::from(chosen.trial_days))));
                let row = subscription::Model {
                    id: Uuid::now_v7(),
                    tenant_id: key(tenant),
                    plan_id: chosen.id,
                    price_id: chosen_price.as_ref().map(|row| row.id),
                    status: if trial { "trialing" } else { "active" }.to_owned(),
                    current_period_start: at,
                    current_period_end: trial_ends.unwrap_or(period_end),
                    trial_ends_at: trial_ends,
                    grace_ends_at: None,
                    suspended_at: None,
                    canceled_at: None,
                    delete_after: None,
                    cancel_at_period_end: false,
                    scheduled_plan_id: None,
                    scheduled_price_id: None,
                    trial_used: trial,
                    billing_email: None,
                    created_at: at,
                    updated_at: at,
                };
                transaction.insert(row.clone()).exec().await?;
                let event = events::SubscriptionCreated {
                    tenant_id: tenant.as_uuid(),
                    subscription: SubscriptionSnapshot::of(&row),
                    store: None,
                };
                self.record(&transaction, actor, subject.clone(), &event).await?;
                // Không dùng thử: kỳ đầu có giá phải trả ngay (không có kỳ này thì kỳ đầu miễn phí).
                if !trial {
                    self.open_initial(&transaction, &row, chosen_price.as_ref()).await?;
                }
                row
            }
            Some(current) if current.status == "deleted" => {
                return Err(invalid_transition(&current.status));
            }
            Some(current) => {
                // Không đổi tiền tệ giữa chừng (kỳ đang chạy, kỳ gia hạn đã lập tính bằng tiền cũ).
                if current.status != "canceled"
                    && let (Some(price_id), Some(new)) = (current.price_id, &chosen_price)
                    && let Some(old) = transaction
                        .find::<price::Model>()
                        .filter(price::Model::ID.eq(price_id))
                        .one()
                        .await?
                    && old.amount_currency != new.amount_currency
                {
                    return Err(crate::lifecycle::currency_mismatch(
                        &new.amount_currency,
                        &old.amount_currency,
                    ));
                }
                let before = SubscriptionSnapshot::of(&current);
                let from_status = current.status.clone();
                let mut update = transaction
                    .update::<subscription::Model>()
                    .set(subscription::Model::PLAN_ID, chosen.id)
                    .set(subscription::Model::PRICE_ID, chosen_price.as_ref().map(|row| row.id))
                    .set(subscription::Model::SCHEDULED_PLAN_ID, None)
                    .set(subscription::Model::SCHEDULED_PRICE_ID, None);
                // Đã huỷ mà gán lại: đăng ký lại, kỳ mới bắt đầu từ bây giờ.
                if from_status == "canceled" {
                    update = update
                        .set(subscription::Model::STATUS, "active".to_owned())
                        .set(subscription::Model::CURRENT_PERIOD_START, at)
                        .set(subscription::Model::CURRENT_PERIOD_END, period_end)
                        .set(subscription::Model::CANCELED_AT, None)
                        .set(subscription::Model::DELETE_AFTER, None)
                        .set(subscription::Model::CANCEL_AT_PERIOD_END, false);
                } else if current.price_id.is_none()
                    && chosen_price.is_some()
                    && current.cancel_at_period_end
                    && transaction
                        .find::<crate::store::entity::purchase::Model>()
                        .filter(crate::store::entity::purchase::Model::TENANT_ID.eq(key(tenant)))
                        .exists()
                        .await?
                {
                    // Thuê bao cửa hàng thu tiền (luôn hẹn huỷ cuối kỳ, cửa hàng gia hạn) sang nhà vận hành thu: bỏ hẹn
                    // huỷ đó — không thì hết kỳ cửa hàng là huỷ, thay vì gia hạn theo giá vừa gán.
                    update = update.set(subscription::Model::CANCEL_AT_PERIOD_END, false);
                }
                let row = saved_subscription(
                    update
                        .set(subscription::Model::UPDATED_AT, at)
                        .filter(subscription::Model::ID.eq(current.id))
                        .filter(subscription::Model::TENANT_ID.eq(key(tenant)))
                        .returning()
                        .await?,
                )?;
                let event = events::SubscriptionPlanChanged {
                    tenant_id: tenant.as_uuid(),
                    before,
                    after: SubscriptionSnapshot::of(&row),
                    store: None,
                    scheduled: None,
                };
                self.record(&transaction, actor, subject.clone(), &event).await?;
                if from_status == "canceled" {
                    // Đăng ký lại: kỳ mới bắt đầu từ bây giờ, kỳ đầu có giá phải trả (như `resume`).
                    self.open_initial(&transaction, &row, chosen_price.as_ref()).await?;
                } else {
                    voided = self
                        .rebill_renewal(&transaction, &row, chosen.id, chosen_price.as_ref())
                        .await?;
                }
                if from_status != row.status {
                    let event = events::SubscriptionStatusChanged {
                        tenant_id: tenant.as_uuid(),
                        from: from_status,
                        to: row.status.clone(),
                    };
                    self.record(&transaction, actor, subject.clone(), &event).await?;
                }
                row
            }
        };
        if let Some(addons) = input.addons {
            transaction
                .delete::<addon::Model>()
                .filter(addon::Model::TENANT_ID.eq(key(tenant)))
                .exec()
                .await?;
            for (plan_id, quantity) in addons {
                transaction
                    .insert(addon::Model {
                        tenant_id: key(tenant),
                        plan_id,
                        quantity,
                        created_at: at,
                    })
                    .exec()
                    .await?;
            }
        }
        let event = events::EntitlementsChanged { tenant_id: tenant.as_uuid() };
        self.record(&transaction, actor, subject, &event).await?;
        transaction.commit().await?;
        self.cache.forget(tenant);
        if let Some(period) = voided {
            self.cancel_period_payments(period).await;
        }
        tracing::info!(tenant_id = %tenant, plan_id = %row.plan_id, status = %row.status, "subscription assigned");
        self.written_subscription(tenant).await?.ok_or_else(subscription_not_found)
    }
}

/// Gói `plan` có giá định kỳ đang bán: thuê bao lên gói này phải chọn một giá — bỏ trống thì `renew` thấy "không
/// giá" và gia hạn miễn phí mãi. Gói không có giá nào (gói miễn phí) thì không cần.
pub(crate) async fn plan_has_prices<H: Handle>(connection: &H, plan: Uuid) -> Result<bool, Error> {
    connection
        .find::<price::Model>()
        .filter(price::Model::PLAN_ID.eq(plan))
        .filter(price::Model::ACTIVE.eq(true))
        .filter(price::Model::KIND.eq("recurring".to_owned()))
        .exists()
        .await
}

/// Mốc hết kỳ đầu từ `start` theo giá `price` (lịch dương; ngày 31 → cuối tháng sau); không có giá
/// thì một tháng.
pub(crate) fn period_end(
    start: Timestamp,
    price: Option<&price::Model>,
) -> Result<Timestamp, Error> {
    let months = match price {
        Some(row) if row.interval == "year" => row.interval_count.saturating_mul(12),
        Some(row) => row.interval_count,
        None => 1,
    };
    start
        .checked_add_months(months.max(1))
        .ok_or_else(|| Error::internal("subscription period end is out of range"))
}

/// Dòng duy nhất một câu `UPDATE … RETURNING` trên thuê bao đang khoá trả về; không có → không tìm thấy.
pub(crate) fn saved_subscription(
    rows: Vec<subscription::Model>,
) -> Result<subscription::Model, Error> {
    rows.into_iter().next().ok_or_else(subscription_not_found)
}

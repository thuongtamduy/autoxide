//! Bảo hành (đặc tả 45 mục 14, Luật 19/2023/QH15 — trách nhiệm bảo hành; thời hạn do người bán công
//! bố, lưu theo dòng):
//!
//! - **Mở bảo hành** khi đơn giao xong (`orders.order_delivered`): mỗi dòng có `warranty_months`
//!   (chụp từ `catalog` lúc đặt) một bảo hành; sản phẩm theo serial thì mỗi serial đã ghi một bảo
//!   hành (`POST /{id}/lines/{line_id}/serials` lúc chuẩn bị hàng). Unique (dòng, serial / `-`) nên
//!   event giao lại không mở hai lần. Hạn tính từ lúc giao.
//! - **Tra cứu** theo serial hay số điện thoại người mua (khoá liên hệ theo khách, không lưu số).
//! - **Phiếu bảo hành**: tiếp nhận (còn hạn), số phiếu tuần tự, trạng thái xử lý theo bảng chuyển,
//!   hạn xử lý theo cài đặt `orders.warranty_claim_days` (cần đối chiếu quy định về thời hạn sửa
//!   chữa, NĐ 55/2024 — dữ liệu, không viết cứng); event `orders.warranty_claim_changed`.

use autoxide_kernel::time::Duration;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{AllTenants, Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Subscription};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::phone::PhoneNumber;
use serde_json::Value;
use uuid::Uuid;

use crate::api::{OrderStatus, events as names};
use crate::entity::line::{self, Model as Line};
use crate::entity::line_serial::Model as LineSerial;
use crate::entity::warranty::Model as Warranty;
use crate::entity::warranty_claim::Model as Claim;
use crate::errors;
use crate::events::{
    ClaimBefore, ClaimChange, ClaimSnapshot, LineSerialsRecorded, LineSerialsSnapshot,
    WarrantyClaimChanged,
};
use crate::guests::DEFAULT_COUNTRY;
use crate::permissions::{MANAGE, WARRANTY_MANAGE};
use crate::policy::WARRANTY_CLAIM_DAYS;
use crate::service::{OrdersService, now};

pub(crate) const ACTIVE: &str = "active";
pub(crate) const EXPIRED: &str = "expired";

/// Bảng chuyển trạng thái của phiếu bảo hành.
const CLAIM_TRANSITIONS: [(&str, &str); 8] = [
    ("received", "inspecting"),
    ("received", "rejected"),
    ("inspecting", "repairing"),
    ("inspecting", "replacing"),
    ("inspecting", "rejected"),
    ("repairing", "ready"),
    ("replacing", "ready"),
    ("ready", "returned"),
];

pub(crate) fn subscriptions(service: &Arc<OrdersService>) -> Vec<Subscription> {
    vec![Subscription::new(names::ORDER_DELIVERED, Arc::new(OpenOnDelivery(service.clone())))]
}

struct OpenOnDelivery(Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for OpenOnDelivery {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(id) =
            event.payload["after"]["order_id"].as_str().and_then(|id| id.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        self.0.open_warranties(&event.tenant, id).await
    }
}

/// Số tháng bảo hành chụp trong dòng đơn.
fn months_of(row: &line::Model) -> Option<u32> {
    serde_json::from_str::<Value>(&row.snapshot)
        .ok()
        .and_then(|snapshot| snapshot["warranty_months"].as_u64())
        .and_then(|months| u32::try_from(months).ok())
        .filter(|months| *months > 0)
}

impl OrdersService {
    /// Mở bảo hành cho các dòng của đơn đã giao (gọi lại không mở thêm).
    pub(crate) async fn open_warranties(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let row = self.order(tenant, id).await?;
        let Some(starts_at) = row.delivered_at else { return Ok(()) };
        let db = tenant.db();
        let read = db.read();
        let lines = read.find::<Line>().filter(Line::ORDER_ID.eq(id)).all().await?;
        let serials = read.find::<LineSerial>().filter(LineSerial::ORDER_ID.eq(id)).all().await?;
        let transaction = db.begin_write().await?;
        for item in &lines {
            let Some(months) = months_of(item) else { continue };
            let ends_at = i32::try_from(months)
                .ok()
                .and_then(|months| starts_at.checked_add_months(months))
                .unwrap_or(starts_at);
            let own: Vec<Option<String>> = {
                let found: Vec<Option<String>> = serials
                    .iter()
                    .filter(|serial| serial.line_id == item.id)
                    .map(|serial| Some(serial.serial.clone()))
                    .collect();
                if found.is_empty() { vec![None] } else { found }
            };
            for serial in own {
                let record = Warranty {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: row.org_id,
                    order_id: id,
                    order_line_id: item.id,
                    product_id: item.product_id,
                    variant_id: item.variant_id,
                    serial_key: serial.clone().unwrap_or_else(|| "-".to_owned()),
                    serial,
                    buyer_user_id: row.buyer_user_id,
                    buyer_key: row.buyer_key.clone(),
                    starts_at,
                    ends_at,
                    status: ACTIVE.to_owned(),
                    created_at: now(),
                };
                // Event giao lại: bảo hành của (dòng, serial) đã có thì thôi. Đích là cột của khoá unique
                // (khoá chính là ID mới, không bao giờ trùng).
                transaction
                    .insert(record)
                    .on_conflict_do_nothing([
                        Warranty::TENANT_ID.key(),
                        Warranty::ORDER_LINE_ID.key(),
                        Warranty::SERIAL_KEY.key(),
                    ])
                    .exec()
                    .await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    /// `POST /{id}/lines/{line_id}/serials` (`orders.manage`): ghi số serial của dòng (không vượt
    /// số lượng). Đơn đã giao thì mở bảo hành theo serial ngay.
    pub(crate) async fn record_serials(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        line_id: Uuid,
        serials: Vec<String>,
    ) -> Result<Vec<String>, Error> {
        principal.may_attempt(&MANAGE)?;
        let row = self.order(tenant, id).await?;
        let target = OrgTarget::unowned(OrgId::from_uuid(row.org_id));
        let db = tenant.db();
        principal.require_at(&db.read(), &MANAGE, target).await?;
        let item = db
            .read()
            .find::<Line>()
            .filter(Line::ID.eq(line_id))
            .filter(Line::ORDER_ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::order_not_found)?;
        let cleaned: Vec<String> = serials.iter().map(|serial| serial.trim().to_owned()).collect();
        let mut problems = Vec::new();
        for (index, serial) in cleaned.iter().enumerate() {
            if !(1..=100).contains(&serial.chars().count())
                || cleaned.iter().filter(|other| *other == serial).count() > 1
            {
                problems.push(FieldError::new(
                    format!("serials[{index}]"),
                    "invalid",
                    "is empty, too long or repeated",
                ));
            }
        }
        let existing =
            db.read().find::<LineSerial>().filter(LineSerial::LINE_ID.eq(line_id)).count().await?;
        let new_count = existing.saturating_add(i64::try_from(cleaned.len()).unwrap_or(i64::MAX));
        if new_count > item.quantity {
            problems.push(
                FieldError::new(
                    "serials",
                    "too_many",
                    "must be at most {max} serials for this line",
                )
                .with_param("max", item.quantity),
            );
        }
        if !problems.is_empty() {
            return Err(errors::serials_invalid(problems));
        }
        let transaction = db.begin_write().await?;
        for serial in &cleaned {
            transaction
                .insert(LineSerial {
                    tenant_id: TenantKey::new(tenant.id()),
                    order_id: id,
                    line_id,
                    serial: serial.clone(),
                    created_at: now(),
                })
                .on_conflict_do_nothing([
                    LineSerial::TENANT_ID.key(),
                    LineSerial::LINE_ID.key(),
                    LineSerial::SERIAL.key(),
                ])
                .exec()
                .await?;
        }
        let status = OrderStatus::parse(&row.status).unwrap_or(OrderStatus::Cancelled);
        // Hàng của dòng đã tới tay người mua mà kho còn giữ vì thiếu serial: báo kho xuất bằng số vừa ghi.
        let delivered = if matches!(status, OrderStatus::Delivered | OrderStatus::Completed) {
            item.quantity - item.cancelled_quantity
        } else {
            let rows = crate::fulfillments::fulfillments_of(&transaction, id).await?;
            crate::fulfillments::delivered_units(&rows).get(&line_id).copied().unwrap_or(0)
        };
        if delivered > 0 && !cleaned.is_empty() {
            let serials = crate::fulfillments::serials_by_line(&transaction, id)
                .await?
                .remove(&line_id)
                .unwrap_or_default();
            let event = LineSerialsRecorded(Change::created(LineSerialsSnapshot {
                order_id: id,
                org_id: row.org_id,
                line_id,
                line_key: item.line_key.clone(),
                delivered_quantity: delivered,
                serials,
            }));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(format!("orders.order:{id}")),
                    &event,
                )
                .await?;
        }
        transaction.commit().await?;
        if matches!(status, OrderStatus::Delivered | OrderStatus::Completed) {
            // Đã có bảo hành theo dòng (chưa có serial): thay bằng bảo hành theo serial.
            let transaction = db.begin_write().await?;
            transaction
                .delete::<Warranty>()
                .filter(Warranty::ORDER_LINE_ID.eq(line_id))
                .filter(Warranty::SERIAL_KEY.eq("-".to_owned()))
                .exec()
                .await?;
            transaction.commit().await?;
            self.open_warranties(tenant, id).await?;
        }
        let all: Vec<String> = db
            .read()
            .find::<LineSerial>()
            .filter(LineSerial::LINE_ID.eq(line_id))
            .order_asc(LineSerial::CREATED_AT)
            .all()
            .await?
            .into_iter()
            .map(|row| row.serial)
            .collect();
        Ok(all)
    }

    /// `GET /warranties?serial=&phone=` (`orders.warranty.manage`, theo phạm vi nút bán).
    pub(crate) async fn find_warranties(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        serial: Option<&str>,
        phone: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Warranty>, Error> {
        principal.may_attempt(&WARRANTY_MANAGE)?;
        // Serial HOẶC số điện thoại; nhóm này rồi VÀ với phạm vi quyền (hai `filter`).
        let mut condition = Cond::any();
        let mut given = false;
        if let Some(serial) = serial.map(str::trim).filter(|serial| !serial.is_empty()) {
            condition = condition.with(Warranty::SERIAL.eq(Some(serial.to_owned())));
            given = true;
        }
        if let Some(phone) = phone {
            let Some(parsed) = PhoneNumber::parse(phone, DEFAULT_COUNTRY) else {
                return Err(Error::validation(vec![FieldError::new(
                    "phone",
                    "invalid",
                    "is not a phone number",
                )]));
            };
            let key = self.secret.phone_key(tenant.id(), &parsed).await?;
            condition = condition.with(Warranty::BUYER_KEY.eq(Some(key)));
            given = true;
        }
        if !given {
            return Err(Error::validation(vec![FieldError::new(
                "serial",
                "required",
                "give `serial` or `phone`",
            )]));
        }
        let scope =
            principal.scope(&WARRANTY_MANAGE, Warranty::ORG_ID, None::<Col<Warranty, Uuid>>)?;
        // Theo thứ tự tạo (id UUIDv7), keyset trong database (index `orders_warranties_serial_page_idx`,
        // `orders_warranties_key_page_idx`).
        tenant
            .db()
            .read()
            .find::<Warranty>()
            .filter(condition)
            .filter(scope)
            .page(Warranty::ID, page)
            .await
    }

    /// `GET /me/warranties`: bảo hành của người mua.
    pub(crate) async fn my_warranties(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Warranty>, Error> {
        // Index `orders_warranties_buyer_page_idx` (tenant_id, buyer_user_id, id).
        tenant
            .db()
            .read()
            .find::<Warranty>()
            .filter(Warranty::BUYER_USER_ID.eq(Some(buyer)))
            .page(Warranty::ID, page)
            .await
    }

    /// `POST /warranty-claims`: tiếp nhận yêu cầu bảo hành tại nút `org` (còn hạn, chưa huỷ).
    pub(crate) async fn open_claim(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warranty_id: Uuid,
        org: OrgId,
        issue: &str,
    ) -> Result<Claim, Error> {
        principal.may_attempt(&WARRANTY_MANAGE)?;
        let db = tenant.db();
        principal.require_at(&db.read(), &WARRANTY_MANAGE, OrgTarget::unowned(org)).await?;
        let issue = issue.trim();
        if !(1..=5000).contains(&issue.chars().count()) {
            return Err(Error::validation(vec![FieldError::new(
                "issue",
                "length",
                "must be 1 to 5000 characters",
            )]));
        }
        let found = db
            .read()
            .find::<Warranty>()
            .filter(Warranty::ID.eq(warranty_id))
            .one()
            .await?
            .ok_or_else(errors::warranty_not_found)?;
        let at = now();
        if found.status != ACTIVE || found.ends_at <= at {
            return Err(errors::warranty_expired(found.ends_at.date_utc().to_string()));
        }
        let days = self
            .setting(tenant, org, &WARRANTY_CLAIM_DAYS)
            .await?
            .as_ref()
            .and_then(Value::as_i64)
            .unwrap_or(15);
        let actor = Actor::user(principal.user_id());
        let user = principal.user_id();
        // Năm của số phiếu bảo hành theo ngày của người bán (#575 N4), trước transaction ghi.
        let year = self.local_year(tenant, org, at).await?;
        let outbox = &self.outbox;
        let issue = issue.to_owned();
        db.write_with_retry(move || {
            let issue = issue.clone();
            async move {
                let transaction = db.begin_write().await?;
                let sequence = autoxide_kernel::unstable::numbering::next(
                    &transaction,
                    tenant.id(),
                    &format!("orders.warranty_claim:{year}"),
                )
                .await?;
                let saved = Claim {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    warranty_id,
                    org_id: org.as_uuid(),
                    number: format!("BH{year}-{sequence:06}"),
                    status: "received".to_owned(),
                    issue,
                    resolution: None,
                    due_at: at + Duration::from_hours(24 * days),
                    created_by: user,
                    created_at: at,
                    updated_at: at,
                };
                transaction.insert(saved.clone()).exec().await?;
                record_claim_event(&transaction, tenant, outbox, actor, &saved, None).await?;
                transaction.commit().await?;
                Ok(saved)
            }
        })
        .await
    }

    /// `POST /warranty-claims/{id}/transitions`: chuyển theo bảng; gọi lại cùng đích không đổi gì.
    pub(crate) async fn transition_claim(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: &str,
        resolution: Option<String>,
    ) -> Result<Claim, Error> {
        principal.may_attempt(&WARRANTY_MANAGE)?;
        let db = tenant.db();
        let found = db
            .read()
            .find::<Claim>()
            .filter(Claim::ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::warranty_claim_not_found)?;
        let target = OrgTarget::unowned(OrgId::from_uuid(found.org_id));
        principal.require_at(&db.read(), &WARRANTY_MANAGE, target).await?;
        if found.status == to {
            return Ok(found);
        }
        if !CLAIM_TRANSITIONS.contains(&(found.status.as_str(), to)) {
            return Err(errors::warranty_claim_transition(&found.status, to));
        }
        let actor = Actor::user(principal.user_id());
        let outbox = &self.outbox;
        let to = to.to_owned();
        db.write_with_retry(move || {
            let (to, before) = (to.clone(), found.status.clone());
            let resolution = resolution.clone().or_else(|| found.resolution.clone());
            async move {
                let transaction = db.begin_write().await?;
                let changed = transaction
                    .update::<Claim>()
                    .set(Claim::STATUS, to.clone())
                    .set(Claim::UPDATED_AT, now())
                    .set(Claim::RESOLUTION, resolution)
                    .filter(Claim::ID.eq(id))
                    .filter(Claim::STATUS.eq(before.clone()))
                    .exec()
                    .await?;
                if changed == 0 {
                    return Err(errors::warranty_claim_transition(&before, &to));
                }
                let saved = transaction
                    .find::<Claim>()
                    .filter(Claim::ID.eq(id))
                    .one()
                    .await?
                    .ok_or_else(errors::warranty_claim_not_found)?;
                record_claim_event(&transaction, tenant, outbox, actor, &saved, Some(&before))
                    .await?;
                transaction.commit().await?;
                Ok(saved)
            }
        })
        .await
    }

    /// Job `orders.expire_warranties`: bảo hành quá hạn → `expired` (mọi khách của database).
    pub(crate) async fn expire_warranties(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        // tenant-scope: job hết hạn bảo hành của mọi khách trên database (một câu, transaction ngắn).
        let transaction = database.begin_write().await?;
        let expired = transaction
            .update::<Warranty>()
            .set(Warranty::STATUS, EXPIRED.to_owned())
            .filter(Warranty::STATUS.eq(ACTIVE.to_owned()))
            .filter(Warranty::ENDS_AT.lte(now()))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(expired)
    }
}

async fn record_claim_event(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    actor: Actor,
    saved: &Claim,
    before: Option<&str>,
) -> Result<(), Error> {
    let event = WarrantyClaimChanged(ClaimChange {
        before: before.map(|status| ClaimBefore { status: status.to_owned() }),
        after: ClaimSnapshot {
            claim_id: saved.id,
            tenant_id: saved.tenant_id.as_uuid(),
            org_id: saved.org_id,
            warranty_id: saved.warranty_id,
            number: saved.number.clone(),
            status: saved.status.clone(),
            due_at: saved.due_at,
        },
    });
    outbox
        .record(
            transaction,
            tenant,
            actor,
            Some(format!("orders.warranty_claim:{}", saved.id)),
            &event,
        )
        .await
}

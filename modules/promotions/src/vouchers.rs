//! Ví voucher của người mua: voucher là quyền DÙNG MỘT LẦN trong ví của một tài khoản.
//! Vào ví bằng cách bấm "Lưu" (chương trình `claimable`), nhập mã nhận (`purpose = claim`), hay
//! được cấp qua `grant_voucher` (`customers`, `support`, `automations`, nhân viên cấp tay). Gọi lại
//! cùng `source` + `source_ref` trả voucher cũ, không cấp thêm (unique index quyết định).
//!
//! Số voucher phát (`voucher_quota`) và số lần mỗi người nhận (`per_user_claim_limit`) là bộ đếm
//! `Update::adjust` có trần trong transaction cấp: hai người nhận cùng lúc không vượt. Dữ liệu cá
//! nhân: ví có trong bản xuất; xoá tài khoản thì voucher chưa dùng bị thu hồi, voucher đã dùng giữ
//! cho chứng từ nhưng bỏ liên kết người.

use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Bounds, Col, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_kernel::unstable::throttle::Throttle;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{GrantVoucher, Voucher, VoucherSource, VoucherStatus};
use crate::entity::{code, customer_usage, promotion, reminder, voucher};
use crate::evaluate::code_key;
use crate::events;
use crate::model::{Purpose, Status, Trigger};
use crate::service::{PromotionsService, now, read_fresh};
use autoxide_kernel::event::Change;

pub(crate) fn voucher_not_found() -> Error {
    Error::not_found("promotions.voucher_not_found", "There is no such voucher.")
}

fn source_str(source: VoucherSource) -> &'static str {
    match source {
        VoucherSource::Claim => "claim",
        VoucherSource::ClaimCode => "claim_code",
        VoucherSource::Grant => "grant",
        VoucherSource::Loyalty => "loyalty",
        VoucherSource::PurchaseReward => "purchase_reward",
        VoucherSource::Birthday => "birthday",
        VoucherSource::Referral => "referral",
        VoucherSource::Compensation => "compensation",
        VoucherSource::Automation => "automation",
    }
}

fn parse_source(text: &str) -> VoucherSource {
    match text {
        "claim" => VoucherSource::Claim,
        "claim_code" => VoucherSource::ClaimCode,
        "loyalty" => VoucherSource::Loyalty,
        "purchase_reward" => VoucherSource::PurchaseReward,
        "birthday" => VoucherSource::Birthday,
        "referral" => VoucherSource::Referral,
        "compensation" => VoucherSource::Compensation,
        "automation" => VoucherSource::Automation,
        _ => VoucherSource::Grant,
    }
}

pub(crate) fn status_str(status: VoucherStatus) -> &'static str {
    match status {
        VoucherStatus::Available => "available",
        VoucherStatus::Held => "held",
        VoucherStatus::Used => "used",
        VoucherStatus::Expired => "expired",
        VoucherStatus::Revoked => "revoked",
    }
}

fn parse_status(text: &str) -> VoucherStatus {
    match text {
        "held" => VoucherStatus::Held,
        "used" => VoucherStatus::Used,
        "expired" => VoucherStatus::Expired,
        "revoked" => VoucherStatus::Revoked,
        _ => VoucherStatus::Available,
    }
}

pub(crate) fn present(row: &voucher::Model) -> Voucher {
    Voucher {
        id: row.id,
        promotion_id: row.promotion_id,
        holder_user_id: row.holder_user_id,
        status: parse_status(&row.status),
        source: parse_source(&row.source),
        source_ref: row.source_ref.clone(),
        valid_from: row.valid_from,
        expires_at: row.expires_at,
        issued_at: row.issued_at,
        used_order_id: row.used_order_id,
    }
}

fn title_param(row: &promotion::Model) -> String {
    row.id.to_string()
}

impl PromotionsService {
    /// Cấp voucher vào ví.
    pub(crate) async fn grant_voucher(
        &self,
        tenant: &TenantContext,
        request: &GrantVoucher,
        actor: Actor,
    ) -> Result<Submitted<Voucher>, Error> {
        if request.source_ref.trim().is_empty() || request.source_ref.chars().count() > 200 {
            return Err(Error::validation(vec![FieldError::new(
                "source_ref",
                "length",
                "must be 1 to 200 characters long",
            )]));
        }
        self.issue(
            tenant,
            request.promotion_id,
            request.user_id,
            request.source,
            &request.source_ref,
            actor,
            None,
        )
        .await
    }

    /// Ghi một voucher: trong một transaction cộng số đã phát (trần `voucher_quota`), số lần
    /// người này nhận (trần `per_user_claim_limit`, chỉ với lưu / mã nhận), rồi chèn.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn issue(
        &self,
        tenant: &TenantContext,
        promotion_id: Uuid,
        user_id: Uuid,
        source: VoucherSource,
        source_ref: &str,
        actor: Actor,
        reason: Option<&str>,
    ) -> Result<Submitted<Voucher>, Error> {
        let existing = || async {
            let found = read_fresh(
                tenant,
                Cond::all()
                    .with(voucher::Model::PROMOTION_ID.eq(promotion_id))
                    .with(voucher::Model::HOLDER_USER_ID.eq(Some(user_id)))
                    .with(voucher::Model::SOURCE.eq(source_str(source).to_owned()))
                    .with(voucher::Model::SOURCE_REF.eq(source_ref.to_owned())),
            )
            .await?;
            Ok::<_, Error>(found.into_iter().next())
        };
        if let Some(found) = existing().await? {
            return Ok(Submitted::Replayed(present(&found)));
        }
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let program = transaction
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(promotion_id))
            .one()
            .await?
            .ok_or_else(|| crate::programs::not_found(promotion_id))?;
        let status = Status::parse(&program.status).unwrap_or(Status::Draft);
        if program.trigger != Trigger::Voucher.as_str()
            || !matches!(status, Status::Scheduled | Status::Active)
            || program.ends_at <= at
        {
            return Err(crate::programs::transitions::invalid_transition(status, Status::Active));
        }
        let tenant_id = TenantKey::new(tenant.id());
        let issued = transaction
            .update::<promotion::Model>()
            .adjust(
                promotion::Model::ISSUED_COUNT,
                1,
                Bounds::new(0, program.voucher_quota.unwrap_or(i64::MAX)),
            )
            .filter(promotion::Model::ID.eq(promotion_id))
            .exec()
            .await?;
        if issued == 0 {
            return Err(Error::conflict(
                "promotions.voucher_quota_exhausted",
                "Promotion `{title}` has given out all its vouchers.",
            )
            .with_param("title", title_param(&program)));
        }
        if matches!(source, VoucherSource::Claim | VoucherSource::ClaimCode)
            && let Some(limit) = program.per_user_claim_limit
        {
            let key = format!("user:{user_id}");
            transaction
                .insert(customer_usage::Model {
                    id: Uuid::now_v7(),
                    tenant_id,
                    promotion_id,
                    subject: "claim".to_owned(),
                    buyer_key: key.clone(),
                    period_key: "lifetime".to_owned(),
                    used: 0,
                })
                .on_conflict_do_nothing([
                    customer_usage::Model::TENANT_ID.key(),
                    customer_usage::Model::PROMOTION_ID.key(),
                    customer_usage::Model::SUBJECT.key(),
                    customer_usage::Model::BUYER_KEY.key(),
                    customer_usage::Model::PERIOD_KEY.key(),
                ])
                .exec()
                .await?;
            let claimed = transaction
                .update::<customer_usage::Model>()
                .adjust(customer_usage::Model::USED, 1, Bounds::new(0, i64::from(limit)))
                .filter(customer_usage::Model::PROMOTION_ID.eq(promotion_id))
                .filter(customer_usage::Model::SUBJECT.eq("claim".to_owned()))
                .filter(customer_usage::Model::BUYER_KEY.eq(key))
                .filter(customer_usage::Model::PERIOD_KEY.eq("lifetime".to_owned()))
                .exec()
                .await?;
            if claimed == 0 {
                return Err(Error::conflict(
                    "promotions.claim_limit_reached",
                    "You have received all the vouchers allowed for promotion `{title}`.",
                )
                .with_param("title", title_param(&program)));
            }
        }
        let valid_from = std::cmp::max(program.starts_at, at);
        let expires_at = program.voucher_valid_days.map_or(program.ends_at, |days| {
            std::cmp::min(
                at + autoxide_kernel::time::Duration::from_hours(24 * (i64::from(days))),
                program.ends_at,
            )
        });
        let id = Uuid::now_v7();
        let row = voucher::Model {
            id,
            tenant_id,
            promotion_id,
            holder_user_id: Some(user_id),
            status: "available".to_owned(),
            source: source_str(source).to_owned(),
            source_ref: source_ref.to_owned(),
            valid_from,
            expires_at,
            issued_at: at,
            used_order_id: None,
            updated_at: at,
        };
        // Unique (`tenant_id`, `promotion_id`, `holder_user_id`, `source`, `source_ref`): lần gọi đua cùng khoá đã
        // chèn trước thì không chèn, bỏ transaction (trả lại số đã phát) và trả voucher có sẵn.
        let inserted = transaction
            .insert(row.clone())
            .on_conflict_do_nothing([
                voucher::Model::TENANT_ID.key(),
                voucher::Model::PROMOTION_ID.key(),
                voucher::Model::HOLDER_USER_ID.key(),
                voucher::Model::SOURCE.key(),
                voucher::Model::SOURCE_REF.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            transaction.rollback().await?;
            return existing()
                .await?
                .map(|found| Submitted::Replayed(present(&found)))
                .ok_or_else(voucher_not_found);
        }
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                Some(format!("promotions.voucher:{id}")),
                &events::VoucherIssued(Change::created(events::VoucherIssuedSnapshot {
                    id,
                    promotion_id,
                    org_id: program.org_id,
                    user_id,
                    source: source_str(source).to_owned(),
                    source_ref: source_ref.to_owned(),
                    reason: reason.map(str::to_owned),
                })),
            )
            .await?;
        transaction.commit().await?;
        Ok(Submitted::Created(present(&row)))
    }

    /// Người mua bấm "Lưu" voucher của chương trình `claimable`.
    pub(crate) async fn claim(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        promotion_id: Uuid,
    ) -> Result<Submitted<Voucher>, Error> {
        let program = tenant
            .db()
            .read()
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(promotion_id))
            .one()
            .await?
            .filter(|row| row.claimable && row.public)
            .ok_or_else(|| crate::programs::not_found(promotion_id))?;
        if program.claim_requires_verified_phone {
            // Xác thực số điện thoại thuộc `auth` / `customers` (bước 47); chưa có cách hỏi.
            return Err(Error::new(
                ErrorKind::Forbidden,
                "promotions.claim_requires_verified_phone",
                "A verified phone number is needed to receive this voucher.",
            ));
        }
        let user = principal.user_id();
        // Mỗi lần lưu một `source_ref` mới; số lần do `per_user_claim_limit` chặn.
        let taken = read_fresh(
            tenant,
            Cond::all()
                .with(voucher::Model::PROMOTION_ID.eq(promotion_id))
                .with(voucher::Model::HOLDER_USER_ID.eq(Some(user)))
                .with(voucher::Model::SOURCE.eq("claim".to_owned())),
        )
        .await?
        .len();
        let source_ref = if program.per_user_claim_limit.unwrap_or(1) <= 1 {
            "claim".to_owned()
        } else {
            format!("claim:{}", taken + 1)
        };
        self.issue(
            tenant,
            promotion_id,
            user,
            VoucherSource::Claim,
            &source_ref,
            Actor::from(principal),
            None,
        )
        .await
    }

    /// Người mua nhập mã nhận (`purpose = claim`): cấp một voucher vào ví. Giới hạn số lần thử
    /// theo người mua (rate limiting của kernel).
    pub(crate) async fn claim_code(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entered: &str,
    ) -> Result<Submitted<Voucher>, Error> {
        let throttle = Throttle::new("promotions", 10, Duration::from_secs(600))?;
        let user = principal.user_id();
        if !throttle.hit(tenant, &format!("claim_code:{user}")).await?.is_allowed() {
            return Err(Error::new(
                ErrorKind::TooManyRequests,
                "promotions.too_many_attempts",
                "Too many codes tried; wait a few minutes and try again.",
            ));
        }
        let key = code_key(entered);
        let found = tenant
            .db()
            .read()
            .find::<code::Model>()
            .filter(code::Model::CODE_KEY.eq(key))
            .filter(code::Model::PURPOSE.eq(Purpose::Claim.as_str().to_owned()))
            .one()
            .await?
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::Validation,
                    "promotions.code_invalid",
                    "Code `{code}` does not exist.",
                )
                .with_param("code", entered)
            })?;
        self.issue(
            tenant,
            found.promotion_id,
            user,
            VoucherSource::ClaimCode,
            &found.code_key,
            Actor::from(principal),
            None,
        )
        .await
    }

    /// Ví voucher của một tài khoản, hết hạn gần nhất trước.
    pub(crate) async fn vouchers_of(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        status: Option<VoucherStatus>,
    ) -> Result<Vec<Voucher>, Error> {
        wallet(tenant, user_id, status).await
    }

    /// Ví voucher của tài khoản `user_id` cho nhân viên (tool MCP): chỉ voucher của chương trình
    /// thuộc nút trong phạm vi `promotions.read` của `principal` — như REST, không thấy dữ liệu
    /// của nhánh khác.
    pub(crate) async fn vouchers_of_in_scope(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        status: Option<VoucherStatus>,
    ) -> Result<Vec<Voucher>, Error> {
        principal.may_attempt(&crate::permissions::READ)?;
        let vouchers = self.vouchers_of(tenant, user_id, status).await?;
        let mut ids: Vec<Uuid> = vouchers.iter().map(|voucher| voucher.promotion_id).collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return Ok(vouchers);
        }
        let visible: Vec<(Uuid,)> = tenant
            .db()
            .read()
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.is_in(ids))
            .filter(principal.scope(
                &crate::permissions::READ,
                promotion::Model::ORG_ID,
                None::<Col<promotion::Model, Uuid>>,
            )?)
            .select((promotion::Model::ID,))
            .all()
            .await?;
        Ok(vouchers
            .into_iter()
            .filter(|voucher| visible.contains(&(voucher.promotion_id,)))
            .collect())
    }

    /// Một trang ví voucher (hết hạn gần nhất trước).
    pub(crate) async fn wallet(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        status: Option<VoucherStatus>,
        page: &PageRequest,
    ) -> Result<Page<Voucher>, Error> {
        let read = tenant.db().read();
        let mut select =
            read.find::<voucher::Model>().filter(voucher::Model::HOLDER_USER_ID.eq(Some(user_id)));
        if let Some(status) = status {
            select = select.filter(voucher::Model::STATUS.eq(status_str(status).to_owned()));
        }
        let page = select
            .page_by(voucher::Model::EXPIRES_AT, |row| row.expires_at, voucher::Model::ID, page)
            .await?;
        Ok(page.map(|row| present(&row)))
    }

    /// Job `promotions.expire_vouchers` (mỗi giờ): voucher còn trong ví đã quá hạn → `expired`,
    /// theo lô, không phát event cho từng voucher.
    pub(crate) async fn expire_vouchers(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let expired = transaction
            .update::<voucher::Model>()
            .set(voucher::Model::STATUS, "expired".to_owned())
            .set(voucher::Model::UPDATED_AT, at)
            .filter(voucher::Model::STATUS.eq("available".to_owned()))
            .filter(voucher::Model::EXPIRES_AT.lte(at))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(expired)
    }
}

#[autoxide_kernel::async_trait]
impl PersonalData for PromotionsPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let vouchers = wallet(tenant, user_id, None).await?;
        let reminders = tenant
            .db()
            .read()
            .find::<reminder::Model>()
            .filter(reminder::Model::USER_ID.eq(user_id))
            .all()
            .await?;
        Ok(json!({
            "vouchers": vouchers,
            "reminders": reminders.iter().map(|found| json!({
                "promotion_id": found.promotion_id, "remind_at": found.remind_at, "sent_at": found.sent_at,
            })).collect::<Vec<_>>(),
        }))
    }
}

/// Xoá tài khoản (Luật 91/2025): voucher chưa dùng → `revoked`; mọi voucher bỏ liên kết người
/// (voucher đã dùng giữ cho chứng từ); lời nhắc bị xoá. Nhận lại event không sao. Cùng là bản xuất dữ liệu
/// cá nhân; chỉ cần database của khách nên dùng được cả khi module đang tắt (chế độ "nghỉ").
pub(crate) struct PromotionsPrivacy;

#[autoxide_kernel::async_trait]
impl EventHandler for PromotionsPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        erase_user(&event.tenant, user_id).await?;
        tracing::info!(user_id = %user_id, "vouchers of a deleted user revoked");
        Ok(())
    }
}

/// Thu hồi voucher chưa dùng và bỏ liên kết người của tài khoản đã xoá.
pub(crate) async fn erase_user(tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
    let at = now();
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<voucher::Model>()
        .set(voucher::Model::STATUS, "revoked".to_owned())
        .set(voucher::Model::UPDATED_AT, at)
        .filter(voucher::Model::HOLDER_USER_ID.eq(Some(user_id)))
        .filter(voucher::Model::STATUS.eq("available".to_owned()))
        .exec()
        .await?;
    transaction
        .update::<voucher::Model>()
        .set(voucher::Model::HOLDER_USER_ID, None)
        .set(voucher::Model::UPDATED_AT, at)
        .filter(voucher::Model::HOLDER_USER_ID.eq(Some(user_id)))
        .exec()
        .await?;
    transaction
        .delete::<reminder::Model>()
        .filter(reminder::Model::USER_ID.eq(user_id))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(())
}

impl PromotionsService {
    /// Cấp tay một voucher (lý do bắt buộc, có trong event → audit).
    pub(crate) async fn grant_by_hand(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: &str,
        user_id: Uuid,
        reference: Option<String>,
    ) -> Result<autoxide_kernel::unstable::reference::Submitted<Voucher>, Error> {
        if !(3..=500).contains(&reason.trim().chars().count()) {
            return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                "reason",
                "length",
                "must be 3 to 500 characters long",
            )]));
        }
        let program = self.promotion(tenant, principal, id).await?;
        crate::service::readable(
            principal,
            &tenant.db().read(),
            &crate::permissions::VOUCHERS_GRANT,
            program.row.org_id,
            || crate::programs::not_found(id),
        )
        .await?;
        let source_ref = reference.unwrap_or_else(|| format!("grant:{}", Uuid::now_v7()));
        tracing::info!(promotion_id = %id, user_id = %user_id, "voucher granted by hand");
        let source_ref: String = source_ref.chars().take(200).collect();
        self.issue(
            tenant,
            id,
            user_id,
            VoucherSource::Grant,
            &source_ref,
            Actor::from(principal),
            Some(reason.trim()),
        )
        .await
    }
}

/// Ví voucher của tài khoản `user_id`, hết hạn gần nhất trước. Không cần service: dùng được cả khi module
/// đang tắt (chế độ "nghỉ", bước 70 P9).
async fn wallet(
    tenant: &TenantContext,
    user_id: Uuid,
    status: Option<VoucherStatus>,
) -> Result<Vec<Voucher>, Error> {
    let read = tenant.db().read();
    let mut select =
        read.find::<voucher::Model>().filter(voucher::Model::HOLDER_USER_ID.eq(Some(user_id)));
    if let Some(status) = status {
        select = select.filter(voucher::Model::STATUS.eq(status_str(status).to_owned()));
    }
    Ok(select
        .order_asc(voucher::Model::EXPIRES_AT)
        .order_asc(voucher::Model::ID)
        .all()
        .await?
        .iter()
        .map(present)
        .collect())
}

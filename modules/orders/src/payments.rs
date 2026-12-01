//! Thanh toán của đơn (mục 3): lượt thu đi qua `ledger` (cổng thanh toán có giấy phép hay VietQR
//! về tài khoản của người bán — D-187, D-216); `orders` không giữ tiền. Hạn thanh toán là
//! `expires_at` của `ledger` (D-218). `ledger.payment_succeeded` → đơn `confirmed`; thanh toán tới
//! sau khi đơn đã huỷ → hoàn tự động (`late_payment`). Job `orders.expire_unpaid` huỷ đơn quá hạn.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, ScopeExt, TenantContext, TenantId};
use autoxide_ledger::api::{FlowMode, NewPayment, NewRefund, NewTransferPayment};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{FundsFlow, OrderStatus};
use crate::entity::{order, payment};
use crate::errors;
use crate::events::{Change, PaymentRecorded};
use crate::lifecycle::{self, Applied, Cause, Transition};
use crate::service::OrdersService;

pub(crate) const PURPOSE_ORDER: &str = "order";
pub(crate) const PENDING: &str = "pending";
pub(crate) const SUCCEEDED: &str = "succeeded";
pub(crate) const REFUNDED: &str = "refunded";
pub(crate) const REFUNDED_PARTIAL: &str = "refunded_partial";
/// Khoản đã thu (kể cả đã hoàn một phần / toàn bộ).
pub(crate) const COLLECTED: [&str; 3] = [SUCCEEDED, REFUNDED_PARTIAL, REFUNDED];
pub(crate) const UNPAID: &str = "unpaid";
pub(crate) const COD_PENDING: &str = "cod_pending";
pub(crate) const PAID: &str = "paid";
/// COD thu nhiều lần (giao nhiều lần): đã thu một phần.
pub(crate) const PARTIALLY_PAID: &str = "partially_paid";
/// Event của `ledger` khi đối tác báo đã thu.
pub(crate) const LEDGER_PAYMENT_SUCCEEDED: &str = "ledger.payment_succeeded";

/// Cách thu của một đơn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    /// Thu khi giao (hãng thu hộ).
    Cod,
    /// Chuyển khoản theo mã VietQR tới tài khoản của người bán (`ledger` khớp biến động số dư).
    Transfer,
    /// Qua cổng thanh toán (`card`, `wallet`… — phương thức của cổng).
    Gateway,
}

impl Method {
    pub(crate) fn parse(raw: &str) -> Method {
        match raw {
            "cod" => Method::Cod,
            "bank_transfer" | "vietqr_transfer" => Method::Transfer,
            _ => Method::Gateway,
        }
    }
}

pub(crate) fn funds_flow(mode: FlowMode) -> FundsFlow {
    match mode {
        FlowMode::SelfCollect => FundsFlow::SelfCollect,
        FlowMode::PartnerCollect => FundsFlow::PartnerCollect,
        FlowMode::SplitAtGateway => FundsFlow::SplitAtGateway,
    }
}

/// Kết quả ghi một lượt thu `ledger` báo đã thu vào khoản của đơn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recorded {
    /// Đã ghi từ trước (event giao lại), đơn đã huỷ: không làm gì thêm.
    Already,
    /// Đã ghi từ trước (event giao lại), đơn còn đi tiếp: đã tính vào đơn — báo lại `ledger` giữ khoản
    /// (lần trước có thể lỗi sau commit).
    AlreadyCounted,
    /// Tính vào đơn.
    Counted,
    /// Đơn đã huỷ: ghi đã thu, hoàn tự động (`late_payment`).
    Late,
    /// Khoản đã bị thay bằng lần thử mới: không tính vào đơn, hoàn qua đối tác (UT-6 L4).
    Superseded,
}

/// Mã tham chiếu của khoản thu gửi `ledger`: `orders:<order>:<purpose>:<lần>`.
pub(crate) fn reference(order: Uuid, purpose: &str, attempt: u32) -> String {
    format!("orders:{order}:{purpose}:{attempt}")
}

/// Việc người mua phải làm để trả một khoản (`payment_actions[]`, D-216).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Action {
    /// `redirect`, `qr`, `cod`, `none`.
    pub kind: String,
    pub redirect_url: Option<String>,
    pub qr_payload: Option<String>,
    pub transfer_code: Option<String>,
    /// `kind = none`: vì sao lượt thu chưa khởi tạo được (đối tác từ chối…). Dòng cũ không có.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StartFailure>,
}

/// Lỗi lần khởi tạo lượt thu gần nhất, giữ đủ để dịch lại theo ngôn ngữ của người gọi: `code` (cũng
/// là i18n key), câu mẫu tiếng Anh và giá trị điền. Lỗi nội bộ chỉ có mã và câu chung (không lộ
/// nguyên nhân gốc).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StartFailure {
    pub code: String,
    pub template: String,
    #[serde(default)]
    pub params: Vec<(String, String)>,
}

impl StartFailure {
    pub(crate) fn of(error: &Error) -> StartFailure {
        StartFailure {
            code: error.code().to_owned(),
            template: error.template().to_owned(),
            params: error
                .params()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
        }
    }

    /// Dựng lại `Error` (chỉ để lấy thông báo đã dịch qua `Translations::message`).
    pub(crate) fn to_error(&self) -> Error {
        let mut error = Error::new(
            autoxide_kernel::error::ErrorKind::Validation,
            self.code.clone(),
            self.template.clone(),
        );
        for (name, value) in &self.params {
            error = error.with_param(name.clone(), value);
        }
        error
    }
}

impl OrdersService {
    /// Tạo lượt thu ở `ledger` cho khoản `pending` của đơn; ghi hạn thật của `ledger` làm
    /// `payment_due_at` và việc người mua phải làm. Gọi lại khi đã có lượt thu: không làm gì.
    pub(crate) async fn start_payment(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        return_url: Option<String>,
    ) -> Result<(), Error> {
        let ledger =
            self.ledger.clone().ok_or_else(|| errors::payment_method_unavailable("gateway"))?;
        let order = self.order(tenant, order_id).await?;
        let row = payment::Entity::find()
            .filter(payment::Column::OrderId.eq(order_id))
            .filter(payment::Column::Status.eq(PENDING))
            .scoped(tenant)
            .order_by_desc(payment::Column::Id)
            // Kết nối ghi: ngay sau khi một lần thử mới vừa commit (`replace_ended_attempt`) vẫn thấy nó.
            .one(tenant.database().write())
            .await?
            .ok_or_else(errors::order_not_found)?;
        if row.ledger_payment_id.is_some() {
            return Ok(());
        }
        let amount = Money::from_columns(row.amount_minor, &row.currency)?;
        let org = OrgId::from_uuid(order.org_id);
        // Lần thử lại (UT-6 L4) không sống quá hạn cũ của đơn: `ledger` cho lượt thu — và link ở đối tác —
        // hết hạn đúng lúc đó; tiền về sau đó đi đường `late_payment` của `ledger`.
        let cap = order.payment_due_at.filter(|_| crate::payment_attempts::is_retry(&row));
        // Hạn đã qua (đơn vừa quá hạn giữa lúc kiểm và lúc tạo lượt thu): báo đúng lỗi hết hạn, không để
        // `ledger` từ chối `expires_by` rồi bị đổi thành "phương thức không dùng được" (rà #591 N1).
        if cap.is_some_and(|cap| cap <= crate::service::now()) {
            return Err(errors::payment_expired());
        }
        let description = format!("Order {}", order.number);
        let created =
            match Method::parse(&row.method) {
                Method::Transfer => {
                    let request = NewTransferPayment::new(
                        org,
                        amount,
                        description,
                        "orders",
                        row.reference.clone(),
                    )
                    .source_id(order_id.to_string());
                    let request = match cap {
                        Some(cap) => request.expires_by(cap),
                        None => request,
                    };
                    ledger.create_transfer_payment(tenant, Actor::system(), request).await
                }
                Method::Gateway => {
                    let mut request = NewPayment::new(
                        org,
                        row.method.clone(),
                        amount,
                        description,
                        "orders",
                        row.reference.clone(),
                    )
                    .source_id(order_id.to_string());
                    // Trả góp: chọn đúng bộ nối của đối tác người mua chọn.
                    if let Some(plan) = row.installment.as_deref().and_then(|raw| {
                        serde_json::from_str::<crate::checkout::Installment>(raw).ok()
                    }) {
                        request.provider = Some(plan.partner);
                    }
                    if let Some(url) = return_url {
                        request = request.return_url(url);
                    }
                    if let Some(cap) = cap {
                        request = request.expires_by(cap);
                    }
                    ledger.create_payment(tenant, Actor::system(), request).await
                }
                Method::Cod => return Ok(()),
            }
            .map_err(|error| {
                // Ô `return_url` bị ledger từ chối: giữ đúng lý do — sai định dạng hay không thuộc cửa hàng.
                let return_url = error.fields().iter().find(|field| field.field == "return_url");
                if error.code() == "validation_failed"
                    && let Some(field) = return_url
                {
                    if field.code == "format" {
                        errors::return_url_invalid()
                    } else {
                        errors::return_url_not_allowed()
                    }
                } else if error.code() == "validation_failed" {
                    errors::payment_method_unavailable(&row.method)
                } else {
                    error
                }
            });
        let created = match created {
            Ok(created) => created.into_inner(),
            Err(error) => {
                // Ghi lý do vào khoản (`payment_actions[].error`): người mua và client biết phải sửa
                // gì trước khi mở lại lượt thu. Ghi hỏng thì chỉ log — lỗi gốc vẫn trả về.
                if let Err(failed) = self.record_start_failure(tenant, row.id, &error).await {
                    tracing::warn!(order_id = %order_id, code = failed.code(), "payment failure not recorded");
                }
                return Err(error);
            }
        };
        let action = Action {
            kind: if created.checkout_url.is_some() { "redirect" } else { "qr" }.to_owned(),
            redirect_url: created.checkout_url.clone(),
            qr_payload: created.qr_payload.clone(),
            transfer_code: created.transfer_code.clone(),
            error: None,
        };
        // Lần thử lại (UT-6 L4) không kéo dài hạn của đơn: hạn là hạn cũ hay hạn của lượt thu mới, cái
        // nào sớm hơn — từ chối rồi mở lại nhiều lần không giữ hàng mãi.
        let due = match order.payment_due_at {
            Some(old) if crate::payment_attempts::is_retry(&row) => old.min(created.expires_at),
            _ => created.expires_at,
        };
        let mut updated: payment::ActiveModel = row.into();
        updated.ledger_payment_id = Set(Some(created.id));
        updated.gateway = Set(Some(created.provider.clone()));
        updated.action = Set(Some(serde_json::to_string(&action).map_err(Error::internal)?));
        updated.expires_at = Set(Some(due));
        updated.updated_at = Set(crate::service::now());
        let database = tenant.database();
        let transaction = database.begin_write().await?;
        updated.update(&transaction).await?;
        order::Entity::update_many()
            .col_expr(order::Column::PaymentDueAt, sea_orm::sea_query::Expr::value(due))
            .filter(order::Column::Id.eq(order_id))
            .scoped(tenant)
            .exec(&transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Khoản `payment_id` chưa có lượt thu ở `ledger`: ghi `kind = none` kèm lỗi lần khởi tạo vừa rồi.
    async fn record_start_failure(
        &self,
        tenant: &TenantContext,
        payment_id: Uuid,
        error: &Error,
    ) -> Result<(), Error> {
        let action = Action {
            kind: "none".to_owned(),
            redirect_url: None,
            qr_payload: None,
            transfer_code: None,
            error: Some(StartFailure::of(error)),
        };
        let raw = serde_json::to_string(&action).map_err(Error::internal)?;
        payment::Entity::update_many()
            .col_expr(payment::Column::Action, sea_orm::sea_query::Expr::value(raw))
            .col_expr(
                payment::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(crate::service::now()),
            )
            .filter(payment::Column::Id.eq(payment_id))
            .filter(payment::Column::LedgerPaymentId.is_null())
            .scoped(tenant)
            .exec(tenant.database().write())
            .await?;
        Ok(())
    }

    /// Một đơn của khách, hoặc 404.
    pub(crate) async fn order(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<order::Model, Error> {
        order::Entity::find_by_id(id)
            .scoped(tenant)
            .one(tenant.database().read())
            .await?
            .ok_or_else(errors::order_not_found)
    }

    /// `ledger` báo đã thu khoản `ledger_payment` của đơn: đơn `pending_payment` → `confirmed`. Gọi
    /// lại (event giao hai lần) không ghi thêm. Đơn đã huỷ → hoàn tự động.
    pub(crate) async fn payment_succeeded(
        &self,
        tenant: &TenantContext,
        ledger_payment: Uuid,
        amount: Money,
    ) -> Result<(), Error> {
        let Some(row) = payment::Entity::find()
            .filter(payment::Column::LedgerPaymentId.eq(ledger_payment))
            .scoped(tenant)
            .one(tenant.database().read())
            .await?
        else {
            return Ok(());
        };
        let (database, outbox) = (tenant.database(), &self.outbox);
        let payment_id = row.id;
        let recorded = database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                let current = lifecycle::lock(&transaction, tenant, row.order_id).await?;
                let stored = payment::Entity::find_by_id(payment_id)
                    .scoped(tenant)
                    .one(&transaction)
                    .await?
                    .ok_or_else(errors::order_not_found)?;
                if stored.status == SUCCEEDED {
                    return Ok(if current.status == OrderStatus::Cancelled.as_str() {
                        Recorded::Already
                    } else {
                        Recorded::AlreadyCounted
                    });
                }
                // Quyết định "đã bị thay" đọc trên dòng sau khoá đơn (UT-6 L4): lần thay lượt cũng khoá
                // dòng đơn, nên không có khe giữa lúc đọc và lúc ghi. Không tính vào đơn; hoàn sau commit.
                if crate::payment_attempts::superseded(&stored) {
                    return Ok(Recorded::Superseded);
                }
                // Khoản nhận khác tiền của khoản thanh toán (vd đối soát `ledger` chấp nhận một khoản
                // ngoại tệ, P17): không ghi số đơn vị nhỏ của tiền khác vào đơn. Lỗi có mã rõ, cảnh báo
                // và số đo cho người vận hành; event thử lại rồi vào dead-letter (giao lại không đổi được
                // tiền tệ). Người vận hành hoàn khoản qua `ledger` — xem docs/MONEY.md.
                if amount.currency().code() != stored.currency {
                    metrics::counter!("orders_payment_currency_mismatch_total").increment(1);
                    tracing::error!(
                        order_id = %current.id,
                        payment_id = %stored.id,
                        received = amount.currency().code(),
                        currency = %stored.currency,
                        "a payment was received in another currency than its order; refund it by hand"
                    );
                    return Err(errors::received_currency_mismatch(
                        stored.id,
                        amount.currency().code(),
                        &stored.currency,
                    ));
                }
                let now = crate::service::now();
                let purpose = stored.purpose.clone();
                let mut paid: payment::ActiveModel = stored.into();
                paid.status = Set(SUCCEEDED.to_owned());
                paid.succeeded_at = Set(Some(now));
                paid.updated_at = Set(now);
                paid.update(&transaction).await?;
                let late = current.status == OrderStatus::Cancelled.as_str();
                // Cộng có kiểm (PT-5, PT-6): tràn `i64` (hay tiền khác tiền của đơn, đã chặn ở trên) là
                // lỗi — event vào dead-letter để người xử lý.
                let paid_minor = autoxide_kernel::money::Money::from_columns(
                    current.paid_minor,
                    &current.currency,
                )?
                .checked_add(amount)?
                .minor();
                let order_id = current.id;
                // Trả trước một phần (D-232): khoản lúc đặt → `partially_paid`; phần còn lại →
                // `paid`, đơn đã xác nhận từ trước nên không chuyển trạng thái.
                let balance = purpose == crate::advance::PURPOSE_BALANCE;
                let status_after =
                    if purpose == crate::advance::PURPOSE_ADVANCE { PARTIALLY_PAID } else { PAID };
                if !late && let Some(next) = crate::advance_flow::status_after_payment(&purpose) {
                    crate::entity::advance_plan::Entity::update_many()
                        .col_expr(
                            crate::entity::advance_plan::Column::Status,
                            sea_orm::sea_query::Expr::value(next),
                        )
                        .col_expr(
                            crate::entity::advance_plan::Column::UpdatedAt,
                            sea_orm::sea_query::Expr::value(now),
                        )
                        .filter(crate::entity::advance_plan::Column::OrderId.eq(current.id))
                        .scoped(tenant)
                        .exec(&transaction)
                        .await?;
                }
                if late || balance {
                    // Không mở lại đơn đã huỷ: ghi đã thu, hoàn bằng job.
                    order::Entity::update_many()
                        .col_expr(
                            order::Column::PaidMinor,
                            sea_orm::sea_query::Expr::value(paid_minor),
                        )
                        .col_expr(
                            order::Column::PaymentStatus,
                            sea_orm::sea_query::Expr::value(if late {
                                current.payment_status.clone()
                            } else {
                                PAID.to_owned()
                            }),
                        )
                        .filter(order::Column::Id.eq(order_id))
                        .scoped(tenant)
                        .exec(&transaction)
                        .await?;
                } else {
                    let transition =
                        Transition::new(OrderStatus::Confirmed, Cause::Payment, Actor::system());
                    let applied = lifecycle::apply(
                        &transaction,
                        tenant,
                        outbox,
                        current,
                        &transition,
                        |row| {
                            row.paid_minor = Set(paid_minor);
                            row.payment_status = Set(status_after.to_owned());
                        },
                    )
                    .await?;
                    if let Applied::Already(order) = applied {
                        order::Entity::update_many()
                            .col_expr(
                                order::Column::PaidMinor,
                                sea_orm::sea_query::Expr::value(paid_minor),
                            )
                            .filter(order::Column::Id.eq(order.id))
                            .scoped(tenant)
                            .exec(&transaction)
                            .await?;
                    }
                }
                let event = PaymentRecorded(Change::after(json!({
                    "order_id": order_id, "payment_id": payment_id, "amount": amount, "late": late,
                })));
                outbox
                    .record(
                        &transaction,
                        tenant,
                        Actor::system(),
                        Some(format!("orders.order:{order_id}")),
                        &event,
                    )
                    .await?;
                transaction.commit().await?;
                Ok(if late { Recorded::Late } else { Recorded::Counted })
            })
            .await?;
        // Một luật "muộn" (rà #591 C1): `orders` quyết giữ hay hoàn. Đã tính vào đơn thì báo `ledger` giữ
        // khoản — mục `late_payment` (nếu `ledger` thấy tiền về sau hạn / sau khi báo hỏng) đóng, không ai hoàn
        // tay tiền của đơn đang đi tiếp. Lỗi thì event thử lại (`AlreadyCounted` gọi lại).
        if matches!(recorded, Recorded::Counted | Recorded::AlreadyCounted)
            && let Some(ledger) = &self.ledger
        {
            ledger.keep_late_payment(tenant, ledger_payment).await?;
        }
        if recorded == Recorded::Superseded {
            return self.refund_superseded(tenant, &row, ledger_payment, amount).await;
        }
        if recorded == Recorded::Late
            && let Some(ledger) = &self.ledger
        {
            let refund = NewRefund::new(
                ledger_payment,
                amount,
                "late_payment",
                format!("orders:{}:late", row.order_id),
            );
            match ledger.refund(tenant, Actor::system(), refund).await {
                Ok(_) => {}
                // Đối tác / sổ từ chối hẳn: gửi lại không bao giờ được, không để event thử lại tới
                // dead-letter. `ledger` để lại mục ở hàng chờ đối soát cho người vận hành hoàn tay:
                // `late_payment` (lượt thu về muộn) hay `refund_failed` (mọi lượt hoàn bị từ chối khác, vd
                // đơn bị huỷ trước hạn rồi tiền mới về). 409 / 429 / 5xx là lỗi tạm: event thử lại cùng mã.
                Err(error) if autoxide_ledger::api::refund_refused(&error) => {
                    tracing::warn!(
                        order_id = %row.order_id,
                        code = error.code(),
                        "late payment refused by the partner; left to the reconciliation queue"
                    );
                }
                Err(error) => {
                    tracing::warn!(order_id = %row.order_id, code = error.code(), "late payment not refunded yet");
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// Một lô đơn `pending_payment` quá `payment_due_at` trong `database` (mọi khách) → `cancelled`;
    /// bên giữ chỗ trả lại khi nghe `orders.order_cancelled`. Trả số đơn đã huỷ.
    pub(crate) async fn expire_unpaid(
        &self,
        database: &autoxide_kernel::database::Database,
    ) -> Result<u64, Error> {
        let due: Vec<(Uuid, Uuid)> = order::Entity::find()
            .select_only()
            .column(order::Column::TenantId)
            .column(order::Column::Id)
            .filter(order::Column::Status.eq(OrderStatus::PendingPayment.as_str()))
            .filter(order::Column::PaymentDueAt.lt(crate::service::now()))
            .limit(crate::jobs::BATCH)
            .into_tuple()
            .all(database.read())
            .await?;
        let mut cancelled = 0;
        for (tenant_id, id) in due {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant_id)).await?;
            let transition =
                Transition::new(OrderStatus::Cancelled, Cause::System, Actor::system())
                    .reason("payment_expired");
            match self.transition(&tenant, id, &transition, Some(OrderStatus::PendingPayment)).await
            {
                Ok(Applied::Changed) => cancelled += 1,
                Ok(Applied::Already(_)) => {}
                Err(error) => {
                    tracing::warn!(order_id = %id, code = error.code(), "unpaid order not expired")
                }
            }
        }
        Ok(cancelled)
    }

    /// Chuyển đơn `id` (khoá dòng, một transaction). `only_from`: chỉ khi đơn đang ở trạng thái này
    /// (job hết hạn không huỷ đơn vừa được thanh toán).
    pub(crate) async fn transition(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        transition: &Transition,
        only_from: Option<OrderStatus>,
    ) -> Result<Applied, Error> {
        let check = move |current: &order::Model| -> Result<bool, Error> {
            Ok(only_from.is_none_or(|from| from.as_str() == current.status))
        };
        self.transition_if(tenant, id, transition, &check).await
    }

    /// Chuyển đơn `id` khi `check` (chạy trên dòng đã khoá) trả `true`; `false`: không làm gì,
    /// lỗi: dừng với lỗi đó (chính sách huỷ, `If-Match`…).
    pub(crate) async fn transition_if(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        transition: &Transition,
        check: &(dyn Fn(&order::Model) -> Result<bool, Error> + Send + Sync),
    ) -> Result<Applied, Error> {
        let (database, outbox) = (tenant.database(), &self.outbox);
        database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                let current = lifecycle::lock(&transaction, tenant, id).await?;
                if !check(&current)? {
                    return Ok(Applied::Already(Box::new(current)));
                }
                let reason = transition.reason.clone();
                let applied =
                    lifecycle::apply(&transaction, tenant, outbox, current, transition, |row| {
                        if transition.to == OrderStatus::Cancelled {
                            row.cancel_reason = Set(reason);
                        }
                    })
                    .await?;
                transaction.commit().await?;
                Ok(applied)
            })
            .await
    }

    /// Token xem trạng thái công khai của khoản `payment_id` (màn QR, D-201): `<id>.<HMAC>` bằng khoá
    /// riêng của khách — không lưu, tính lại được khi gửi lại kết quả đặt hàng.
    pub(crate) async fn status_token(
        &self,
        tenant: &TenantContext,
        payment_id: Uuid,
    ) -> Result<String, Error> {
        let pepper = self.secret.derive_for(tenant.id(), "orders.payment_status").await?;
        let pepper: String = pepper.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(format!("{payment_id}.{}", sha256(&format!("{pepper}:{payment_id}"))))
    }

    /// Trạng thái thanh toán công khai theo token của màn QR (D-201); token sống bằng hạn thanh toán.
    pub(crate) async fn public_payment(
        &self,
        tenant: &TenantContext,
        token: &str,
    ) -> Result<(payment::Model, order::Model), Error> {
        let token = token.trim();
        let id = token
            .split_once('.')
            .and_then(|(id, _)| id.parse::<Uuid>().ok())
            .ok_or_else(errors::payment_token_invalid)?;
        if self.status_token(tenant, id).await? != token {
            return Err(errors::payment_token_invalid());
        }
        let row = payment::Entity::find_by_id(id)
            .scoped(tenant)
            .one(tenant.database().read())
            .await?
            .filter(|row| {
                row.status != PENDING || row.expires_at.is_none_or(|at| at > crate::service::now())
            })
            .ok_or_else(errors::payment_token_invalid)?;
        let order = self.order(tenant, row.order_id).await?;
        Ok((row, order))
    }
}

/// Nghe `ledger.payment_succeeded` (chỉ khoản của `orders`).
pub(crate) struct LedgerEvents(pub Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for LedgerEvents {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let payload = &event.payload;
        if payload["source_module"].as_str() != Some("orders") {
            return Ok(());
        }
        let Some(id) = payload["payment_id"].as_str().and_then(|id| id.parse::<Uuid>().ok()) else {
            return Ok(());
        };
        let Ok(amount) = serde_json::from_value::<Money>(payload["amount"].clone()) else {
            tracing::warn!(event_id = %event.id, "ledger.payment_succeeded without an amount; ignored");
            return Ok(());
        };
        self.0.payment_succeeded(&event.tenant, id, amount).await
    }
}

/// Việc người mua cho khoản `row` (đọc từ `action`, không có thì theo phương thức).
pub(crate) fn action_of(row: &payment::Model) -> Value {
    row.action.as_deref().and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_else(|| {
        match Method::parse(&row.method) {
            Method::Cod => json!({"kind": "cod"}),
            _ => json!({"kind": "none"}),
        }
    })
}

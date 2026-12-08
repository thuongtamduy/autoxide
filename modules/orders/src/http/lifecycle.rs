//! Endpoint vòng đời đơn: nhân viên chuyển trạng thái, yêu cầu vận đơn, gửi lại link thanh toán;
//! người mua huỷ đơn của mình.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Headers, Path, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::dto::{OrderResponse, PaymentActionResponse};
use crate::api::OrderStatus;
use crate::service::OrdersService;
use autoxide_kernel::i18n::Language;

/// A status change of an order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = OrdersTransitionRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransitionRequest {
    /// `preparing` (accept the order), `shipping`, `delivered`, `delivery_failed` or `cancelled`.
    to: String,
    /// Why (kept in the order history; shown to the buyer when cancelling).
    #[validate(length(min = 1, max = 200))]
    reason: Option<String>,
}

/// Move an order through its lifecycle.
///
/// Requires `orders.manage` at the order's shop and the `If-Match` header with the order's
/// `ETag`. Only moves of the lifecycle table are allowed; cancelling a paid order refunds it
/// through the payment partner (if the partner is busy, the refunds stay `pending` and are sent again
/// by the server — never refunded twice). An AI agent cannot cancel an order that still holds money (refund it
/// first with `POST /api/v1/orders/{id}/refunds`, which waits for a person's approval).
#[endpoint(
    post,
    path = "/{id}/transitions",
    permission = "orders.manage",
    operation_id = "transition_order",
    params(("id" = Uuid, Path, description = "Id of the order."), ("If-Match" = String, Header, description = "The `ETag` you read.")),
    request_body = TransitionRequest,
    responses(
        (status = 200, description = "The order after the move.", body = Data<OrderResponse>, headers(("ETag" = String, description = "Version of the order."))),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 403, description = "Missing `orders.manage` at the order's shop (code `permission_denied`), cancelling a paid order without `orders.refund` there (code `permission_denied` or `orders.cancel_needs_refund`), or an AI agent tried to cancel an order that still holds money (code `orders.agent_cannot_refund`).", body = Problem),
        (status = 404, description = "No such order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The move is not in the lifecycle table; code `orders.invalid_transition`.", body = Problem),
        (status = 412, description = "The order changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "Unknown status (see `errors`).", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
pub(crate) async fn transition(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<TransitionRequest>,
) -> Result<Tagged<OrderResponse>, Error> {
    principal.may_attempt(&crate::permissions::MANAGE)?;
    let expected = if_match.required()?;
    let to = OrderStatus::parse(&input.to).ok_or_else(|| {
        Error::validation(vec![FieldError::new("to", "invalid", "is not an order status")])
    })?;
    let row = service
        .staff_transition(
            &tenant,
            &principal,
            id,
            crate::actions::StaffMove {
                to,
                reason: input.reason,
                expected,
                refunds: crate::actions::Refunds::Allowed,
            },
        )
        .await?;
    let version = row.updated_at;
    let view = service.order_view(&tenant, row).await?;
    Ok(Tagged { version, data: OrderResponse::new(view)? })
}

/// Cancel one of your orders.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[schema(as = CancelMyOrderRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelRequest {
    #[validate(length(min = 1, max = 200))]
    reason: Option<String>,
}

/// Cancel one of your orders.
///
/// Signed in: an order you placed. Allowed until the status the shop's policy says
/// (`orders.buyer_cancel_until`, by default while the order is not being prepared yet); a paid
/// order is refunded through the payment partner (if the partner is busy, the refund is sent again
/// by the server — never refunded twice).
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/me/orders/{id}/cancel",
    signed_in,
    approval = "agent",
    operation_id = "cancel_my_order",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = CancelRequest,
    responses(
        (status = 200, description = "The cancelled order.", body = Data<OrderResponse>),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 404, description = "No such order of yours; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "Too late to cancel by yourself; code `orders.cancel_not_allowed`.", body = Problem),
    )
)]
pub(crate) async fn cancel_mine(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CancelRequest>,
) -> Result<Data<OrderResponse>, Error> {
    let row = service.buyer_cancel(&tenant, principal.user_id(), id, input.reason).await?;
    let view = service.order_view(&tenant, row).await?;
    Ok(Data { data: OrderResponse::new(view)? })
}

/// A shipment to request.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[schema(as = RequestOrderShipmentRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShipmentRequestBody {
    /// Note for the carrier.
    #[validate(length(min = 1, max = 500))]
    note: Option<String>,
}

/// A shipment requested from the shipping module.
#[derive(Debug, Serialize, Schema)]
#[schema(as = OrdersShipmentRequested)]
pub(crate) struct ShipmentRequestedResponse {
    pub(crate) order_id: Uuid,
    /// Key of the request at the shipping module.
    pub(crate) request_key: String,
    /// Cash to collect on delivery, if any.
    pub(crate) cod_amount: Option<autoxide_kernel::money::Money>,
}

/// Request a shipment for an order.
///
/// Requires `orders.manage` at the order's shop. Accepts the order (`preparing`) when it is
/// `confirmed`, then asks the shipping module for a shipment of the items to deliver (with the
/// cash to collect for cash-on-delivery orders). Sent again while preparing: the same request.
#[endpoint(
    post,
    path = "/{id}/shipments",
    permission = "orders.manage",
    operation_id = "request_order_shipment",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = ShipmentRequestBody,
    responses(
        (status = 202, description = "Requested; the shipment appears at the shipping module.", body = Data<ShipmentRequestedResponse>),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 403, description = "Missing `orders.manage` at the order's shop; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order cannot ship in its status; code `orders.shipment_not_allowed`.", body = Problem),
        (status = 422, description = "The order has nothing to deliver or no delivery address; code `orders.delivery_required`.", body = Problem),
    )
)]
pub(crate) async fn request_shipment(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ShipmentRequestBody>,
) -> Result<autoxide_kernel::response::Accepted<ShipmentRequestedResponse>, Error> {
    let request = service.request_shipment(&tenant, &principal, id, input.note).await?;
    let data = ShipmentRequestedResponse {
        order_id: id,
        request_key: request.request_key,
        cod_amount: request.cod_amount,
    };
    Ok(autoxide_kernel::response::Accepted(data))
}

/// Resend the payment of an order.
///
/// Requires `orders.manage` at the order's shop. For an order waiting for payment before its
/// deadline: the payment actions still valid (starting the payment again when it could not be
/// started at checkout), to send to the buyer. For an order with pre-ordered items paid in part
/// whose balance was asked: the balance payment, opened again when the previous link expired.
#[endpoint(
    post,
    path = "/{id}/payment-link",
    permission = "orders.manage",
    operation_id = "resend_order_payment_link",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The payment actions of the order.", body = Data<Vec<PaymentActionResponse>>),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 403, description = "Missing `orders.manage` at the order's shop; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order is not waiting for payment (`orders.invalid_transition`), its deadline passed (`orders.payment_expired`) or the time to pay the balance passed (`orders.balance_overdue`).", body = Problem),
    )
)]
pub(crate) async fn payment_link(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Data<Vec<PaymentActionResponse>>, Error> {
    let payments = service.payment_link(&tenant, &principal, id).await?;
    payment_actions(&service, &tenant, language, payments).await
}

/// Where to send the buyer back after paying.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[schema(as = OrdersPaymentLinkRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct PaymentLinkRequest {
    /// Where the payment partner sends the buyer back (some partners need it, e.g. MoMo); omitted:
    /// the shop's default. Must be on one of the shop's addresses (a verified domain, or an origin in
    /// `ledger.payments.return_origins`), otherwise 422 `orders.return_url_not_allowed`.
    #[validate(length(min = 1, max = 2000))]
    return_url: Option<String>,
}

async fn payment_actions(
    service: &OrdersService,
    tenant: &TenantContext,
    language: Language,
    payments: Vec<crate::entity::payment::Model>,
) -> Result<Data<Vec<PaymentActionResponse>>, Error> {
    let mut actions = Vec::new();
    for payment in payments {
        let token = service.status_token(tenant, payment.id).await?;
        actions.push(PaymentActionResponse::new(&payment, token, &service.translations, language)?);
    }
    Ok(Data { data: actions })
}

/// Start the payment of a guest order again.
///
/// Public with the `Order-Token` header. When the payment could not be started at checkout
/// (`payment_actions[].kind = none`, see its `error`) or its link expired: for an order waiting for
/// payment before its deadline, starts it again and returns the payment actions; for an order with
/// pre-ordered items whose balance was asked, opens the balance payment again. A payment still
/// valid is returned as is. Sending the same `Idempotency-Key` again returns the payment actions
/// without starting anything. At most 10 times an hour per order.
#[endpoint(
    post,
    path = "/public/orders/{id}/payment-link",
    public,
    operation_id = "restart_guest_order_payment",
    security(()),
    params(
        ("id" = Uuid, Path, description = "Id of the order."),
        ("Order-Token" = String, Header, description = "Access token of the order."),
        ("Idempotency-Key" = Option<String>, Header, description = "Key of this attempt; resend the same key when retrying."),
    ),
    request_body = PaymentLinkRequest,
    responses(
        (status = 200, description = "The payment actions of the order.", body = Data<Vec<PaymentActionResponse>>, headers(("Idempotent-Replayed" = String, description = "`true` when the same `Idempotency-Key` was sent before: the current state; nothing was done again."))),
        (status = 401, description = "Missing, wrong or expired token; code `orders.lookup_token_invalid`.", body = Problem),
        (status = 404, description = "The token opens another order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order is not waiting for payment (`orders.invalid_transition`), its deadline passed (`orders.payment_expired`) or the time to pay the balance passed (`orders.balance_overdue`).", body = Problem),
        (status = 422, description = "The payment partner refused the payment (its code, e.g. `momo.return_url_required`), the payment method is not usable (`orders.payment_method_unavailable`), `return_url` is not one of the shop's addresses (`orders.return_url_not_allowed`) or not an http(s) URL (`orders.return_url_invalid`), the same `Idempotency-Key` with another body (`orders.idempotency_key_reused`), or invalid values (see `errors`).", body = Problem),
        (status = 429, description = "Started again too many times; code `orders.payment_retry_too_many`, see `Retry-After`.", body = Problem),
    )
)]
pub(crate) async fn guest_payment_link(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    language: Language,
    headers: Headers,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<PaymentLinkRequest>,
) -> Result<autoxide_kernel::unstable::http::Replayed<Data<Vec<PaymentActionResponse>>>, Error> {
    let access = super::guests::access(&service, &tenant, &headers).await?;
    let key =
        super::guests::idempotency_key(&headers).unwrap_or_else(|| Uuid::now_v7().to_string());
    let submitted =
        service.guest_payment_link(&tenant, &access, id, input.return_url, &key).await?;
    let (replayed, payments) = super::replay::split(submitted);
    let body = payment_actions(&service, &tenant, language, payments).await?;
    Ok(super::replay::marked(body, replayed))
}

/// Start the payment of your order again.
///
/// Signed in: an order you placed. Same as `POST /public/orders/{id}/payment-link` for a guest
/// order: when the payment could not be started at checkout or its link expired, starts it again
/// and returns the payment actions. Sending the same `Idempotency-Key` again returns the payment
/// actions without starting anything. At most 10 times an hour per order.
#[endpoint(
    post,
    path = "/me/orders/{id}/payment-link",
    signed_in,
    operation_id = "restart_my_order_payment",
    params(
        ("id" = Uuid, Path, description = "Id of the order."),
        ("Idempotency-Key" = Option<String>, Header, description = "Key of this attempt; resend the same key when retrying."),
    ),
    request_body = PaymentLinkRequest,
    responses(
        (status = 200, description = "The payment actions of the order.", body = Data<Vec<PaymentActionResponse>>, headers(("Idempotent-Replayed" = String, description = "`true` when the same `Idempotency-Key` was sent before: the current state; nothing was done again."))),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 404, description = "No such order of yours; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order is not waiting for payment (`orders.invalid_transition`), its deadline passed (`orders.payment_expired`) or the time to pay the balance passed (`orders.balance_overdue`).", body = Problem),
        (status = 422, description = "The payment partner refused the payment (its code, e.g. `momo.return_url_required`), the payment method is not usable (`orders.payment_method_unavailable`), `return_url` is not one of the shop's addresses (`orders.return_url_not_allowed`) or not an http(s) URL (`orders.return_url_invalid`), the same `Idempotency-Key` with another body (`orders.idempotency_key_reused`), or invalid values (see `errors`).", body = Problem),
        (status = 429, description = "Started again too many times; code `orders.payment_retry_too_many`, see `Retry-After`.", body = Problem),
    )
)]
pub(crate) async fn my_payment_link(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    headers: Headers,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<PaymentLinkRequest>,
) -> Result<autoxide_kernel::unstable::http::Replayed<Data<Vec<PaymentActionResponse>>>, Error> {
    let key =
        super::guests::idempotency_key(&headers).unwrap_or_else(|| Uuid::now_v7().to_string());
    let submitted =
        service.my_payment_link(&tenant, principal.user_id(), id, input.return_url, &key).await?;
    let (replayed, payments) = super::replay::split(submitted);
    let body = payment_actions(&service, &tenant, language, payments).await?;
    Ok(super::replay::marked(body, replayed))
}

/// Pay the balance of your order.
///
/// Signed in: for your order with pre-ordered items paid in part, once the balance is asked (the
/// items are ready). Returns the balance payment to follow; a link that expired is opened again
/// while the time to pay lasts. Calling again returns the same payment.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/me/orders/{id}/payments",
    signed_in,
    approval = "agent",
    operation_id = "pay_my_order_balance",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The balance payment.", body = Data<PaymentActionResponse>),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 404, description = "No such order of yours; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "Nothing to pay yet (`orders.balance_not_requested`) or the time to pay passed (`orders.balance_overdue`).", body = Problem),
    )
)]
pub(crate) async fn pay_balance(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Data<PaymentActionResponse>, Error> {
    let payment = service.buyer_reopen_balance(&tenant, principal.user_id(), id).await?;
    let token = service.status_token(&tenant, payment.id).await?;
    Ok(Data { data: PaymentActionResponse::new(&payment, token, &service.translations, language)? })
}

//! Endpoint đặt hàng và đọc đơn: `POST /checkout` (người mua đăng nhập hay vãng lai,
//! `Idempotency-Key` bắt buộc), `GET /public/payments/{token}`, `/me/orders`, và danh sách đơn của
//! nhân viên.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Headers, Params, Path, Query, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_kernel::version::Tagged;

use serde::Deserialize;
use uuid::Uuid;

use super::carts::CART_TOKEN;
use super::dto::{CheckoutResponse, OrderResponse, PaymentActionResponse, PublicPaymentResponse};
use crate::carts::Owner;
use crate::checkout::{CheckoutInput, Contact};
use crate::errors;
use crate::orders_read::OrderFilter;
use crate::service::OrdersService;
use autoxide_kernel::i18n::Language;

/// Contact for the order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = OrdersContactRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContactRequest {
    name: String,
    /// Mobile number; delivery and order lookup use it.
    phone: String,
    email: Option<String>,
    /// Picking up in store: name of someone else who may collect the order.
    proxy_name: Option<String>,
    /// Picking up in store: phone number of that person (both or neither).
    proxy_phone: Option<String>,
}

/// Place the order of a cart.
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = OrdersCheckoutRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckoutRequest {
    cart_id: Uuid,
    /// `quote_token` of the cart you showed the buyer.
    quote_token: String,
    /// `cod`, `bank_transfer` (VietQR to the seller's account) or a method of the payment
    /// partner (`card`, `wallet`…).
    #[validate(length(min = 1, max = 32))]
    payment_method: String,
    contact: ContactRequest,
    #[validate(length(max = 1000))]
    note: Option<String>,
    /// Version of the terms of sale the buyer accepted.
    #[validate(length(min = 1, max = 40))]
    accept_terms_version: Option<String>,
    /// Required `true` when the cart has pre-order items: you showed their terms and expected
    /// dates (`preorder` of each cart line) to the buyer, who agreed.
    accept_preorder_terms: Option<bool>,
    /// Company details for a VAT invoice (`tax_code`, `name`, `address`, `email`, `kind`). With `kind`
    /// `enterprise` (and the shop's `orders.enterprise_buyers` on) the order is taxed for an enterprise: read the cart
    /// with `?buyer_kind=enterprise` to get the matching `quote_token`.
    #[schema(value_type = Option<crate::http::invoices::InvoiceRequestBody>)]
    invoice_request: Option<serde_json::Value>,
    /// Where the payment partner sends the buyer back: an `https://` address on one of the shop's
    /// verified domains, or on an origin listed in `ledger.payments.return_origins`. Any other address is
    /// refused before anything is ordered: 422 `orders.return_url_not_allowed` (list its origin in
    /// `ledger.payments.return_origins`) or `orders.return_url_invalid` (not an http(s) URL).
    #[validate(length(min = 1, max = 2000))]
    return_url: Option<String>,
    /// Values of the shop's buyer fields (custom fields of `orders.order` with visibility
    /// `buyer_input`, e.g. a preferred delivery time), by key.
    #[schema(value_type = Option<Object>)]
    custom_fields: Option<serde_json::Map<String, serde_json::Value>>,
    /// With `payment_method: installment`: the licensed partner and the number of months.
    installment: Option<InstallmentRequest>,
    /// Pay part (or all) of the order with points, a gift card or store credit, in this order;
    /// `payment_method` pays the rest. Each kind at most once.
    #[serde(default)]
    tenders: Vec<TenderInput>,
}

/// A way to pay from value kept by the shop.
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = OrdersTenderInput)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenderInput {
    /// `points` (customers module); `gift_card`, `store_credit` when the shop enabled them.
    #[schema(example = "points")]
    kind: String,
    /// Data of the kind, e.g. `{"points": 500}`.
    #[schema(value_type = Object)]
    input: serde_json::Value,
}

/// Pay in instalments through a licensed partner (the partner pays the shop in full).
#[derive(Debug, Deserialize, Validate, Schema)]
#[schema(as = OrdersInstallmentRequest)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstallmentRequest {
    /// Code of the instalment partner (a payment connector).
    #[schema(example = "fundiin")]
    partner: String,
    /// 3, 6, 9, 12, 18 or 24.
    #[schema(example = 6)]
    months: i32,
}

/// Place an order from a cart.
///
/// Public: signed-in buyer, or guest with the `Cart-Token` header. The `Idempotency-Key` header is
/// required: sending the same key again returns the same order (200), even days later. Prices are
/// computed again; when they differ from `quote_token` nothing is ordered (`orders.quote_changed`).
/// Stock and promotion uses are held until the payment deadline; `payment_actions` say what the
/// buyer does next (go to the payment partner, scan a QR code, pay on delivery).
#[endpoint(
    post,
    path = "/checkout",
    public,
    operation_id = "orders_checkout",
    security((), ("bearer" = [])),
    params(
        ("Idempotency-Key" = String, Header, description = "Unique key of this checkout attempt."),
        ("Cart-Token" = Option<String>, Header, description = "Token of a guest cart."),
    ),
    request_body = CheckoutRequest,
    responses(
        (status = 201, description = "Ordered.", body = Data<CheckoutResponse>),
        (status = 200, description = "Same `Idempotency-Key` as an earlier checkout: its result.", body = Data<CheckoutResponse>, headers(("Idempotent-Replayed" = String, description = "`true`: the orders of the earlier checkout with this key, as they are now; nothing was ordered again."))),
        (status = 401, description = "Guest cart without the right `Cart-Token`; code `orders.cart_token_invalid`.", body = Problem),
        (status = 404, description = "No such cart; code `orders.cart_not_found`.", body = Problem),
        (status = 409, description = "Prices changed (`orders.quote_changed`) or the quote expired (`orders.quote_expired`), not enough stock (`orders.out_of_stock`), a promotion ran out (`orders.promotion_unavailable`), the cart was already ordered (`orders.cart_closed`), or the same key is still being processed (`orders.checkout_in_progress`) or failed (`orders.checkout_failed`), or a tender cannot pay (e.g. `customers.insufficient_points`).", body = Problem),
        (status = 422, description = "Empty cart (`orders.cart_empty`), delivery missing (`orders.delivery_required`), payment method not usable (`orders.payment_method_unavailable`), `return_url` not one of the shop's addresses (`orders.return_url_not_allowed`) or not an http(s) URL (`orders.return_url_invalid`), a product not on sale (`orders.variant_unavailable`), a tender not accepted (`orders.tender_unavailable`), the store's pre-order advance terms are in another currency than the order (`orders.advance_currency_mismatch`), the key reused for another cart (`orders.idempotency_key_reused`), or invalid values (see `errors`).", body = Problem),
        (status = 428, description = "The `Idempotency-Key` header is missing; code `orders.idempotency_key_required`.", body = Problem),
    )
)]
pub(crate) async fn checkout(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    language: Language,
    headers: Headers,
    ValidJson(input): ValidJson<CheckoutRequest>,
) -> Result<
    autoxide_kernel::unstable::http::Replayed<autoxide_kernel::response::Saved<CheckoutResponse>>,
    Error,
> {
    let key = headers
        .get("idempotency-key")
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(errors::idempotency_key_required)?
        .to_owned();
    let token = headers.get(CART_TOKEN);
    let owner = Owner::of(principal.as_ref(), token).ok_or_else(errors::cart_token_invalid)?;
    let request = CheckoutInput {
        cart_id: input.cart_id,
        quote_token: input.quote_token,
        payment_method: input.payment_method,
        contact: Contact {
            name: input.contact.name,
            phone: input.contact.phone,
            email: input.contact.email,
            proxy_name: input.contact.proxy_name,
            proxy_phone: input.contact.proxy_phone,
        },
        note: input.note,
        accept_terms_version: input.accept_terms_version,
        accept_preorder_terms: input.accept_preorder_terms.unwrap_or(false),
        invoice_request: input.invoice_request,
        return_url: input.return_url,
        custom_fields: input.custom_fields,
        installment: input.installment.map(|plan| crate::checkout::Installment {
            partner: plan.partner,
            months: plan.months,
        }),
        tenders: input
            .tenders
            .into_iter()
            .map(|tender| crate::tenders::TenderRequest { kind: tender.kind, input: tender.input })
            .collect(),
    };
    let placed = service.checkout(&tenant, &owner, &key, request).await?;
    let (created, placed) = match placed {
        Submitted::Created(placed) => (true, placed),
        Submitted::Replayed(placed) => (false, placed),
    };
    let mut orders = Vec::new();
    let mut actions = Vec::new();
    for id in &placed.order_ids {
        let view = service.order_view(&tenant, service.order(&tenant, *id).await?).await?;
        for payment in &view.payments {
            let status_token = service.status_token(&tenant, payment.id).await?;
            actions.push(PaymentActionResponse::new(
                payment,
                status_token,
                &service.translations,
                language,
            )?);
        }
        orders.push(OrderResponse::new(view)?);
    }
    let body = CheckoutResponse { orders, payment_actions: actions };
    // Lần đầu: 201 + `Location`; gửi lại: 200, có `Idempotent-Replayed: true`.
    Ok(if created {
        let location = format!("/orders/me/orders/{}", placed.order_ids[0]);
        super::replay::marked(
            autoxide_kernel::response::Saved::Created(Created::new(location, body)),
            false,
        )
    } else {
        super::replay::marked(autoxide_kernel::response::Saved::Existing(body), true)
    })
}

/// Status of a payment, for the QR code screen.
///
/// Public, with the `status_token` of a payment action; works until the payment deadline (and
/// after the payment succeeded). Poll it while the buyer pays.
#[endpoint(
    get,
    path = "/public/payments/{token}",
    public,
    operation_id = "get_orders_public_payment",
    security(()),
    params(("token" = String, Path, description = "`status_token` of the payment action.")),
    responses(
        (status = 200, description = "The payment status.", body = Data<PublicPaymentResponse>),
        (status = 404, description = "Unknown or expired token; code `orders.payment_token_invalid`.", body = Problem),
    )
)]
pub(crate) async fn public_payment(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    Path(token): Path<String>,
) -> Result<Data<PublicPaymentResponse>, Error> {
    let (payment, order) = service.public_payment(&tenant, &token).await?;
    Ok(Data { data: PublicPaymentResponse::new(&payment, &order)? })
}

/// Your orders.
///
/// Signed in: orders you placed with your account, newest first by default.
#[endpoint(
    get,
    path = "/me/orders",
    signed_in,
    operation_id = "list_my_orders",
    params(PageQuery),
    responses(
        (status = 200, description = "A page of your orders (lines omitted).", body = Page<OrderResponse>),
        (status = 400, description = "Bad cursor or limit.", body = Problem),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
    )
)]
pub(crate) async fn my_orders(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<OrderResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    let found = service.my_orders(&tenant, principal.user_id(), &page).await?;
    let pagination = found.pagination;
    let data = found.data.into_iter().map(OrderResponse::summary).collect::<Result<_, _>>()?;
    Ok(Page { data, pagination })
}

/// One of your orders.
///
/// Signed in: an order you placed with your account, with lines and payments.
#[endpoint(
    get,
    path = "/me/orders/{id}",
    signed_in,
    operation_id = "get_my_order",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order.", body = Data<OrderResponse>),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 404, description = "No such order of yours; code `orders.order_not_found`.", body = Problem),
    )
)]
pub(crate) async fn my_order(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<OrderResponse>, Error> {
    let view = service.my_order(&tenant, principal.user_id(), id).await?;
    Ok(Data { data: OrderResponse::for_buyer(view)? })
}

/// Filter of the staff order list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct OrderListQuery {
    /// `pending_payment`, `confirmed`, `preparing`, `shipping`, `delivered`, `delivery_failed`,
    /// `completed`, `cancelled`.
    status: Option<String>,
    /// `unpaid`, `cod_pending`, `paid`…
    payment_status: Option<String>,
    /// Only orders of this shop.
    org_id: Option<Uuid>,
    /// `web`, `pos` or a channel code.
    channel: Option<String>,
    /// The order number.
    number: Option<String>,
    /// Only orders collected at this shop.
    pickup_org_id: Option<Uuid>,
    /// Only orders collected in store in this state: `ready`, `picked_up` or `expired`.
    pickup_status: Option<String>,
}

/// List orders.
///
/// Requires `orders.read` (orders of shops in your scope).
#[endpoint(
    get,
    path = "/",
    permission = "orders.read",
    operation_id = "list_orders",
    params(OrderListQuery, PageQuery),
    responses(
        (status = 200, description = "A page of orders (lines omitted), newest first by default.", body = Page<OrderResponse>),
        (status = 400, description = "Bad cursor or limit.", body = Problem),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 403, description = "Missing `orders.read`; code `permission_denied`.", body = Problem),
    )
)]
pub(crate) async fn list_orders(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<OrderListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<OrderResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422 (luật `permission-first` của xtask).
    principal.may_attempt(&crate::permissions::READ)?;
    let filter = OrderFilter {
        status: query.status,
        payment_status: query.payment_status,
        org_id: query.org_id,
        channel: query.channel,
        number: query.number,
        pickup_org_id: query.pickup_org_id,
        pickup_status: query.pickup_status,
    };
    let page = PageRequest::try_from(page)?;
    let found = service.list_orders(&tenant, &principal, &filter, &page).await?;
    let pagination = found.pagination;
    let data = found.data.into_iter().map(OrderResponse::summary).collect::<Result<_, _>>()?;
    Ok(Page { data, pagination })
}

/// Read an order.
///
/// Requires `orders.read` at the order's shop.
#[endpoint(
    get,
    path = "/{id}",
    permission = "orders.read",
    operation_id = "get_order",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order with lines and payments.", body = Data<OrderResponse>, headers(("ETag" = String, description = "Version of the order, for `If-Match`."))),
        (status = 401, description = "Not signed in; code `unauthenticated`.", body = Problem),
        (status = 403, description = "Missing `orders.read` at the order's shop; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such order; code `orders.order_not_found`.", body = Problem),
    )
)]
pub(crate) async fn get_order(
    State(service): State<Arc<OrdersService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<OrderResponse>, Error> {
    let view = service.staff_order(&tenant, &principal, id).await?;
    let version = view.order.updated_at;
    Ok(Tagged { version, data: OrderResponse::new(view)? })
}

//! Đặt hàng (mục 3 của bước 45): một chuỗi giữ chỗ có hạn theo `order_id` — đặc tả 45 "Luồng đặt hàng".
//!
//! - Bước 1: `(chủ, Idempotency-Key)` đã có → trả kết quả cũ (khác nội dung → 422).
//! - Bước 2: báo giá lại ở máy chủ; lệch `quote_token` → `orders.quote_changed`.
//! - Bước 3: ghi `orders_checkouts` (`reserving`) — transaction ngắn.
//! - Bước 4–5: giữ tồn (`inventory`) và lượt khuyến mại (`promotions`) NGOÀI transaction; hỏng thì
//!   trả mọi chỗ đã giữ, lượt đặt `failed`.
//! - Bước 7: MỘT transaction — số đơn (`numbering`) → đơn + dòng + thuế + khoản thanh toán + lịch sử
//!   + event, lượt đặt `placed`, giỏ `converted`. Không gọi mạng bên trong (giữ khoá dãy số ngắn).
//! - Bước 8: ngoài transaction, tạo lượt thu ở `ledger` (cổng / VietQR); COD xác nhận ngay ở bước 7.
//!
//! Lượt đặt treo ở `reserving` (máy chết giữa 4 và 7) được job `orders.recover_checkouts` trả chỗ.

use autoxide_inventory::api::{ReleaseReason, ReserveLine, ReserveRequest};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::numbering;
use autoxide_kernel::unstable::reference::{self, Submitted};
use autoxide_promotions::api::ReserveRequest as PromotionHold;
use autoxide_tax::api::BuyerKind;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::api::{FundsFlow, OrderStatus};
use crate::carts::{self, CONVERTED, Owner, ShipTo};
use crate::entity::cart::Model as Cart;
use crate::entity::cart_line::Model as CartLine;
use crate::entity::checkout::Model as Checkout;
use crate::entity::line::Model as Line;
use crate::entity::line_tax::Model as LineTax;
use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::errors;
use crate::invoicing::InvoiceRequest;
use crate::lifecycle::{self, Cause, Transition};
use crate::payments::{self, Method};
use crate::pricing::{self, Quote, QuotedLine};
use crate::service::OrdersService;

pub(crate) const RESERVING: &str = "reserving";
pub(crate) const PLACED: &str = "placed";
pub(crate) const FAILED: &str = "failed";

/// Người nhận / liên hệ của đơn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Contact {
    pub name: String,
    pub phone: String,
    pub email: Option<String>,
    /// Người nhận hộ khi nhận tại cửa hàng: tên và số điện thoại, đối chiếu lúc giao.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_phone: Option<String>,
}

/// Số điện thoại hợp lệ: 8–15 chữ số, có thể bắt đầu bằng `+`.
pub(crate) fn phone_valid(phone: &str) -> bool {
    let digits = phone.trim().trim_start_matches('+');
    (8..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Đầu vào của `POST /checkout`.
#[derive(Debug, Clone)]
pub(crate) struct CheckoutInput {
    pub cart_id: Uuid,
    pub quote_token: String,
    pub payment_method: String,
    pub contact: Contact,
    pub note: Option<String>,
    pub accept_terms_version: Option<String>,
    /// Người mua đồng ý điều kiện đặt trước (bắt buộc khi giỏ có hàng đặt trước).
    pub accept_preorder_terms: bool,
    pub invoice_request: Option<serde_json::Value>,
    pub return_url: Option<String>,
    /// Ô người mua nhập (trường tự định nghĩa mức `buyer_input` của `orders.order`).
    pub custom_fields: Option<serde_json::Map<String, serde_json::Value>>,
    /// Trả góp qua đối tác: đối tác và số kỳ (chỉ với `payment_method = installment`).
    pub installment: Option<Installment>,
    /// Trả một phần bằng điểm / thẻ quà tặng / số dư (bước 47), giữ theo thứ tự gửi.
    pub tenders: Vec<crate::tenders::TenderRequest>,
}

/// Trả góp qua đối tác có giấy phép (bước 36): `orders` không cho vay, không giữ tiền —
/// đối tác trả đủ cho người bán, người mua trả góp cho đối tác.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Installment {
    /// Mã bộ nối đối tác trả góp (cổng thanh toán của `ledger`).
    pub partner: String,
    /// Số kỳ.
    pub months: i32,
}

/// Loại bản ghi của sổ đối tượng cho trường tự định nghĩa của đơn (bước 51 P19).
pub(crate) const ORDER_TARGET: &str = "orders.order";

/// Số kỳ trả góp nhận được.
pub(crate) const INSTALLMENT_MONTHS: [i32; 6] = [3, 6, 9, 12, 18, 24];

/// Kết quả đặt hàng: các đơn đã tạo (một người bán: một đơn).
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    pub order_ids: Vec<Uuid>,
}

/// Chỗ đã giữ của một lượt đặt.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Holds {
    pub inventory: bool,
    pub promotions: bool,
    /// Tender đã giữ (điểm, thẻ quà tặng…) — bước 47.
    #[serde(default)]
    pub tenders: Vec<crate::tenders::HeldTender>,
}

impl Holds {
    /// Tiền đã giữ bằng tender.
    pub(crate) fn tendered_minor(&self) -> i64 {
        self.tenders.iter().map(|part| part.amount_minor).sum()
    }
}

fn owner_key(owner: &Owner, cart_id: Uuid) -> String {
    match owner {
        Owner::Buyer(user) => format!("user:{user}"),
        Owner::Guest(_) => format!("cart:{cart_id}"),
    }
}

fn check_contact(contact: &Contact, problems: &mut Vec<FieldError>) {
    if !(1..=200).contains(&contact.name.trim().chars().count()) {
        problems.push(FieldError::new(
            "contact.name",
            "length",
            "must be 1 to 200 characters long",
        ));
    }
    if !phone_valid(&contact.phone) {
        problems.push(FieldError::new(
            "contact.phone",
            "format",
            "must be a phone number: 8 to 15 digits, optionally starting with `+`",
        ));
    }
    match (&contact.proxy_name, &contact.proxy_phone) {
        (None, None) => {}
        (Some(name), Some(phone)) => {
            if !(1..=200).contains(&name.trim().chars().count()) {
                problems.push(FieldError::new(
                    "contact.proxy_name",
                    "length",
                    "must be 1 to 200 characters long",
                ));
            }
            if !phone_valid(phone) {
                problems.push(FieldError::new(
                    "contact.proxy_phone",
                    "format",
                    "must be a phone number: 8 to 15 digits, optionally starting with `+`",
                ));
            }
        }
        _ => problems.push(FieldError::new(
            "contact.proxy_name",
            "required",
            "give both `proxy_name` and `proxy_phone` of the person collecting, or neither",
        )),
    }
    // Email liên hệ có thể lên hoá đơn (`buyer_of` lấy nó khi thiếu email xuất hoá đơn): cùng luật với `invoices`.
    if let Some(email) = contact.email.as_deref() {
        crate::invoice_request::check_email(email, "contact.email", problems);
    }
}

impl OrdersService {
    /// Đặt hàng từ giỏ `input.cart_id` của `owner`, chống trùng theo `reference` (`Idempotency-Key`).
    pub(crate) async fn checkout(
        &self,
        tenant: &TenantContext,
        owner: &Owner,
        reference: &str,
        input: CheckoutInput,
    ) -> Result<Submitted<Placed>, Error> {
        let reference = reference.trim();
        if reference.is_empty() || reference.len() > 200 {
            return Err(errors::idempotency_key_required());
        }
        let key = owner_key(owner, input.cart_id);
        let fingerprint = reference::fingerprint(&json!({
            "cart_id": input.cart_id, "quote": pricing::token_fingerprint(&input.quote_token),
            "payment_method": input.payment_method, "contact": input.contact, "note": input.note,
            "custom_fields": input.custom_fields, "installment": input.installment,
            "tenders": input.tenders, "invoice_request": input.invoice_request,
        }))?;
        if let Some(existing) = self.find_checkout(tenant, &key, reference).await? {
            return self.replay(existing, &fingerprint, reference);
        }

        // 2. Báo giá lại ở máy chủ, kiểm đầu vào (gom lỗi một lần).
        let row = self.owned_cart(tenant, input.cart_id, owner).await?;
        if row.status == carts::MERGED || row.status == CONVERTED {
            // Cùng khoá gửi song song: bên kia vừa đặt xong giỏ này — trả kết quả của nó.
            if let Some(existing) = self.find_checkout(tenant, &key, reference).await? {
                return self.replay(existing, &fingerprint, reference);
            }
            return Err(errors::cart_closed());
        }
        let lines = tenant
            .db()
            .read()
            .find::<CartLine>()
            .filter(CartLine::CART_ID.eq(row.id))
            .all()
            .await?;
        if lines.is_empty() {
            return Err(errors::cart_empty());
        }
        let method = Method::parse(&input.payment_method);
        let mut price_input = self.price_input(tenant, &row, owner, &lines).await?;
        price_input.payment_method = Some(input.payment_method.clone());
        // Thông tin xuất hoá đơn đưa lúc đặt quyết loại người mua tính thuế (giỏ phải xem với cùng `?buyer_kind=`).
        // Sai thì loại người mua khác đi, báo giá lệch: không so báo giá, báo lỗi của trường cùng mọi lỗi khác một lần —
        // không phải `orders.quote_changed`. Cố ý: báo giá hết hạn / hàng hết chỉ hiện ở lượt gọi sau khi sửa xong.
        let mut problems = Vec::new();
        let invoice_request = InvoiceRequest::parse(input.invoice_request.as_ref(), &mut problems);
        let request_valid = problems.is_empty();
        let asked =
            invoice_request.as_ref().map_or(BuyerKind::Consumer, InvoiceRequest::buyer_kind);
        price_input.buyer_kind =
            self.taxed_buyer_kind(tenant, OrgId::from_uuid(row.org_id), asked).await?;
        let quote =
            pricing::quote(&self.sources, tenant, &price_input, self.config.quote_ttl_minutes)
                .await?;
        if request_valid {
            let Some((expires, expected)) = pricing::parse_token(&input.quote_token) else {
                return Err(errors::quote_changed());
            };
            if expires < crate::service::now() {
                return Err(errors::quote_expired());
            }
            // Dòng hết hàng / ngừng bán báo trước (rõ hơn "giá đổi").
            if let Some(error) = quote.lines.iter().find_map(pricing::line_error) {
                return Err(error);
            }
            if quote.fingerprint() != expected {
                return Err(errors::quote_changed());
            }
        }
        check_contact(&input.contact, &mut problems);
        if quote.has_preorder() && !input.accept_preorder_terms {
            problems.push(FieldError::new(
                "accept_preorder_terms",
                "required",
                "the cart has pre-order items: show their terms and expected dates, then send `true`",
            ));
        }
        if input.note.as_deref().is_some_and(|note| note.chars().count() > 1000) {
            problems.push(FieldError::new(
                "note",
                "length",
                "must be at most 1000 characters long",
            ));
        }
        match (input.payment_method.as_str(), &input.installment) {
            ("installment", None) => problems.push(FieldError::new(
                "installment",
                "required",
                "is required with the payment method `installment`",
            )),
            ("installment", Some(plan)) => {
                if !(1..=40).contains(&plan.partner.trim().chars().count()) {
                    problems.push(FieldError::new(
                        "installment.partner",
                        "length",
                        "must be 1 to 40 characters",
                    ));
                }
                if !INSTALLMENT_MONTHS.contains(&plan.months) {
                    problems.push(
                        FieldError::new("installment.months", "invalid", "must be one of {values}")
                            .with_param(
                                "values",
                                INSTALLMENT_MONTHS.map(|months| months.to_string()).join(", "),
                            ),
                    );
                }
            }
            (_, Some(_)) => problems.push(FieldError::new(
                "installment",
                "not_allowed",
                "is only for the payment method `installment`",
            )),
            _ => {}
        }
        // Ô người mua nhập: kiểm cùng bộ gom lỗi của lượt đặt.
        let custom_fields = match self
            .custom_fields
            .validate_buyer_input(tenant, ORDER_TARGET, input.custom_fields.as_ref())
            .await
        {
            Ok(values) => (!values.is_empty())
                .then(|| serde_json::to_string(&values).map_err(Error::internal))
                .transpose()?,
            Err(error) if !error.fields().is_empty() => {
                problems.extend(error.fields().iter().cloned());
                None
            }
            Err(error) => return Err(error),
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Bản chụp nơi giao: địa chỉ thật (kể cả địa chỉ lấy từ sổ của người mua) và người nhận —
        // đơn không phụ thuộc sổ địa chỉ đổi sau này.
        let chosen: Option<ShipTo> =
            row.ship_to.as_deref().and_then(|raw| serde_json::from_str(raw).ok());
        let ship_to = price_input.destination.clone().map(|address| ShipTo {
            address_id: chosen.as_ref().and_then(|chosen| chosen.address_id),
            recipient_name: Some(
                chosen
                    .as_ref()
                    .and_then(|chosen| chosen.recipient_name.clone())
                    .unwrap_or_else(|| input.contact.name.clone()),
            ),
            phone: Some(
                chosen
                    .as_ref()
                    .and_then(|chosen| chosen.phone.clone())
                    .unwrap_or_else(|| input.contact.phone.clone()),
            ),
            address: Some(address),
        });
        if quote.requires_shipping
            && (quote.shipping.is_none() || price_input.destination.is_none())
        {
            return Err(errors::delivery_required());
        }
        if method == Method::Cod && !quote.requires_shipping {
            return Err(errors::payment_method_unavailable(&input.payment_method));
        }
        if method == Method::Cod
            && !self.policy(tenant, OrgId::from_uuid(row.org_id)).await?.cod_enabled
        {
            return Err(errors::cod_not_allowed());
        }
        // Chống bom hàng: người mua bị chặn hay rủi ro cao theo quy tắc → phải trả trước.
        if method == Method::Cod {
            self.check_cod_risk(
                tenant,
                OrgId::from_uuid(row.org_id),
                &input.contact.phone,
                quote.total,
            )
            .await?;
        }
        if method != Method::Cod && self.ledger.is_none() {
            return Err(errors::payment_method_unavailable(&input.payment_method));
        }
        // `return_url` sai hay không thuộc cửa hàng: từ chối ngay (4xx) — trước khi ghi lượt đặt, giữ chỗ và
        // tạo đơn, để người gọi sửa rồi gửi lại cùng khoá mà không để lại đơn kẹt không có lượt thu.
        if method == Method::Gateway
            && let Some(url) = input.return_url.as_deref()
        {
            self.check_return_url(tenant, url).await?;
        }
        // Trả trước một phần cho hàng đặt trước: chỉ khi trả online (COD thu khi giao). Tính trước
        // khi ghi lượt đặt và giữ chỗ: điều khoản lỗi (vd `orders.advance_currency_mismatch`) không để
        // lại chỗ giữ nào.
        let advance = if method == Method::Cod {
            None
        } else {
            self.plan_for(tenant, OrgId::from_uuid(row.org_id), &quote).await?
        };

        // 3. Lượt đặt `reserving`.
        let order_id = Uuid::now_v7();
        let now = crate::service::now();
        let started = Checkout {
            id: order_id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_key: key.clone(),
            reference: reference.to_owned(),
            fingerprint: fingerprint.clone(),
            cart_id: row.id,
            state: RESERVING.to_owned(),
            failure_code: None,
            holds: "{}".to_owned(),
            created_at: now,
            updated_at: now,
        };
        // Transaction ghi ngắn (trước đây một câu tự commit).
        let inserted = async {
            let transaction = tenant.db().begin_write().await?;
            transaction.insert(started).exec().await?;
            transaction.commit().await
        }
        .await;
        if let Err(error) = inserted {
            // Cùng khoá gửi song song: bên kia đã ghi trước.
            return match self.find_checkout(tenant, &key, reference).await? {
                Some(existing) => self.replay(existing, &fingerprint, reference),
                None => Err(error),
            };
        }

        // Khoá liên hệ tính trước khi giữ chỗ: lỗi ở đây không để lại chỗ giữ nào.
        let buyer_key = match self.buyer_key(tenant, &input.contact.phone).await {
            Ok(key) => key,
            Err(error) => {
                self.fail_checkout(tenant, order_id, error.code()).await?;
                return Err(error);
            }
        };

        // Số liên hệ của lượt đặt cũng là một khoá người mua cho hạn mức khuyến mãi (không đổi
        // kết quả tính giảm, chỉ thêm bộ đếm): vãng lai và người bỏ đăng nhập vẫn bị đếm.
        if let Some(key) = &buyer_key {
            let key = format!("phone:{key}");
            if !price_input.buyer_keys.contains(&key) {
                price_input.buyer_keys.push(key);
            }
        }

        // 4–5. Giữ chỗ ngoài transaction.
        let org = OrgId::from_uuid(row.org_id);
        let hold_until = now + Duration::from_mins(self.config.hold_minutes);
        let mut holds = Holds::default();
        let held = self
            .hold_all(tenant, order_id, org, None, &quote, &price_input, hold_until, &mut holds)
            .await;
        let buyer = match owner {
            Owner::Buyer(user) => Some(*user),
            Owner::Guest(_) => None,
        };
        let held = match held {
            Ok(()) => {
                self.hold_tenders(
                    tenant,
                    order_id,
                    buyer,
                    &input.tenders,
                    quote.total,
                    hold_until,
                    &mut holds.tenders,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = held {
            self.release_holds(tenant, order_id, &holds, ReleaseReason::CheckoutAborted).await;
            self.fail_checkout(tenant, order_id, error.code()).await?;
            return Err(error);
        }

        // 7. Tạo đơn trong một transaction.
        let funds_flow = match &self.ledger {
            Some(ledger) => payments::funds_flow(ledger.flow_settings(tenant, org).await?.mode),
            None => FundsFlow::SelfCollect,
        };
        let draft = Draft {
            order_id,
            org,
            buyer: match owner {
                Owner::Buyer(user) => Some(*user),
                Owner::Guest(_) => None,
            },
            cart: row.clone(),
            ship_to,
            quote: &quote,
            input: &input,
            method,
            funds_flow,
            holds: &holds,
            due: now
                + Duration::from_mins(self.config.hold_minutes - self.config.hold_grace_minutes),
            buyer_key,
            custom_fields,
            advance,
        };
        if let Err(error) = self.create_order(tenant, &draft).await {
            self.release_holds(tenant, order_id, &holds, ReleaseReason::CheckoutAborted).await;
            self.fail_checkout(tenant, order_id, error.code()).await?;
            return Err(error);
        }

        // 8. Lượt thu ở đối tác (ngoài transaction). Đối tác lỗi: đơn vẫn chờ thanh toán, lý do ghi ở
        // `payment_actions[].error`; người mua mở lại bằng `POST /public/orders/{id}/payment-link`
        // (token xem đơn) hay `POST /me/orders/{id}/payment-link`, nhân viên bằng
        // `POST /{id}/payment-link`; hết hạn thì job huỷ. Trả đủ bằng tender: không còn gì để thu.
        if method != Method::Cod
            && holds.tendered_minor() < quote.total.minor()
            && let Err(error) = self.start_payment(tenant, order_id, input.return_url.clone()).await
        {
            tracing::warn!(order_id = %order_id, code = error.code(), "payment could not be started at checkout");
        }
        Ok(Submitted::Created(Placed { order_ids: vec![order_id] }))
    }

    async fn find_checkout(
        &self,
        tenant: &TenantContext,
        key: &str,
        reference: &str,
    ) -> Result<Option<Checkout>, Error> {
        // Đọc trên kết nối ghi (thấy ngay lượt đặt song song vừa commit): transaction ngắn chỉ đọc rồi bỏ.
        let transaction = tenant.db().begin_write().await?;
        let found = transaction
            .find::<Checkout>()
            .filter(Checkout::OWNER_KEY.eq(key.to_owned()))
            .filter(Checkout::REFERENCE.eq(reference.to_owned()))
            .one()
            .await?;
        transaction.rollback().await?;
        Ok(found)
    }

    fn replay(
        &self,
        existing: Checkout,
        fingerprint: &str,
        reference: &str,
    ) -> Result<Submitted<Placed>, Error> {
        if existing.fingerprint != fingerprint {
            return Err(errors::checkout_key_reused(reference));
        }
        match existing.state.as_str() {
            PLACED => Ok(Submitted::Replayed(Placed { order_ids: vec![existing.id] })),
            FAILED => Err(errors::checkout_failed(existing.failure_code.as_deref().unwrap_or(""))),
            _ => Err(errors::checkout_in_progress()),
        }
    }

    /// Giữ tồn rồi lượt khuyến mại; ghi lại chỗ đã giữ vào `holds` để trả khi hỏng.
    /// `fixed`: chỉ lấy hàng từ kho này (bán tại quầy: kho của cửa hàng).
    #[expect(clippy::too_many_arguments, reason = "một lượt giữ cần chừng đó dữ liệu")]
    pub(crate) async fn hold_all(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        org: OrgId,
        fixed: Option<OrgId>,
        quote: &Quote,
        input: &pricing::PriceInput,
        until: Timestamp,
        holds: &mut Holds,
    ) -> Result<(), Error> {
        let tracked: Vec<ReserveLine> = quote
            .lines
            .iter()
            .filter(|line| line.variant.as_ref().is_some_and(|variant| variant.track_inventory))
            .map(|line| ReserveLine::new(line.key.clone(), line.variant_id, line.quantity))
            .collect();
        if let Some(inventory) = &self.sources.inventory
            && !tracked.is_empty()
        {
            let mut request = ReserveRequest::new(order_id, org, until, tracked);
            request.fixed_org_id = fixed;
            if let Some(destination) = &input.destination {
                request = request.ship_to(destination.province_code.clone());
            }
            holds.inventory = true;
            inventory.reserve(tenant, &request).await.map_err(|error| stock_error(error, quote))?;
        }
        if let (Some(promotions), Some(evaluation)) = (&self.sources.promotions, &quote.evaluation)
            && (!evaluation.applied.is_empty() || !input.codes.is_empty())
        {
            let cart = pricing::promotion_cart_of(input, quote);
            let request =
                PromotionHold::new(order_id, cart, until).expecting(&evaluation.fingerprint);
            holds.promotions = true;
            promotions.reserve(tenant, &request).await.map_err(promotion_error)?;
        }
        Ok(())
    }

    /// Trả mọi chỗ đã giữ của lượt đặt hỏng (gọi trực tiếp; lỗi chỉ ghi log — job hết hạn của bên
    /// giữ chỗ là lưới an toàn cuối).
    pub(crate) async fn release_holds(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        holds: &Holds,
        reason: ReleaseReason,
    ) {
        if holds.inventory
            && let Some(inventory) = &self.sources.inventory
            && let Err(error) = inventory.release(tenant, order_id, reason).await
        {
            tracing::warn!(order_id = %order_id, code = error.code(), "stock hold not released");
        }
        if holds.promotions
            && let Some(promotions) = &self.sources.promotions
            && let Err(error) = promotions.release(tenant, order_id).await
        {
            tracing::warn!(order_id = %order_id, code = error.code(), "promotion hold not released");
        }
        self.release_tenders(tenant, order_id, &holds.tenders).await;
    }

    pub(crate) async fn fail_checkout(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Checkout>()
            .set(Checkout::STATE, FAILED.to_owned())
            .set(Checkout::FAILURE_CODE, Some(code.to_owned()))
            .set(Checkout::UPDATED_AT, crate::service::now())
            .filter(Checkout::ID.eq(id))
            .filter(Checkout::STATE.eq(RESERVING.to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Bước 7: một transaction ghi đơn, dòng, thuế, khoản thanh toán, lịch sử, event.
    async fn create_order(&self, tenant: &TenantContext, draft: &Draft<'_>) -> Result<(), Error> {
        let db = tenant.db();
        let outbox = &self.outbox;
        // Năm của số đơn theo ngày của người bán (#575 N4): tính trước transaction ghi, cùng thời điểm.
        let placed = crate::service::now();
        let year = self.local_year(tenant, draft.org, placed).await?;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let now = placed;
            // Đóng giỏ TRƯỚC, có điều kiện giỏ còn mở: hai lần đặt khác
            // `Idempotency-Key` trên cùng giỏ từng cùng qua bước kiểm (ngoài transaction) và ra
            // hai đơn (cả hai DB). Bên sau không đổi được dòng giỏ → huỷ cả transaction.
            let closed = transaction
                .update::<Cart>()
                .set(Cart::STATUS, CONVERTED.to_owned())
                .set(Cart::ACTIVE_BUYER_KEY, None)
                .set(Cart::UPDATED_AT, now)
                .filter(Cart::ID.eq(draft.cart.id))
                .filter(!Cart::STATUS.is_in([carts::MERGED.to_owned(), CONVERTED.to_owned()]))
                .exec()
                .await?;
            if closed == 0 {
                return Err(errors::cart_closed());
            }
            let sequence =
                numbering::next(&transaction, tenant.id(), &format!("orders.order:{year}")).await?;
            let number = format!("{year}-{sequence:06}");
            insert_lines(&transaction, draft.lines(tenant)?).await?;
            let tendered = draft.holds.tendered_minor();
            // Tổng 0 đồng (quà miễn phí, mã giảm 100%) cũng là "đã đủ": không còn gì để thu, không để đơn chờ một
            // lượt thu 0 đồng rồi bị job huỷ vì quá hạn thanh toán.
            let paid_by_tenders = tendered >= draft.quote.total.minor();
            let (status, payment_status) = if draft.method == Method::Cod {
                (OrderStatus::Confirmed, payments::COD_PENDING)
            } else if paid_by_tenders {
                (OrderStatus::Confirmed, payments::PAID)
            } else if tendered > 0 {
                (OrderStatus::PendingPayment, payments::PARTIALLY_PAID)
            } else {
                (OrderStatus::PendingPayment, payments::UNPAID)
            };
            let transition = Transition::new(
                status,
                if draft.buyer.is_some() { Cause::Buyer } else { Cause::System },
                draft.buyer.map_or_else(Actor::public, Actor::user),
            );
            let mut row = draft.order_row(tenant, number, payment_status)?;
            row.paid_minor = tendered;
            // Khoản trả bằng tender ghi TRƯỚC khi tạo đơn: event `orders.order_placed` tính
            // `goods_paid` đã trừ phần này.
            for part in draft.holds.tenders.iter().filter(|part| part.amount_minor > 0) {
                let paid = crate::tenders::payment_row(
                    tenant,
                    draft.order_id,
                    draft.quote.total.currency().code(),
                    part,
                    now,
                );
                transaction.insert(paid).exec().await?;
            }
            let created = lifecycle::create(&transaction, tenant, outbox, row, &transition).await?;
            if !paid_by_tenders || draft.method == Method::Cod {
                transaction.insert(draft.payment_row(tenant, &created, tendered)).exec().await?;
            }
            if let Some(planned) = &draft.advance {
                transaction
                    .insert(crate::advance_flow::plan_row(tenant, created.id, planned)?)
                    .exec()
                    .await?;
            }
            transaction
                .update::<Checkout>()
                .set(Checkout::STATE, PLACED.to_owned())
                .set(Checkout::HOLDS, serde_json::to_string(draft.holds).map_err(Error::internal)?)
                .set(Checkout::UPDATED_AT, now)
                .filter(Checkout::ID.eq(draft.order_id))
                .exec()
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }
}

/// Dữ liệu của đơn sẽ tạo (bước 7).
struct Draft<'a> {
    order_id: Uuid,
    org: OrgId,
    buyer: Option<Uuid>,
    cart: Cart,
    ship_to: Option<ShipTo>,
    quote: &'a Quote,
    input: &'a CheckoutInput,
    method: Method,
    funds_flow: FundsFlow,
    holds: &'a Holds,
    /// Hạn thanh toán tạm, tới khi `ledger` trả hạn thật.
    due: Timestamp,
    /// Khoá liên hệ của số điện thoại người mua (tra đơn, gắn đơn, chống bom hàng).
    buyer_key: Option<String>,
    /// Ô người mua nhập đã kiểm (JSON).
    custom_fields: Option<String>,
    /// Kế hoạch trả trước một phần.
    advance: Option<crate::advance_flow::Planned>,
}

impl Draft<'_> {
    fn order_row(
        &self,
        tenant: &TenantContext,
        number: String,
        payment_status: &str,
    ) -> Result<Order, Error> {
        let quote = self.quote;
        let now = crate::service::now();
        let json = |value: &dyn erased::Json| value.to_json();
        Ok(Order {
            id: self.order_id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: self.org.as_uuid(),
            checkout_id: Some(self.order_id),
            number,
            channel: "web".to_owned(),
            external_ref: None,
            buyer_user_id: self.buyer,
            buyer_key: self.buyer_key.clone(),
            contact: json(&self.input.contact)?,
            ship_to: self.ship_to.as_ref().map(|ship_to| json(ship_to)).transpose()?,
            shipping_option: quote.shipping.as_ref().map(|option| {
                serde_json::json!({"method_id": option.method_id, "option_key": option.option_key,
                    "method_code": option.method_code, "name": option.name,
                    "carrier_code": option.carrier_code, "amount": option.amount,
                    "pickup_org_id": option.pickup_org_id, "eta": option.eta,
                    "tax_category": option.tax_category,
                    "hold_days": option.hold_days})
                .to_string()
            }),
            pickup_org_id: quote
                .shipping
                .as_ref()
                .and_then(|option| option.pickup_org_id)
                .map(|org| org.as_uuid()),
            // Trạng thái đầu do `lifecycle::create` ghi.
            status: String::new(),
            payment_status: payment_status.to_owned(),
            fulfillment_status: "unfulfilled".to_owned(),
            payment_method: self.input.payment_method.clone(),
            funds_flow: self.funds_flow.as_str().to_owned(),
            currency: self.cart.currency.clone(),
            subtotal_minor: quote.subtotal.minor(),
            discount_minor: quote.discount.minor(),
            shipping_fee_minor: quote.shipping_fee.minor(),
            shipping_discount_minor: quote.shipping_discount.minor(),
            tax_minor: quote.tax.minor(),
            total_minor: quote.total.minor(),
            paid_minor: 0,
            refunded_minor: 0,
            payment_due_at: (self.method != Method::Cod).then_some(self.due),
            attribution: self.cart.attribution.clone(),
            promotions: quote.evaluation.as_ref().map(|evaluation| json(evaluation)).transpose()?,
            stock_shortage: false,
            invoice_request: self.input.invoice_request.as_ref().map(ToString::to_string),
            terms_version: self.input.accept_terms_version.clone(),
            preorder_accepted_at: self.quote.has_preorder().then_some(now),
            note: self.input.note.clone(),
            locale: self.cart.locale.clone(),
            placed_at: now,
            confirmed_at: None,
            delivered_at: None,
            completed_at: None,
            cancelled_at: None,
            cancel_reason: None,
            version: 1,
            custom_fields: self.custom_fields.clone(),
            created_at: now,
            updated_at: now,
        })
    }

    /// Dòng đơn và thuế của dòng.
    fn lines(&self, tenant: &TenantContext) -> Result<Vec<(Line, Vec<LineTax>)>, Error> {
        let mut rows = quoted_rows(tenant, self.order_id, self.quote)?;
        if let Some(planned) = &self.advance {
            for (index, (row, _)) in rows.iter_mut().enumerate() {
                if let Some(advance) =
                    planned.split.line_advance.get(index).filter(|a| a.minor() > 0)
                {
                    row.advance_minor = Some(advance.minor());
                    row.preorder_commit_at = planned.commit_at.get(index).copied().flatten();
                }
            }
        }
        Ok(rows)
    }

    /// Khoản thu ở đối tác (hay COD) cho phần còn lại sau `tendered` đã trả bằng tender.
    fn payment_row(&self, tenant: &TenantContext, order: &Order, tendered: i64) -> Payment {
        let now = crate::service::now();
        // Trả trước một phần: khoản lúc đặt là `upfront` (hàng sẵn + phần trả trước).
        let (purpose, amount) = match &self.advance {
            Some(planned) => {
                (crate::advance::PURPOSE_ADVANCE, (planned.split.upfront.minor() - tendered).max(0))
            }
            None => (payments::PURPOSE_ORDER, (order.total_minor - tendered).max(0)),
        };
        Payment {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            order_id: order.id,
            purpose: purpose.to_owned(),
            method: self.input.payment_method.clone(),
            gateway: None,
            ledger_payment_id: None,
            external_id: None,
            reference: payments::reference(order.id, purpose, 1),
            amount_minor: amount,
            currency: order.currency.clone(),
            tendered_minor: None,
            status: payments::PENDING.to_owned(),
            action: None,
            expires_at: order.payment_due_at,
            succeeded_at: None,
            installment: self.input.installment.as_ref().map(|plan| {
                json!({"partner": plan.partner.trim(), "months": plan.months}).to_string()
            }),
            created_at: now,
            updated_at: now,
        }
    }
}

/// Ghi dòng đơn rồi dòng thuế của chúng, mỗi bảng một lệnh `INSERT` nhiều dòng (lớp `db` tự chia lô
/// dưới giới hạn tham số của SQLite và Postgres).
pub(crate) async fn insert_lines(
    transaction: &TenantTx,
    rows: Vec<(Line, Vec<LineTax>)>,
) -> Result<(), Error> {
    let (lines, taxes): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    transaction.insert_many(lines).exec().await?;
    transaction.insert_many(taxes.into_iter().flatten()).exec().await?;
    Ok(())
}

/// Dòng đơn và thuế của dòng từ báo giá `quote` (đặt hàng online và bán tại quầy dùng chung).
pub(crate) fn quoted_rows(
    tenant: &TenantContext,
    order_id: Uuid,
    quote: &Quote,
) -> Result<Vec<(Line, Vec<LineTax>)>, Error> {
    let evaluation = quote.evaluation.as_ref();
    quote
        .lines
        .iter()
        .map(|quoted| {
            let id = Uuid::now_v7();
            let discounts: Vec<_> = evaluation
                .map(|evaluation| {
                    evaluation.lines.iter().filter(|d| d.line_key == quoted.key).cloned().collect()
                })
                .unwrap_or_default();
            let row = line_row(tenant, order_id, id, quoted, &discounts)?;
            let taxes = quoted
                .taxes
                .iter()
                .map(|tax| LineTax {
                    tenant_id: TenantKey::new(tenant.id()),
                    line_id: id,
                    tax_code: tax.tax_kind.clone(),
                    rate: tax.rate_percent.clone(),
                    exempt: tax.exempt,
                    not_declared: tax.not_declared,
                    base_minor: quoted.net.minor(),
                    amount_minor: tax.amount.minor(),
                })
                .collect();
            Ok((row, taxes))
        })
        .collect()
}

fn line_row(
    tenant: &TenantContext,
    order_id: Uuid,
    id: Uuid,
    quoted: &QuotedLine,
    discounts: &[autoxide_promotions::api::LineDiscount],
) -> Result<Line, Error> {
    let variant =
        quoted.variant.as_ref().ok_or_else(|| Error::internal("quoted line without variant"))?;
    let snapshot = json!({
        "variant_label": variant.variant_label, "image_media_id": variant.image_media_id,
        "warranty_months": variant.warranty_months, "serial_tracked": variant.serial_tracked,
        "weight_grams": variant.weight_grams, "barcode": variant.barcode,
        "category_ids": variant.category_ids, "tax_category": variant.tax_category,
    });
    let kind = serde_json::to_value(variant.kind).map_err(Error::internal)?;
    let sale_mode = serde_json::to_value(variant.sale_mode).map_err(Error::internal)?;
    Ok(Line {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        order_id,
        line_key: quoted.key.clone(),
        parent_line_id: None,
        variant_id: quoted.variant_id,
        product_id: variant.product_id,
        category_id: variant.category_ids.first().copied(),
        seller_org_id: variant.org_id.as_uuid(),
        kind: kind.as_str().unwrap_or("physical").to_owned(),
        sku: variant.sku.clone(),
        name: variant.name.clone(),
        snapshot: snapshot.to_string(),
        sale_mode: sale_mode.as_str().unwrap_or("in_stock").to_owned(),
        allocated_quantity: 0,
        cancelled_quantity: 0,
        preorder_delayed_to: None,
        advance_minor: None,
        preorder_commit_at: None,
        preorder_available_on: variant.preorder_available_on,
        requires_shipping: variant.requires_shipping,
        tax_inclusive: quoted.tax_inclusive,
        quantity: quoted.quantity,
        unit_price_minor: quoted.unit_price.minor(),
        subtotal_minor: quoted.subtotal.minor(),
        discount_minor: quoted.discount.minor(),
        net_minor: quoted.net.minor(),
        tax_minor: quoted.tax.minor(),
        total_minor: quoted.gross.minor(),
        compare_at_minor: quoted.compare_at.map(|price| price.minor()),
        discounts: serde_json::to_string(discounts).map_err(Error::internal)?,
        gift_of: quoted.gift_of,
        warehouse_org_id: None,
        returned_quantity: 0,
        created_at: crate::service::now(),
    })
}

/// `inventory.insufficient_stock` → `orders.out_of_stock` với SKU của dòng.
fn stock_error(error: Error, quote: &Quote) -> Error {
    if error.code() != "inventory.insufficient_stock" {
        return error;
    }
    let variant = error
        .params()
        .find(|(name, _)| *name == "variant_id")
        .and_then(|(_, value)| value.parse::<Uuid>().ok());
    let available = error
        .params()
        .find(|(name, _)| *name == "available")
        .and_then(|(_, value)| value.parse::<i64>().ok())
        .unwrap_or(0);
    let sku = quote
        .lines
        .iter()
        .find(|line| Some(line.variant_id) == variant)
        .and_then(|line| line.variant.as_ref().map(|v| v.sku.clone()))
        .unwrap_or_default();
    errors::out_of_stock(&sku, available)
}

/// Lỗi giữ lượt khuyến mại → lỗi của `orders`.
fn promotion_error(error: Error) -> Error {
    match (error.code(), error.kind()) {
        ("promotions.changed", _) => errors::quote_changed(),
        (_, ErrorKind::Conflict) => errors::promotion_unavailable(),
        _ => error,
    }
}

/// `Serialize` → chuỗi JSON cho cột `text`.
mod erased {
    use autoxide_kernel::error::Error;

    pub(super) trait Json {
        fn to_json(&self) -> Result<String, Error>;
    }

    impl<T: serde::Serialize> Json for T {
        fn to_json(&self) -> Result<String, Error> {
            serde_json::to_string(self).map_err(Error::internal)
        }
    }
}

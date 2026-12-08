//! Bán tại quầy (POS) cho chuỗi (đặc tả 45 mục "POS"):
//!
//! - **Ca** (`orders_pos_shifts`): mở ca với tiền đầu ca, một ca mở mỗi quầy (cột khoá `open_key`
//!   unique — NULL khi đóng, như `active_buyer_key`). Đóng ca: `chênh lệch = tiền đếm − tiền dự
//!   kiến` (tiền đầu ca + tiền mặt thực vào két của các lượt bán trong ca); khác 0 thì bắt buộc lý do
//!   thuộc danh sách `orders.cash_variance` và ghi chú; ghi sổ ngay vào tài khoản chờ xử lý của cửa
//!   hàng (thiếu: Nợ `orders.cash_shortage` / Có `cash.on_hand`; thừa: Nợ `cash.on_hand` / Có
//!   `orders.cash_overage`). Vượt ngưỡng `orders.cash_variance_approval_minor` thì ca chờ một người
//!   KHÁC duyệt rồi mới ghi sổ.
//! - **Bán** (`POST /pos/sales`): cùng hàm báo giá với giỏ online (giá của cửa hàng, khuyến mại; mã
//!   không áp được thì bỏ qua và trả lý do), giữ tồn CHỈ ở kho của cửa hàng (`fixed_org_id`), tổng
//!   các khoản thu phải bằng tổng đơn; đơn tạo ở `confirmed` rồi `delivered` trong cùng transaction
//!   (khách nhận hàng tại chỗ) — `inventory` xác nhận chỗ giữ khi nghe `orders.order_confirmed` và trừ kho
//!   (dòng `sale`) khi nghe `orders.order_delivered` (UT-1), doanh thu và
//!   hoá đơn từ máy tính tiền theo `orders.order_delivered`, hoàn tất bằng job như mọi đơn.
//! - **Chống trùng**: `reference` do máy quầy sinh (kể cả lúc ngoại tuyến) — unique theo ca; gửi lại
//!   cùng nội dung → 200 kết quả cũ, khác nội dung → 422.
//! - **Tiền**: core không giữ tiền — tiền mặt ở két của cửa hàng, thẻ qua máy POS của ngân
//!   hàng, VietQR về tài khoản người bán; `orders` chỉ ghi sổ: Nợ `cash.on_hand` / `clearing.gateway`
//!   (thẻ) / `cash.bank` (VietQR), Có `receivable.customer`.

use autoxide_inventory::api::ReleaseReason;
use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::reference::{Submitted, fingerprint};
use autoxide_ledger::api::{
    AccountKey, Counterparty, LineAccount, NewEntry, NewLine, OpenAccount, Side,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::checkout::{Holds, insert_lines, quoted_rows};
use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::entity::pos_sale::Model as PosSale;
use crate::entity::pos_shift::Model as PosShift;
use crate::errors;
use crate::events::{PosShiftClosed, ShiftClosedSnapshot};
use crate::lifecycle::{self, Cause, Transition};
use crate::payments;
use crate::permissions::{POS_APPROVE, POS_SELL, POS_SHIFT};
use crate::policy::CASH_VARIANCE_APPROVAL_MINOR;
use crate::pricing::{self, PriceInput, Quote};
use crate::reasons::CASH_VARIANCE;
use crate::service::{OrdersService, now};

pub(crate) const OPEN: &str = "open";
pub(crate) const PENDING_APPROVAL: &str = "pending_approval";
pub(crate) const CLOSED: &str = "closed";

/// Cách thu ở quầy.
pub(crate) const METHODS: [&str; 3] = ["cash", "card_terminal", "vietqr"];

/// Một dòng bán ở quầy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PosLine {
    pub variant_id: Uuid,
    pub quantity: i64,
}

/// Một khoản thu ở quầy. Trường riêng tư: chỉ dựng được bằng [`PosPayment::new`], nhận `Money` (số
/// tiền kèm tiền tệ) — mọi đường gọi (REST hôm nay, tool MCP bán ở quầy sau này) buộc nêu tiền tệ, nên
/// kiểm `orders.payment_currency_mismatch` không bị bỏ qua vì danh sách tiền tệ rỗng (P17).
// Chỉ `Serialize` (để tính dấu của lượt bán), không `Deserialize`: dựng lại từ JSON sẽ mất tiền tệ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PosPayment {
    method: String,
    amount: i64,
    /// Tiền mặt khách đưa (≥ `amount`); tiền thối = `tendered − amount`.
    tendered: Option<i64>,
    /// Mã chuẩn chi của máy POS thẻ / mã giao dịch VietQR.
    approval_code: Option<String>,
    /// Mã tiền tệ của `amount` và `tendered` (phải là tiền của ca). Không vào dấu của lượt bán
    /// (`serde(skip)`): dấu cũ đã lưu vẫn khớp khi gửi lại.
    #[serde(skip)]
    currencies: Vec<String>,
}

impl PosPayment {
    /// Khoản thu `amount` theo cách `method`; `tendered` là tiền mặt khách đưa. Tiền tệ của cả hai được
    /// giữ lại để `pos_sell` so với tiền của ca.
    pub(crate) fn new(
        method: String,
        amount: Money,
        tendered: Option<Money>,
        approval_code: Option<String>,
    ) -> Self {
        let currencies = std::iter::once(amount)
            .chain(tendered)
            .map(|money| money.currency().code().to_owned())
            .collect();
        PosPayment {
            method,
            amount: amount.minor(),
            tendered: tendered.map(Money::minor),
            approval_code,
            currencies,
        }
    }

    /// Mọi tiền tệ của khoản thu đều là `currency`.
    fn in_currency(&self, currency: &str) -> bool {
        self.currencies.iter().all(|code| code == currency)
    }
}

/// Giỏ ở quầy.
#[derive(Debug, Clone)]
pub(crate) struct PosCart {
    pub lines: Vec<PosLine>,
    pub codes: Vec<String>,
    pub customer_id: Option<Uuid>,
}

/// Lượt bán đã ghi.
#[derive(Debug, Clone)]
pub(crate) struct PosSold {
    pub order_id: Uuid,
    pub change: Money,
    pub quote: Option<Quote>,
}

impl OrdersService {
    async fn shift(&self, tenant: &TenantContext, id: Uuid) -> Result<PosShift, Error> {
        tenant
            .db()
            .read()
            .find::<PosShift>()
            .filter(PosShift::ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::shift_not_found)
    }

    /// `POST /pos/shifts`: mở ca cho quầy `register_code` của cửa hàng `org` (`orders.pos.shift`).
    pub(crate) async fn open_shift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: OrgId,
        register_code: &str,
        opening_cash: Money,
    ) -> Result<PosShift, Error> {
        principal.may_attempt(&POS_SHIFT)?;
        let db = tenant.db();
        principal.require_at(&db.read(), &POS_SHIFT, OrgTarget::unowned(org)).await?;
        let register = register_code.trim();
        let mut problems = Vec::new();
        if !(1..=40).contains(&register.chars().count()) {
            problems.push(FieldError::new("register_code", "length", "must be 1 to 40 characters"));
        }
        if opening_cash.is_negative() {
            problems.push(FieldError::new("opening_cash", "negative", "must not be negative"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Tiền của ca là tiền của cửa hàng, không theo tiền client gửi (P17).
        let currency = self.store_currency(tenant, org).await?;
        if opening_cash.currency() != currency {
            return Err(errors::shift_currency_mismatch(currency.code()));
        }
        let at = now();
        let row = PosShift {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            register_code: register.to_owned(),
            open_key: Some(format!("{org}:{register}")),
            opened_by: principal.user_id(),
            opened_at: at,
            currency: currency.code().to_owned(),
            opening_cash_minor: opening_cash.minor(),
            closed_by: None,
            closed_at: None,
            expected_cash_minor: None,
            counted_cash_minor: None,
            variance_minor: None,
            variance_reason: None,
            variance_note: None,
            approved_by: None,
            approved_at: None,
            status: OPEN.to_owned(),
            updated_at: at,
        };
        let inserted = async {
            let transaction = db.begin_write().await?;
            transaction.insert(row.clone()).exec().await?;
            transaction.commit().await
        }
        .await;
        match inserted {
            Ok(()) => Ok(row),
            // Quầy đang có ca mở (unique trên `open_key`). Đọc trên kết nối ghi (thấy ngay ca vừa mở).
            Err(error) => {
                let transaction = db.begin_write().await?;
                let open = transaction
                    .find::<PosShift>()
                    .filter(PosShift::OPEN_KEY.eq(Some(format!("{org}:{register}"))))
                    .one()
                    .await?;
                transaction.rollback().await?;
                match open {
                    Some(_) => Err(errors::shift_already_open(register)),
                    None => Err(error),
                }
            }
        }
    }

    /// Tiền mặt dự kiến trong két của ca: tiền đầu ca + tiền mặt thực vào của các lượt bán.
    // `H: Handle<Access = InTenant>`: đọc được trên handle đọc lẫn transaction ghi của một khách.
    async fn expected_cash<H: Handle<Access = InTenant>>(
        handle: &H,
        shift: &PosShift,
    ) -> Result<i64, Error> {
        let sales: Vec<(i64,)> = handle
            .find::<PosSale>()
            .filter(PosSale::SHIFT_ID.eq(shift.id))
            .select((PosSale::CASH_MINOR,))
            .all()
            .await?;
        let sales = sales.into_iter().map(|(cash,)| cash);
        // Cộng có kiểm tràn (PT-5): tiền đầu ca do client gửi, không có trần.
        let currency = Currency::parse(&shift.currency)?;
        let total = Money::sum(
            currency,
            std::iter::once(shift.opening_cash_minor)
                .chain(sales)
                .map(|minor| Money::new(minor, currency)),
        )?;
        Ok(total.minor())
    }

    /// `POST /pos/shifts/{id}/close`: đóng ca với tiền đếm được. Chênh lệch khác 0 cần lý do và ghi
    /// chú; vượt ngưỡng thì chờ người khác duyệt.
    pub(crate) async fn close_shift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        counted: Money,
        reason: Option<String>,
        note: Option<String>,
    ) -> Result<PosShift, Error> {
        principal.may_attempt(&POS_SHIFT)?;
        let shift = self.shift(tenant, id).await?;
        let org = OrgId::from_uuid(shift.org_id);
        let db = tenant.db();
        principal.require_at(&db.read(), &POS_SHIFT, OrgTarget::unowned(org)).await?;
        if shift.status != OPEN {
            return Err(errors::shift_not_open());
        }
        // Tiền đếm được phải là tiền của ca (PT-6), và không âm trước khi trừ (PT-5: `i64::MIN − x` tràn).
        if counted.currency().code() != shift.currency {
            return Err(errors::cash_currency_mismatch("counted_cash", &shift.currency));
        }
        let counted = counted.minor();
        if counted < 0 {
            return Err(Error::validation(vec![FieldError::new(
                "counted_cash",
                "negative",
                "must not be negative",
            )]));
        }
        let reason = reason.map(|reason| reason.trim().to_owned()).filter(|r| !r.is_empty());
        let note = note.map(|note| note.trim().to_owned()).filter(|n| !n.is_empty());
        // Đọc danh mục lý do và ngưỡng duyệt NGOÀI transaction ghi.
        let reason_known = match &reason {
            Some(code) => match self.reasons.ensure(tenant, CASH_VARIANCE, code).await {
                Ok(_) => true,
                Err(error) => {
                    tracing::debug!(code = error.code(), "cash variance reason refused");
                    false
                }
            },
            None => true,
        };
        let problems_for = |variance: i64| {
            let mut problems = Vec::new();
            if counted < 0 {
                problems.push(FieldError::new("counted_cash", "negative", "must not be negative"));
            }
            if variance != 0 {
                match &reason {
                    Some(_) if !reason_known => problems.push(FieldError::new(
                        "variance_reason",
                        "invalid",
                        "is not a reason of the list `orders.cash_variance`",
                    )),
                    Some(_) => {}
                    None => problems.push(FieldError::new(
                        "variance_reason",
                        "required",
                        "is required when the counted cash differs from the expected cash",
                    )),
                }
                if note.as_ref().is_none_or(|note| note.chars().count() > 1000) {
                    problems.push(FieldError::new(
                        "variance_note",
                        "required",
                        "is required (up to 1000 characters) when the cash differs",
                    ));
                }
            }
            problems
        };
        let preview = Self::expected_cash(&db.read(), &shift).await?;
        let problems = problems_for(counted - preview);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let threshold = self
            .setting(tenant, org, &CASH_VARIANCE_APPROVAL_MINOR)
            .await?
            .as_ref()
            .and_then(Value::as_i64)
            .unwrap_or(200_000);
        // Khoá độc quyền dòng ca rồi mới cộng tiền kỳ vọng: lượt bán đang ghi giữ khoá chia
        // sẻ — đóng ca chờ chúng xong và cộng cả chúng; lượt bán đến sau thấy ca đã đóng. Trước
        // đây tiền kỳ vọng tính ngoài transaction: lượt bán chen giữa làm lệch số dư két.
        let transaction = db.begin_write().await?;
        let Some(current) = transaction
            .find::<PosShift>()
            .for_update()
            .filter(PosShift::ID.eq(id))
            .filter(PosShift::STATUS.eq(OPEN.to_owned()))
            .one()
            .await?
        else {
            return Err(errors::shift_not_open());
        };
        let expected = Self::expected_cash(&transaction, &current).await?;
        let variance = counted - expected;
        if expected != preview {
            // Có lượt bán chen giữa lúc kiểm và lúc khoá: kiểm lại với số mới.
            let problems = problems_for(variance);
            if !problems.is_empty() {
                return Err(Error::validation(problems));
            }
        }
        let status = if variance.abs() > threshold { PENDING_APPROVAL } else { CLOSED };
        let at = now();
        transaction
            .update::<PosShift>()
            .set(PosShift::STATUS, status.to_owned())
            .set(PosShift::OPEN_KEY, None)
            .set(PosShift::CLOSED_BY, Some(principal.user_id()))
            .set(PosShift::CLOSED_AT, Some(at))
            .set(PosShift::EXPECTED_CASH_MINOR, Some(expected))
            .set(PosShift::COUNTED_CASH_MINOR, Some(counted))
            .set(PosShift::VARIANCE_MINOR, Some(variance))
            .set(PosShift::VARIANCE_REASON, reason.clone())
            .set(PosShift::VARIANCE_NOTE, note.clone())
            .set(PosShift::UPDATED_AT, at)
            .filter(PosShift::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
        if status == CLOSED {
            self.finish_shift(tenant, Actor::user(principal.user_id()), id).await?;
        }
        self.shift(tenant, id).await
    }

    /// `POST /pos/shifts/{id}/approve`: người KHÁC người đóng ca, có `orders.pos.approve` (quyền của người thứ hai, rủi
    /// ro tiền — không phải quyền mở / đóng ca hằng ngày) ở cửa hàng, duyệt chênh lệch vượt ngưỡng.
    pub(crate) async fn approve_shift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<PosShift, Error> {
        principal.may_attempt(&POS_APPROVE)?;
        let shift = self.shift(tenant, id).await?;
        let org = OrgId::from_uuid(shift.org_id);
        let db = tenant.db();
        principal.require_at(&db.read(), &POS_APPROVE, OrgTarget::unowned(org)).await?;
        if shift.status != PENDING_APPROVAL {
            return Err(errors::shift_not_pending());
        }
        if shift.closed_by == Some(principal.user_id()) {
            return Err(errors::shift_approval_self());
        }
        let at = now();
        let transaction = db.begin_write().await?;
        let approved = transaction
            .update::<PosShift>()
            .set(PosShift::STATUS, CLOSED.to_owned())
            .set(PosShift::APPROVED_BY, Some(principal.user_id()))
            .set(PosShift::APPROVED_AT, Some(at))
            .set(PosShift::UPDATED_AT, at)
            .filter(PosShift::ID.eq(id))
            .filter(PosShift::STATUS.eq(PENDING_APPROVAL.to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        if approved == 0 {
            return Err(errors::shift_not_pending());
        }
        self.finish_shift(tenant, Actor::user(principal.user_id()), id).await?;
        self.shift(tenant, id).await
    }

    /// Ca đã đóng hẳn: event `orders.pos_shift_closed` rồi bút toán chênh lệch (gọi lại không ghi
    /// thêm nhờ mã tham chiếu).
    async fn finish_shift(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let shift = self.shift(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let event = PosShiftClosed(Change::created(ShiftClosedSnapshot {
            shift_id: shift.id,
            tenant_id: shift.tenant_id.as_uuid(),
            org_id: shift.org_id,
            register_code: shift.register_code.clone(),
            currency: shift.currency.clone(),
            expected_cash_minor: shift.expected_cash_minor,
            counted_cash_minor: shift.counted_cash_minor,
            variance_minor: shift.variance_minor,
            variance_reason: shift.variance_reason.clone(),
            approved_by: shift.approved_by,
        }));
        self.outbox
            .record(&transaction, tenant, actor, Some(format!("orders.pos_shift:{id}")), &event)
            .await?;
        transaction.commit().await?;
        let variance = shift.variance_minor.unwrap_or(0);
        let Some(ledger) = &self.ledger else { return Ok(()) };
        if variance == 0 {
            return Ok(());
        }
        let currency = Currency::parse(&shift.currency)?;
        let book = OrgId::from_uuid(shift.org_id);
        let amount = Money::new(variance.abs(), currency);
        let cash = AccountKey::new(book, "cash.on_hand", currency);
        let (purpose, side) = if variance < 0 {
            ("orders.cash_shortage", Side::Debit)
        } else {
            ("orders.cash_overage", Side::Credit)
        };
        let suspense = AccountKey::new(book, purpose, currency);
        ledger.open_account(tenant, OpenAccount::new(suspense.clone()).normal_side(side)).await?;
        let lines = if variance < 0 {
            vec![
                NewLine::debit(LineAccount::Key(suspense), amount),
                NewLine::credit(LineAccount::Key(cash), amount),
            ]
        } else {
            vec![
                NewLine::debit(LineAccount::Key(cash), amount),
                NewLine::credit(LineAccount::Key(suspense), amount),
            ]
        };
        let entry = NewEntry::new(
            book,
            "orders",
            "pos_shift",
            format!("orders:pos_shift:{id}:variance"),
            format!("Cash difference of register {}", shift.register_code),
            lines,
        )
        .source_id(id.to_string());
        ledger.post(tenant, Actor::system(), entry).await?;
        Ok(())
    }

    /// Đầu vào báo giá của giỏ ở quầy.
    fn pos_price_input(&self, shift: &PosShift, cart: &PosCart) -> Result<PriceInput, Error> {
        Ok(PriceInput {
            org_id: OrgId::from_uuid(shift.org_id),
            currency: Currency::parse(&shift.currency)?,
            locale: "vi".to_owned(),
            lines: cart.lines.iter().map(|line| (line.variant_id, line.quantity)).collect(),
            codes: cart.codes.clone(),
            voucher_ids: Vec::new(),
            gift_selections: Vec::new(),
            buyer_id: cart.customer_id,
            buyer_keys: cart.customer_id.map(|id| vec![format!("user:{id}")]).unwrap_or_default(),
            profile: crate::api::BuyerProfile::default(),
            destination: None,
            recipient: None,
            shipping_option: None,
            payment_method: None,
            client: Some("pos".to_owned()),
            first_order: false,
            at: now(),
            // Quầy chưa nhận thông tin doanh nghiệp người mua: tính thuế đủ (thu thiếu thì người bán chịu).
            buyer_kind: autoxide_tax::api::BuyerKind::Consumer,
        })
    }

    fn check_cart(&self, cart: &PosCart, problems: &mut Vec<FieldError>) {
        if cart.lines.is_empty() || cart.lines.len() > self.config.cart_max_lines {
            problems.push(
                FieldError::new("lines", "length", "must have 1 to {max} lines")
                    .with_param("max", self.config.cart_max_lines),
            );
        }
        for (index, line) in cart.lines.iter().enumerate() {
            // Khoá dòng POS là biến thể: hai dòng cùng biến thể làm thuế của dòng sau gắn nhầm vào dòng đầu (dòng sau
            // mất thuế). Gộp số lượng vào một dòng.
            if cart.lines[..index].iter().any(|earlier| earlier.variant_id == line.variant_id) {
                problems.push(FieldError::new(
                    format!("lines[{index}].variant_id"),
                    "duplicate",
                    "each variant once; put the whole quantity on one line",
                ));
            }
            if !(1..=self.config.line_max_quantity).contains(&line.quantity) {
                problems.push(
                    FieldError::new(
                        format!("lines[{index}].quantity"),
                        "range",
                        "must be 1 to {max}",
                    )
                    .with_param("max", self.config.line_max_quantity),
                );
            }
        }
    }

    /// Ca mở của cửa hàng mà người bán có `orders.pos.sell`.
    async fn sell_shift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shift_id: Uuid,
    ) -> Result<PosShift, Error> {
        principal.may_attempt(&POS_SELL)?;
        let shift = self.shift(tenant, shift_id).await?;
        let target = OrgTarget::unowned(OrgId::from_uuid(shift.org_id));
        principal.require_at(&tenant.db().read(), &POS_SELL, target).await?;
        if shift.status != OPEN {
            return Err(errors::shift_not_open());
        }
        Ok(shift)
    }

    /// `POST /pos/quote`: tạm tính giỏ ở quầy, không ghi gì.
    pub(crate) async fn pos_quote(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shift_id: Uuid,
        cart: &PosCart,
    ) -> Result<Quote, Error> {
        let shift = self.sell_shift(tenant, principal, shift_id).await?;
        let mut problems = Vec::new();
        self.check_cart(cart, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let input = self.pos_price_input(&shift, cart)?;
        pricing::quote(&self.sources, tenant, &input, self.config.quote_ttl_minutes).await
    }

    /// `POST /pos/sales`: một lượt bán ở quầy (xem đầu file).
    pub(crate) async fn pos_sell(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shift_id: Uuid,
        reference: &str,
        cart: PosCart,
        paid: Vec<PosPayment>,
    ) -> Result<Submitted<PosSold>, Error> {
        let shift = self.sell_shift(tenant, principal, shift_id).await?;
        let currency = Currency::parse(&shift.currency)?;
        let reference = reference.trim();
        let mut problems = Vec::new();
        if !(1..=200).contains(&reference.chars().count()) {
            problems.push(FieldError::new("reference", "length", "must be 1 to 200 characters"));
        }
        self.check_cart(&cart, &mut problems);
        if paid.is_empty() {
            problems.push(FieldError::new("payments", "required", "needs at least one payment"));
        }
        for (index, payment) in paid.iter().enumerate() {
            if !METHODS.contains(&payment.method.as_str()) {
                problems.push(
                    FieldError::new(
                        format!("payments[{index}].method"),
                        "invalid",
                        "must be one of {values}",
                    )
                    .with_param("values", METHODS.join(", ")),
                );
            }
            if payment.amount <= 0 {
                problems.push(FieldError::new(
                    format!("payments[{index}].amount"),
                    "range",
                    "must be more than 0",
                ));
            }
            match (payment.method.as_str(), payment.tendered) {
                ("cash", Some(tendered)) if tendered < payment.amount => {
                    problems.push(FieldError::new(
                        format!("payments[{index}].tendered"),
                        "range",
                        "must be at least the amount",
                    ))
                }
                ("cash", _) => {}
                (_, Some(_)) => problems.push(FieldError::new(
                    format!("payments[{index}].tendered"),
                    "not_allowed",
                    "is only for cash",
                )),
                _ => {}
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Tiền khác tiền của ca (vd JPY ở ca VND) không được ghi như tiền của ca (PT-6).
        if let Some(index) = paid.iter().position(|payment| !payment.in_currency(&shift.currency)) {
            return Err(errors::payment_currency_mismatch(index, &shift.currency));
        }
        let print = fingerprint(&json!({"lines": cart.lines, "codes": cart.codes,
            "customer_id": cart.customer_id, "payments": paid}))?;
        if let Some(sold) = self.pos_replay(tenant, shift_id, reference, &print).await? {
            return Ok(Submitted::Replayed(sold));
        }
        let input = self.pos_price_input(&shift, &cart)?;
        let quote =
            pricing::quote(&self.sources, tenant, &input, self.config.quote_ttl_minutes).await?;
        if let Some(error) = quote.lines.iter().find_map(pricing::line_error) {
            return Err(error);
        }
        // Cộng có kiểm tràn (PT-5): số tiền do client gửi, tổng vượt `i64` là lỗi `money.overflow`
        // (422), không phải panic.
        let total =
            Money::sum(currency, paid.iter().map(|payment| Money::new(payment.amount, currency)))?;
        if total != quote.total {
            return Err(errors::payments_mismatch(total, quote.total));
        }
        let change = Money::sum(
            currency,
            paid.iter()
                .filter_map(|payment| payment.tendered.map(|tendered| (tendered, payment.amount)))
                .map(|(tendered, amount)| {
                    Money::new(tendered, currency).checked_sub(Money::new(amount, currency))
                })
                .collect::<Result<Vec<_>, _>>()?,
        )?
        .minor();
        let cash = Money::sum(
            currency,
            paid.iter()
                .filter(|payment| payment.method == "cash")
                .map(|payment| Money::new(payment.amount, currency)),
        )?
        .minor();

        // Giữ tồn ở kho của cửa hàng và lượt khuyến mại, ngoài transaction (như đặt hàng online).
        let order_id = Uuid::now_v7();
        let org = OrgId::from_uuid(shift.org_id);
        let mut holds = Holds::default();
        let until = now() + Duration::from_mins(self.config.hold_minutes);
        if let Err(error) =
            self.hold_all(tenant, order_id, org, Some(org), &quote, &input, until, &mut holds).await
        {
            self.release_holds(tenant, order_id, &holds, ReleaseReason::CheckoutAborted).await;
            return Err(error);
        }
        let created = self
            .create_pos_order(
                tenant, principal, &shift, order_id, reference, &print, &quote, &paid, cash,
            )
            .await;
        match created {
            Ok(true) => {}
            Ok(false) => {
                // Một lượt gửi song song cùng `reference` đã ghi trước: trả chỗ của lượt này.
                self.release_holds(tenant, order_id, &holds, ReleaseReason::CheckoutAborted).await;
                return match self.pos_replay(tenant, shift_id, reference, &print).await? {
                    Some(sold) => Ok(Submitted::Replayed(sold)),
                    None => Err(errors::shift_not_open()),
                };
            }
            Err(error) => {
                self.release_holds(tenant, order_id, &holds, ReleaseReason::CheckoutAborted).await;
                return Err(error);
            }
        }
        self.post_pos_payments(tenant, order_id).await?;
        Ok(Submitted::Created(PosSold {
            order_id,
            change: Money::new(change, currency),
            quote: Some(quote),
        }))
    }

    /// Lượt bán đã ghi với cùng `reference` trong ca: cùng nội dung → kết quả cũ, khác → 422.
    async fn pos_replay(
        &self,
        tenant: &TenantContext,
        shift_id: Uuid,
        reference: &str,
        print: &str,
    ) -> Result<Option<PosSold>, Error> {
        // Đọc trên kết nối ghi (thấy ngay lượt bán song song vừa commit): transaction ngắn chỉ đọc rồi bỏ.
        let transaction = tenant.db().begin_write().await?;
        let found = transaction
            .find::<PosSale>()
            .filter(PosSale::SHIFT_ID.eq(shift_id))
            .filter(PosSale::REFERENCE.eq(reference.to_owned()))
            .one()
            .await?;
        transaction.rollback().await?;
        let Some(found) = found else { return Ok(None) };
        if found.fingerprint != print {
            return Err(errors::checkout_key_reused(reference));
        }
        let paid = tenant
            .db()
            .read()
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(found.order_id))
            .all()
            .await?;
        let order = self.order(tenant, found.order_id).await?;
        let change: i64 = paid
            .iter()
            .filter_map(|payment| {
                payment.tendered_minor.map(|tendered| tendered - payment.amount_minor)
            })
            .sum();
        Ok(Some(PosSold {
            order_id: found.order_id,
            change: Money::from_columns(change, &order.currency)?,
            quote: None,
        }))
    }

    /// Một transaction: số đơn, đơn `confirmed` → `delivered`, dòng, thuế, khoản thu, lượt bán.
    /// `false`: một lượt song song cùng `reference` đã ghi trước (không tạo gì).
    #[expect(clippy::too_many_arguments, reason = "một lượt bán cần chừng đó dữ liệu")]
    async fn create_pos_order(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shift: &PosShift,
        order_id: Uuid,
        reference: &str,
        print: &str,
        quote: &Quote,
        paid: &[PosPayment],
        cash: i64,
    ) -> Result<bool, Error> {
        let db = tenant.db();
        let outbox = &self.outbox;
        let actor = Actor::user(principal.user_id());
        let funds_flow = match &self.ledger {
            Some(ledger) => payments::funds_flow(
                ledger.flow_settings(tenant, OrgId::from_uuid(shift.org_id)).await?.mode,
            ),
            None => crate::api::FundsFlow::SelfCollect,
        };
        // Năm của số đơn theo ngày của người bán (#575 N4): tính trước transaction ghi, cùng thời điểm.
        let sold_at = now();
        let year = self.local_year(tenant, OrgId::from_uuid(shift.org_id), sold_at).await?;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            // Khoá chia sẻ dòng ca, chỉ khi ca còn mở: nhiều lượt bán cùng ca chạy song
            // song, còn đóng ca (khoá độc quyền) chờ các lượt đang ghi xong rồi mới cộng tiền —
            // không bán vào ca đã đóng, tiền kỳ vọng không thiếu lượt bán chen giữa (cả hai DB).
            let open = transaction
                .find::<PosShift>()
                .for_share()
                .filter(PosShift::ID.eq(shift.id))
                .filter(PosShift::STATUS.eq(OPEN.to_owned()))
                .one()
                .await?;
            if open.is_none() {
                return Err(errors::shift_not_open());
            }
            let at = sold_at;
            let inserted = transaction
                .insert(PosSale {
                    tenant_id: TenantKey::new(tenant.id()),
                    shift_id: shift.id,
                    reference: reference.to_owned(),
                    fingerprint: print.to_owned(),
                    order_id,
                    cash_minor: cash,
                    created_at: at,
                })
                .on_conflict_do_nothing([
                    PosSale::TENANT_ID.key(),
                    PosSale::SHIFT_ID.key(),
                    PosSale::REFERENCE.key(),
                ])
                .exec()
                .await?;
            if inserted == 0 {
                return Ok(false);
            }
            let sequence = autoxide_kernel::unstable::numbering::next(
                &transaction,
                tenant.id(),
                &format!("orders.order:{year}"),
            )
            .await?;
            insert_lines(&transaction, quoted_rows(tenant, order_id, quote)?).await?;
            let method = if paid.len() == 1 { paid[0].method.clone() } else { "split".to_owned() };
            let row = Order {
                id: order_id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: shift.org_id,
                checkout_id: None,
                number: format!("{year}-{sequence:06}"),
                channel: "pos".to_owned(),
                external_ref: None,
                buyer_user_id: None,
                buyer_key: None,
                contact: json!({"name": "", "phone": ""}).to_string(),
                ship_to: None,
                shipping_option: None,
                pickup_org_id: None,
                // Trạng thái đầu do `lifecycle::create` ghi.
                status: String::new(),
                payment_status: payments::PAID.to_owned(),
                fulfillment_status: "fulfilled".to_owned(),
                payment_method: method,
                funds_flow: funds_flow.as_str().to_owned(),
                currency: shift.currency.clone(),
                subtotal_minor: quote.subtotal.minor(),
                discount_minor: quote.discount.minor(),
                shipping_fee_minor: 0,
                shipping_discount_minor: 0,
                tax_minor: quote.tax.minor(),
                total_minor: quote.total.minor(),
                paid_minor: quote.total.minor(),
                refunded_minor: 0,
                payment_due_at: None,
                attribution: None,
                promotions: quote
                    .evaluation
                    .as_ref()
                    .map(|evaluation| serde_json::to_string(evaluation).map_err(Error::internal))
                    .transpose()?,
                stock_shortage: false,
                invoice_request: None,
                terms_version: None,
                note: Some(format!("POS {} / {}", shift.register_code, reference)),
                locale: "vi".to_owned(),
                placed_at: at,
                confirmed_at: None,
                delivered_at: None,
                completed_at: None,
                cancelled_at: None,
                cancel_reason: None,
                preorder_accepted_at: None,
                version: 1,
                custom_fields: None,
                created_at: at,
                updated_at: at,
            };
            let confirm = Transition::new(OrderStatus::Confirmed, Cause::Staff, actor);
            lifecycle::create(&transaction, tenant, outbox, row, &confirm).await?;
            for (index, item) in paid.iter().enumerate() {
                transaction
                    .insert(Payment {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        order_id,
                        purpose: payments::PURPOSE_ORDER.to_owned(),
                        method: item.method.clone(),
                        gateway: None,
                        ledger_payment_id: None,
                        external_id: item.approval_code.clone(),
                        reference: format!("orders:{order_id}:pos:{}", index + 1),
                        amount_minor: item.amount,
                        currency: shift.currency.clone(),
                        tendered_minor: item.tendered,
                        status: payments::SUCCEEDED.to_owned(),
                        action: None,
                        expires_at: None,
                        succeeded_at: Some(at),
                        installment: None,
                        created_at: at,
                        updated_at: at,
                    })
                    .exec()
                    .await?;
            }
            // Khách nhận hàng tại chỗ: giao xong ngay.
            let current = lifecycle::lock(&transaction, order_id).await?;
            let deliver = Transition::new(OrderStatus::Delivered, Cause::Staff, actor);
            lifecycle::apply(&transaction, tenant, outbox, current, &deliver, |update| update)
                .await?;
            transaction.commit().await?;
            Ok(true)
        })
        .await
    }

    /// Bút toán khoản thu ở quầy (gọi lại không ghi thêm nhờ mã tham chiếu theo khoản).
    async fn post_pos_payments(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        let Some(ledger) = &self.ledger else { return Ok(()) };
        let row = self.order(tenant, order_id).await?;
        let book = OrgId::from_uuid(row.org_id);
        let paid = tenant
            .db()
            .read()
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(order_id))
            .all()
            .await?;
        for item in paid {
            let amount = Money::from_columns(item.amount_minor, &item.currency)?;
            let currency = amount.currency();
            let debit = match item.method.as_str() {
                "card_terminal" => AccountKey::new(book, "clearing.gateway", currency)
                    .with_counterparty(Counterparty::new("partner", "card_terminal")),
                "vietqr" => AccountKey::new(book, "cash.bank", currency),
                _ => AccountKey::new(book, "cash.on_hand", currency),
            };
            let entry = NewEntry::new(
                book,
                "orders",
                "pos_payment",
                item.reference.clone(),
                format!("Payment at the counter for order {}", row.number),
                vec![
                    NewLine::debit(LineAccount::Key(debit), amount),
                    NewLine::credit(
                        LineAccount::Key(AccountKey::new(book, "receivable.customer", currency)),
                        amount,
                    ),
                ],
            )
            .source_id(order_id.to_string());
            ledger.post(tenant, Actor::system(), entry).await?;
        }
        Ok(())
    }

    /// `GET /pos/catalog?barcode=`: một biến thể theo mã vạch / SKU với giá của cửa hàng.
    pub(crate) async fn pos_lookup(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shift_id: Uuid,
        code: &str,
    ) -> Result<Quote, Error> {
        let shift = self.sell_shift(tenant, principal, shift_id).await?;
        let variant = self
            .sources
            .catalog
            .variant_by_code(tenant, code.trim(), Some("vi"))
            .await?
            .ok_or_else(|| errors::variant_unavailable(code))?;
        let cart = PosCart {
            lines: vec![PosLine { variant_id: variant.variant_id, quantity: 1 }],
            codes: Vec::new(),
            customer_id: None,
        };
        let input = self.pos_price_input(&shift, &cart)?;
        pricing::quote(&self.sources, tenant, &input, self.config.quote_ttl_minutes).await
    }
}

#[cfg(test)]
mod payment_tests {
    use super::*;

    #[test]
    fn khoan_thu_luon_mang_tien_te() {
        let vnd = |minor| Money::new(minor, Currency::VND);
        let cash = PosPayment::new("cash".to_owned(), vnd(90_000), Some(vnd(100_000)), None);
        assert!(cash.in_currency("VND"));
        assert!(!cash.in_currency("USD"));
        // Tiền khách đưa khác tiền của khoản thu: không khớp tiền của ca nào.
        let mixed = PosPayment::new(
            "cash".to_owned(),
            vnd(90_000),
            Some(Money::new(100, Currency::USD)),
            None,
        );
        assert!(!mixed.in_currency("VND"));
        assert!(!mixed.in_currency("USD"));
        // Tiền tệ không vào dấu của lượt bán (dấu cũ vẫn khớp).
        let json = serde_json::to_value(&cash).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"method": "cash", "amount": 90_000, "tendered": 100_000,
                "approval_code": null})
        );
    }
}

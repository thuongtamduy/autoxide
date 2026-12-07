//! Giỏ hàng (mục 2 của bước 45): người mua đăng nhập có một giỏ đang dùng ở mỗi nút bán; người mua
//! vãng lai giữ giỏ bằng `Cart-Token` (32 byte ngẫu nhiên, trả một lần, database chỉ giữ bản băm).
//! Giỏ chỉ lưu biến thể + số lượng và lựa chọn của người mua; giá, giảm, phí giao, thuế luôn tính
//! lại ở máy chủ mỗi lần đọc (`pricing::quote`).

use autoxide_address::api::AddressInput;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{InTenant, Queries as _, TenantKey, TenantTx, Update};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::secret::{random_token, sha256};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_promotions::api::{Eligibility, GiftSelection};
use autoxide_shipping::api::Address;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{Attribution, BuyerProfile};
use crate::entity::cart::Model as Cart;
use crate::entity::cart_line::Model as CartLine;
use crate::errors;
use crate::pricing::{self, PriceInput, Quote};
use crate::service::OrdersService;

/// Trạng thái của giỏ.
pub(crate) const ACTIVE: &str = "active";
pub(crate) const MERGED: &str = "merged";
pub(crate) const CONVERTED: &str = "converted";
pub(crate) const ABANDONED: &str = "abandoned";

/// Ai đang dùng giỏ.
#[derive(Debug, Clone)]
pub(crate) enum Owner {
    Buyer(Uuid),
    /// `Cart-Token` thô người mua gửi.
    Guest(String),
}

impl Owner {
    /// Người mua đăng nhập (`principal`), không thì vãng lai với `Cart-Token`.
    pub(crate) fn of(principal: Option<&Principal>, token: Option<&str>) -> Option<Owner> {
        match (principal, token) {
            (Some(principal), _) => Some(Owner::Buyer(principal.user_id())),
            (None, Some(token)) if !token.trim().is_empty() => {
                Some(Owner::Guest(token.trim().to_owned()))
            }
            _ => None,
        }
    }

    fn buyer(&self) -> Option<Uuid> {
        match self {
            Owner::Buyer(user) => Some(*user),
            Owner::Guest(_) => None,
        }
    }
}

/// Nơi giao của giỏ: một địa chỉ trong sổ của người mua, hay địa chỉ nhập tay (vãng lai).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShipTo {
    pub address_id: Option<Uuid>,
    pub recipient_name: Option<String>,
    pub phone: Option<String>,
    pub address: Option<Address>,
}

/// Giỏ đã đọc, kèm dòng và báo giá tính lại.
#[derive(Debug, Clone)]
pub(crate) struct CartView {
    pub cart: Cart,
    pub codes: Vec<String>,
    pub voucher_ids: Vec<Uuid>,
    pub ship_to: Option<ShipTo>,
    pub attribution: Option<Attribution>,
    pub quote: Quote,
    /// Cách trả dùng được cho giỏ này (website hiện trước khi đặt).
    pub payment_methods: Vec<String>,
    /// Trả trước một phần cho hàng đặt trước (khi trả online): công bố trước khi đặt.
    pub advance: Option<crate::advance_flow::Planned>,
    /// Tối đa trả được bằng từng tender đã cắm (vd số điểm), theo thứ tự cắm.
    pub tender_limits: Vec<(&'static str, crate::api::TenderLimit)>,
}

/// Giỏ vừa tạo; `token` chỉ có với giỏ vãng lai mới.
pub(crate) struct NewCart {
    pub view: CartView,
    pub token: Option<String>,
}

fn json_list<T: for<'de> Deserialize<'de>>(raw: &str) -> Vec<T> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn to_json<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(Error::internal)
}

fn buyer_key(org: Uuid, buyer: Uuid) -> String {
    format!("{org}:{buyer}")
}

impl OrdersService {
    /// Tạo giỏ ở nút bán `org` (mặc định: nút gốc của khách). Người mua đăng nhập đã có giỏ đang
    /// dùng ở nút đó thì trả lại giỏ đó (`Replayed`).
    pub(crate) async fn create_cart(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        org: Option<Uuid>,
        currency: Option<&str>,
        locale: Option<&str>,
    ) -> Result<Submitted<NewCart>, Error> {
        let org = org.map_or_else(|| root_of(tenant.id()), OrgId::from_uuid);
        // Endpoint công khai: nút bán phải là nút của khách (PT-8).
        OrgTree::ensure_exists(&tenant.db().read(), tenant.id(), org).await?;
        let currency = Currency::parse(currency.unwrap_or("VND"))?;
        let locale = locale.unwrap_or("vi").to_owned();
        let buyer = principal.map(Principal::user_id);
        if let Some(buyer) = buyer
            && let Some(existing) = self.active_cart_of(tenant, org, buyer).await?
        {
            let view = self.view(tenant, existing, &Owner::Buyer(buyer)).await?;
            return Ok(Submitted::Replayed(NewCart { view, token: None }));
        }
        let now = crate::service::now();
        let token = if buyer.is_none() { Some(random_token(32)?) } else { None };
        let row = Cart {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            buyer_user_id: buyer,
            token_hash: token.as_deref().map(sha256),
            currency: currency.code().to_owned(),
            locale,
            codes: "[]".to_owned(),
            voucher_ids: "[]".to_owned(),
            gift_selections: "[]".to_owned(),
            ship_to: None,
            shipping_option: None,
            payment_method: None,
            attribution: None,
            status: ACTIVE.to_owned(),
            merged_into: None,
            active_buyer_key: buyer.map(|buyer| buyer_key(org.as_uuid(), buyer)),
            abandoned_notified_at: None,
            created_at: now,
            updated_at: now,
            expires_at: now + Duration::from_hours(24 * self.config.cart_ttl_days),
        };
        let inserted = match insert_cart(tenant, &row).await {
            Ok(()) => row,
            // Hai request cùng lúc của cùng người mua: bên sau thấy giỏ của bên trước.
            Err(error) if buyer.is_some() => {
                let Some(buyer) = buyer else { return Err(error) };
                let existing = self.active_cart_of(tenant, org, buyer).await?.ok_or(error)?;
                let view = self.view(tenant, existing, &Owner::Buyer(buyer)).await?;
                return Ok(Submitted::Replayed(NewCart { view, token: None }));
            }
            Err(error) => return Err(error),
        };
        let owner = match (&token, buyer) {
            (Some(token), _) => Owner::Guest(token.clone()),
            (None, Some(buyer)) => Owner::Buyer(buyer),
            (None, None) => return Err(Error::internal("a cart has neither buyer nor token")),
        };
        let view = self.view(tenant, inserted, &owner).await?;
        Ok(Submitted::Created(NewCart { view, token }))
    }

    async fn active_cart_of(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        buyer: Uuid,
    ) -> Result<Option<Cart>, Error> {
        tenant
            .db()
            .read()
            .find::<Cart>()
            .filter(Cart::ACTIVE_BUYER_KEY.eq(Some(buyer_key(org.as_uuid(), buyer))))
            .one()
            .await
    }

    /// Giỏ `id` của `owner`. Không có, của khách khác hay hết hạn → 404; sai token → 401.
    pub(crate) async fn owned_cart(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
    ) -> Result<Cart, Error> {
        let row = tenant
            .db()
            .read()
            .find::<Cart>()
            .filter(Cart::ID.eq(id))
            .one()
            .await?
            .filter(|row| row.expires_at > crate::service::now())
            .ok_or_else(errors::cart_not_found)?;
        let owned = match owner {
            Owner::Buyer(user) => row.buyer_user_id == Some(*user),
            Owner::Guest(token) => {
                row.buyer_user_id.is_none() && row.token_hash.as_deref() == Some(&sha256(token))
            }
        };
        if !owned {
            return Err(match owner {
                Owner::Buyer(_) => errors::cart_not_found(),
                Owner::Guest(_) => errors::cart_token_invalid(),
            });
        }
        Ok(row)
    }

    /// Giỏ đang dùng được sửa (không phải giỏ đã gộp / đã thành đơn).
    async fn editable_cart(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
    ) -> Result<Cart, Error> {
        let row = self.owned_cart(tenant, id, owner).await?;
        if row.status == MERGED || row.status == CONVERTED {
            return Err(errors::cart_closed());
        }
        Ok(row)
    }

    /// Giỏ kèm dòng và báo giá tính lại ở máy chủ, cho người tiêu dùng.
    pub(crate) async fn view(
        &self,
        tenant: &TenantContext,
        row: Cart,
        owner: &Owner,
    ) -> Result<CartView, Error> {
        self.view_for(tenant, row, owner, autoxide_tax::api::BuyerKind::Consumer).await
    }

    /// Giỏ kèm báo giá tính thuế cho người mua loại `buyer_kind` (`GET /carts/{id}?buyer_kind=`): người mua doanh nghiệp
    /// lấy `quote_token` khớp lượt đặt có `invoice_request.kind = enterprise`.
    pub(crate) async fn view_for(
        &self,
        tenant: &TenantContext,
        row: Cart,
        owner: &Owner,
        buyer_kind: autoxide_tax::api::BuyerKind,
    ) -> Result<CartView, Error> {
        let lines = tenant
            .db()
            .read()
            .find::<CartLine>()
            .filter(CartLine::CART_ID.eq(row.id))
            .order_asc(CartLine::ADDED_AT)
            .order_asc(CartLine::VARIANT_ID)
            .all()
            .await?;
        let mut input = self.price_input(tenant, &row, owner, &lines).await?;
        // Cửa hàng chưa nhận người mua tự khai là doanh nghiệp: báo giá như `business` — khớp lượt đặt.
        input.buyer_kind = self.taxed_buyer_kind(tenant, input.org_id, buyer_kind).await?;
        let quote =
            pricing::quote(&self.sources, tenant, &input, self.config.quote_ttl_minutes).await?;
        let payment_methods = self.payment_methods(tenant, &row, &quote).await?;
        let org = autoxide_kernel::tenancy::OrgId::from_uuid(row.org_id);
        // Điều khoản trả trước khác tiền tệ của giỏ: giỏ vẫn xem / sửa được (không công bố kế hoạch
        // trả trước); lượt đặt báo `orders.advance_currency_mismatch` để cửa hàng sửa cài đặt.
        let advance = match self.plan_for(tenant, org, &quote).await {
            Err(error) if error.code() == "orders.advance_currency_mismatch" => None,
            planned => planned?,
        };
        let tender_limits = self.tender_limits(tenant, owner.buyer(), &quote).await?;
        Ok(CartView {
            payment_methods,
            advance,
            tender_limits,
            codes: json_list(&row.codes),
            voucher_ids: json_list(&row.voucher_ids),
            ship_to: row.ship_to.as_deref().and_then(|raw| serde_json::from_str(raw).ok()),
            attribution: row.attribution.as_deref().and_then(|raw| serde_json::from_str(raw).ok()),
            quote,
            cart: row,
        })
    }

    /// Cách trả dùng được cho giỏ, cùng điều kiện checkout kiểm: COD khi giỏ cần giao và nút bán
    /// bật `orders.cod_enabled` (chống bom hàng theo người mua chỉ kiểm lúc đặt, khi đã có số điện
    /// thoại); chuyển khoản, cổng thanh toán và trả góp qua đối tác khi có `ledger`.
    async fn payment_methods(
        &self,
        tenant: &TenantContext,
        row: &Cart,
        quote: &Quote,
    ) -> Result<Vec<String>, Error> {
        let mut methods = Vec::new();
        if quote.requires_shipping {
            let org = autoxide_kernel::tenancy::OrgId::from_uuid(row.org_id);
            let cod = self.setting(tenant, org, &crate::policy::COD_ENABLED).await?;
            if cod.as_ref().and_then(serde_json::Value::as_bool).unwrap_or(true) {
                methods.push("cod".to_owned());
            }
        }
        if self.ledger.is_some() {
            methods.extend(["bank_transfer", "gateway", "installment"].map(str::to_owned));
        }
        Ok(methods)
    }

    /// Tối đa trả được bằng từng tender cho tổng của giỏ (cùng trần checkout dùng: phần còn phải trả).
    /// Giỏ chưa có tiền phải trả thì không hỏi.
    async fn tender_limits(
        &self,
        tenant: &TenantContext,
        buyer: Option<Uuid>,
        quote: &Quote,
    ) -> Result<Vec<(&'static str, crate::api::TenderLimit)>, Error> {
        let mut limits = Vec::new();
        if !quote.total.is_positive() {
            return Ok(limits);
        }
        for tender in self.extensions.tenders() {
            if let Some(limit) = tender.limit(tenant, buyer, quote.total).await? {
                let amount = limit.amount.minor().clamp(0, quote.total.minor());
                let amount = Money::new(amount, quote.total.currency());
                limits.push((tender.kind(), crate::api::TenderLimit::new(amount, limit.units)));
            }
        }
        Ok(limits)
    }

    /// Đầu vào báo giá của giỏ: dòng, lựa chọn của người mua, hồ sơ nhóm khách (bước 47 cắm vào).
    pub(crate) async fn price_input(
        &self,
        tenant: &TenantContext,
        row: &Cart,
        owner: &Owner,
        lines: &[CartLine],
    ) -> Result<PriceInput, Error> {
        let buyer = owner.buyer();
        let profile = match (buyer, self.extensions.buyer_groups()) {
            (Some(buyer), Some(groups)) => groups.profile_of(tenant, buyer).await?,
            _ => BuyerProfile::default(),
        };
        let ship_to: Option<ShipTo> =
            row.ship_to.as_deref().and_then(|raw| serde_json::from_str(raw).ok());
        // Số nhận hàng: số ghi ở giỏ, không có thì số của địa chỉ trong sổ.
        let chosen_phone = ship_to.as_ref().and_then(|ship_to| ship_to.phone.clone());
        let mut name = ship_to.as_ref().and_then(|ship_to| ship_to.recipient_name.clone());
        let (destination, phone) = match (&ship_to, buyer, &self.address_book) {
            (Some(ShipTo { address: Some(address), .. }), _, _) => {
                (Some(address.clone()), chosen_phone)
            }
            (Some(ShipTo { address_id: Some(id), .. }), Some(buyer), Some(book)) => {
                match book.get(tenant, buyer, *id).await.ok() {
                    Some(found) => {
                        name = name.or(Some(found.recipient_name));
                        (Some(found.address), chosen_phone.or(Some(found.phone)))
                    }
                    None => (None, chosen_phone),
                }
            }
            _ => (None, chosen_phone),
        };
        // Người nhận cho hãng vận chuyển lúc báo phí (khi đủ tên và số).
        let recipient = name.zip(phone.clone());
        let identity =
            self.buyer_identity(tenant, buyer, phone.as_deref(), destination.as_ref()).await?;
        Ok(PriceInput {
            org_id: OrgId::from_uuid(row.org_id),
            currency: Currency::parse(&row.currency)?,
            locale: row.locale.clone(),
            lines: lines.iter().map(|line| (line.variant_id, line.quantity)).collect(),
            codes: json_list(&row.codes),
            voucher_ids: json_list(&row.voucher_ids),
            gift_selections: json_list::<GiftSelection>(&row.gift_selections),
            buyer_id: buyer,
            buyer_keys: identity.keys,
            profile,
            destination,
            recipient,
            shipping_option: row.shipping_option.clone(),
            payment_method: row.payment_method.clone(),
            client: Some("web".to_owned()),
            first_order: identity.first_order,
            at: crate::service::now(),
            // Mặc định người tiêu dùng; giỏ xem với `?buyer_kind=` và lượt đặt theo `invoice_request` đổi sau.
            buyer_kind: autoxide_tax::api::BuyerKind::Consumer,
        })
    }

    /// Đặt số lượng của biến thể `variant` trong giỏ; 0 xoá dòng. Biến thể ngừng bán → 422; hàng
    /// chỉ bán khi còn mà không đủ → 409 (chỉ báo, chưa giữ chỗ).
    pub(crate) async fn set_line(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        variant: Uuid,
        quantity: i64,
    ) -> Result<CartView, Error> {
        let max = self.config.line_max_quantity;
        if !(0..=max).contains(&quantity) {
            return Err(errors::quantity_invalid(max));
        }
        let row = self.editable_cart(tenant, id, owner).await?;
        if quantity > 0 {
            self.check_sellable(tenant, &row, owner, variant, quantity).await?;
        }
        let max_lines = self.config.cart_max_lines;
        let ttl_days = self.config.cart_ttl_days;
        let db = tenant.db();
        let (tenant_id, cart_id) = (TenantKey::new(tenant.id()), row.id);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let existing = line_of(&transaction, cart_id, variant).await?;
            let now = crate::service::now();
            match (existing, quantity) {
                (Some(_), 0) => {
                    transaction
                        .delete::<CartLine>()
                        .filter(CartLine::CART_ID.eq(cart_id))
                        .filter(CartLine::VARIANT_ID.eq(variant))
                        .exec()
                        .await?;
                }
                (Some(_), _) => {
                    transaction
                        .update::<CartLine>()
                        .set(CartLine::QUANTITY, quantity)
                        .set(CartLine::UPDATED_AT, now)
                        .filter(CartLine::CART_ID.eq(cart_id))
                        .filter(CartLine::VARIANT_ID.eq(variant))
                        .exec()
                        .await?;
                }
                (None, 0) => {}
                (None, _) => {
                    let count = transaction
                        .find::<CartLine>()
                        .filter(CartLine::CART_ID.eq(cart_id))
                        .count()
                        .await?;
                    if count >= max_lines as i64 {
                        return Err(errors::cart_too_many_lines(max_lines));
                    }
                    transaction
                        .insert(CartLine {
                            tenant_id,
                            cart_id,
                            variant_id: variant,
                            quantity,
                            added_at: now,
                            updated_at: now,
                        })
                        .exec()
                        .await?;
                }
            }
            touch(&transaction, cart_id, ttl_days).await?;
            transaction.commit().await?;
            Ok(())
        })
        .await?;
        self.reload(tenant, id, owner).await
    }

    /// Biến thể bán được với số lượng này (chỉ báo, chưa giữ chỗ).
    async fn check_sellable(
        &self,
        tenant: &TenantContext,
        row: &Cart,
        owner: &Owner,
        variant: Uuid,
        quantity: i64,
    ) -> Result<(), Error> {
        let mut input = self.price_input(tenant, row, owner, &[]).await?;
        input.lines = vec![(variant, quantity)];
        input.codes.clear();
        input.voucher_ids.clear();
        input.destination = None;
        let probe = pricing::Sources {
            promotions: None,
            shipping: None,
            tax: None,
            ..self.sources.clone()
        };
        let quote = pricing::quote(&probe, tenant, &input, 1).await?;
        match quote.lines.first().and_then(pricing::line_error) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn reload(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
    ) -> Result<CartView, Error> {
        let row = self.owned_cart(tenant, id, owner).await?;
        self.view(tenant, row, owner).await
    }

    /// Ghi một thay đổi lựa chọn của giỏ (`edit` thêm vào câu `UPDATE` đúng các cột nó đổi), rồi trả giỏ
    /// tính lại. Chỉ các cột `edit` đặt và các cột thời gian / trạng thái dưới đây được ghi: hai lần sửa khác
    /// cột cùng lúc không ghi đè nhau.
    async fn edit_cart(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        // `for<'t>`: closure nhận câu `UPDATE` mượn transaction với mọi lifetime `'t` (transaction mở bên
        // trong hàm này, bên gọi không biết lifetime của nó).
        edit: impl for<'t> FnOnce(Update<'t, InTenant, Cart>) -> Update<'t, InTenant, Cart>,
    ) -> Result<CartView, Error> {
        let row = self.editable_cart(tenant, id, owner).await?;
        let now = crate::service::now();
        let transaction = tenant.db().begin_write().await?;
        let mut update = edit(transaction.update::<Cart>())
            .set(Cart::UPDATED_AT, now)
            .set(Cart::EXPIRES_AT, now + Duration::from_hours(24 * self.config.cart_ttl_days))
            .set(Cart::ABANDONED_NOTIFIED_AT, None);
        if row.status == ABANDONED {
            update = update.set(Cart::STATUS, ACTIVE.to_owned());
        }
        // Cùng điều kiện với `touch`: giỏ vừa thành đơn / vừa gộp sau bước kiểm thì không ghi.
        let changed = update
            .filter(Cart::ID.eq(row.id))
            .filter(!Cart::STATUS.is_in([MERGED.to_owned(), CONVERTED.to_owned()]))
            .exec()
            .await?;
        if changed == 0 {
            return Err(errors::cart_closed());
        }
        transaction.commit().await?;
        self.reload(tenant, id, owner).await
    }

    /// Thay danh sách coupon của giỏ. Mã không dùng được không làm lỗi: báo giá trả kèm lý do.
    pub(crate) async fn set_codes(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        codes: Vec<String>,
    ) -> Result<CartView, Error> {
        let mut clean: Vec<String> = Vec::new();
        let mut problems = Vec::new();
        for (index, code) in codes.iter().enumerate() {
            let code = code.trim().to_uppercase();
            if code.is_empty() || code.len() > 64 {
                problems.push(FieldError::new(
                    format!("codes[{index}]"),
                    "invalid",
                    "must be 1 to 64 characters long",
                ));
            } else if !clean.contains(&code) {
                clean.push(code);
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let raw = to_json(&clean)?;
        self.edit_cart(tenant, id, owner, |update| update.set(Cart::CODES, raw)).await
    }

    /// Thay danh sách voucher trong ví dùng cho giỏ (chỉ người đăng nhập). Voucher không
    /// thuộc ví của người mua bị `promotions` từ chối kèm lý do trong báo giá.
    pub(crate) async fn set_vouchers(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        vouchers: Vec<Uuid>,
    ) -> Result<CartView, Error> {
        if owner.buyer().is_none() {
            return Err(errors::vouchers_need_account());
        }
        let mut clean = vouchers;
        clean.sort();
        clean.dedup();
        let raw = to_json(&clean)?;
        self.edit_cart(tenant, id, owner, |update| update.set(Cart::VOUCHER_IDS, raw)).await
    }

    /// Đặt nơi giao và cách giao. `address_id` chỉ cho người đăng nhập (sổ địa chỉ của `shipping`);
    /// vãng lai gửi địa chỉ (đã kiểm ở `address` khi module có cài).
    pub(crate) async fn set_delivery(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        delivery: Delivery,
    ) -> Result<CartView, Error> {
        let mut problems = Vec::new();
        let ship_to = match (delivery.address_id, delivery.address) {
            (Some(_), Some(_)) => {
                problems.push(FieldError::new(
                    "address",
                    "conflict",
                    "send either `address_id` or `address`, not both",
                ));
                None
            }
            (Some(address_id), None) => {
                match (owner.buyer(), &self.address_book) {
                    (Some(buyer), Some(book)) => {
                        book.get(tenant, buyer, address_id).await?;
                    }
                    _ => problems.push(FieldError::new(
                        "address_id",
                        "not_allowed",
                        "is only for signed-in buyers; send `address` instead",
                    )),
                }
                Some(ShipTo {
                    address_id: Some(address_id),
                    recipient_name: None,
                    phone: None,
                    address: None,
                })
            }
            (None, Some(input)) => {
                let address = match &self.units {
                    Some(units) => match units.validate(input, "address").await {
                        Ok(address) => Some(address),
                        Err(fields) => {
                            problems.extend(fields);
                            None
                        }
                    },
                    None => Some(unchecked_address(input)?),
                };
                Some(ShipTo {
                    address_id: None,
                    recipient_name: delivery.recipient_name,
                    phone: delivery.phone,
                    address,
                })
            }
            (None, None) => None,
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let ship_to = ship_to.map(|ship_to| to_json(&ship_to)).transpose()?;
        let option = delivery.shipping_option;
        self.edit_cart(tenant, id, owner, |update| {
            update.set(Cart::SHIP_TO, ship_to).set(Cart::SHIPPING_OPTION, option)
        })
        .await
    }

    /// Chọn phương thức thanh toán (khuyến mại theo phương thức thanh toán tính lại).
    pub(crate) async fn set_payment_method(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        method: Option<String>,
    ) -> Result<CartView, Error> {
        self.edit_cart(tenant, id, owner, |update| update.set(Cart::PAYMENT_METHOD, method)).await
    }

    /// Ghi nguồn giới thiệu (tiếp thị liên kết, livestream — bước 49).
    pub(crate) async fn set_attribution(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
        attribution: Attribution,
    ) -> Result<CartView, Error> {
        let raw = to_json(&attribution)?;
        self.edit_cart(tenant, id, owner, |update| update.set(Cart::ATTRIBUTION, Some(raw))).await
    }

    /// Mã / voucher dùng được và chưa đủ điều kiện cho giỏ.
    pub(crate) async fn cart_promotions(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        owner: &Owner,
    ) -> Result<Option<Eligibility>, Error> {
        let Some(promotions) = &self.sources.promotions else { return Ok(None) };
        let view = self.reload(tenant, id, owner).await?;
        let lines =
            tenant.db().read().find::<CartLine>().filter(CartLine::CART_ID.eq(id)).all().await?;
        let input = self.price_input(tenant, &view.cart, owner, &lines).await?;
        let cart = pricing::promotion_cart_of(&input, &view.quote);
        Ok(Some(promotions.eligible(tenant, &cart).await?))
    }

    /// Gộp giỏ vãng lai `guest_id` (chứng minh bằng `token`) vào giỏ đang dùng của người mua `buyer`
    /// ở cùng nút bán: cộng số lượng, chặn ở trần; mã giảm giá gộp. Giỏ vãng lai thành `merged`.
    /// Gọi lại sau khi đã gộp trả giỏ của người mua, không cộng lần hai.
    pub(crate) async fn merge(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        guest_id: Uuid,
        token: &str,
    ) -> Result<CartView, Error> {
        let guest = Owner::Guest(token.to_owned());
        let source = self.owned_cart(tenant, guest_id, &guest).await?;
        let org = OrgId::from_uuid(source.org_id);
        let target = match self.active_cart_of(tenant, org, buyer).await? {
            Some(target) => target,
            None => {
                let created = self
                    .create_cart(
                        tenant,
                        Some(&Principal::customer(buyer)),
                        Some(source.org_id),
                        Some(&source.currency),
                        Some(&source.locale),
                    )
                    .await?;
                created.into_inner().view.cart
            }
        };
        // Giỏ nguồn đã gộp hay đã thành đơn (khách vãng lai đặt xong rồi mới đăng nhập): không chép dòng đã mua.
        if source.status == MERGED || source.status == CONVERTED {
            return self.view(tenant, target, &Owner::Buyer(buyer)).await;
        }
        let max = self.config.line_max_quantity;
        let max_lines = self.config.cart_max_lines;
        let db = tenant.db();
        let tenant_id = TenantKey::new(tenant.id());
        let (source_id, target_id) = (source.id, target.id);
        let source_codes: Vec<String> = json_list(&source.codes);
        let target_codes: Vec<String> = json_list(&target.codes);
        let (source_codes, target_codes) = (&source_codes, &target_codes);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            // Khoá dòng giỏ nguồn: hai lệnh gộp cùng lúc, bên sau thấy `merged`.
            let Some(current) = transaction
                .find::<Cart>()
                .for_update()
                .filter(Cart::ID.eq(source_id))
                .one()
                .await?
            else {
                return Err(errors::cart_not_found());
            };
            if current.status == MERGED || current.status == CONVERTED {
                return Ok(());
            }
            let lines = transaction
                .find::<CartLine>()
                .filter(CartLine::CART_ID.eq(source_id))
                .all()
                .await?;
            let mut count = transaction
                .find::<CartLine>()
                .filter(CartLine::CART_ID.eq(target_id))
                .count()
                .await?;
            let now = crate::service::now();
            for line in lines {
                let existing = line_of(&transaction, target_id, line.variant_id).await?;
                match existing {
                    Some(found) => {
                        let quantity = found.quantity.saturating_add(line.quantity).min(max);
                        transaction
                            .update::<CartLine>()
                            .set(CartLine::QUANTITY, quantity)
                            .set(CartLine::UPDATED_AT, now)
                            .filter(CartLine::CART_ID.eq(target_id))
                            .filter(CartLine::VARIANT_ID.eq(line.variant_id))
                            .exec()
                            .await?;
                    }
                    // Giỏ đích đã đầy: bỏ dòng thừa (người mua thấy giỏ sau khi gộp).
                    None if count >= max_lines as i64 => {}
                    None => {
                        count += 1;
                        transaction
                            .insert(CartLine {
                                tenant_id,
                                cart_id: target_id,
                                variant_id: line.variant_id,
                                quantity: line.quantity.min(max),
                                added_at: now,
                                updated_at: now,
                            })
                            .exec()
                            .await?;
                    }
                }
            }
            let mut codes = target_codes.clone();
            for code in source_codes {
                if !codes.contains(code) {
                    codes.push(code.clone());
                }
            }
            let changed = transaction
                .update::<Cart>()
                .set(Cart::CODES, to_json(&codes)?)
                .set(Cart::UPDATED_AT, now)
                .filter(Cart::ID.eq(target_id))
                .filter(!Cart::STATUS.is_in([MERGED.to_owned(), CONVERTED.to_owned()]))
                .exec()
                .await?;
            // Giỏ đích vừa thành đơn (checkout ở tab khác): dòng chèn vào giỏ đã đóng sẽ mất lặng lẽ — bỏ cả lượt gộp.
            if changed == 0 {
                return Err(errors::cart_closed());
            }
            transaction
                .update::<Cart>()
                .set(Cart::STATUS, MERGED.to_owned())
                .set(Cart::MERGED_INTO, Some(target_id))
                .set(Cart::UPDATED_AT, now)
                .filter(Cart::ID.eq(source_id))
                .exec()
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await?;
        self.reload(tenant, target_id, &Owner::Buyer(buyer)).await
    }
}

/// Đầu vào của `PUT /carts/{id}/delivery`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Delivery {
    pub address_id: Option<Uuid>,
    pub address: Option<AddressInput>,
    pub recipient_name: Option<String>,
    pub phone: Option<String>,
    pub shipping_option: Option<String>,
}

/// Địa chỉ không kiểm được (chưa cài `address`): giữ mã, tên để trống.
pub(crate) fn unchecked_address(input: AddressInput) -> Result<Address, Error> {
    // `Address` là `#[non_exhaustive]` ở crate khác: dựng qua JSON.
    serde_json::from_value(serde_json::json!({
        "country": input.country, "province_code": input.province_code, "province_name": "",
        "commune_code": input.commune_code, "commune_name": "", "line": input.line,
    }))
    .map_err(Error::internal)
}

/// Đổi `updated_at` / `expires_at` của giỏ khi dòng đổi.
/// Giỏ đã gộp hay đã thành đơn (bước kiểm ngoài transaction đã qua nhưng checkout commit trước):
/// `orders.cart_closed`, transaction của bên gọi phải bỏ — không đưa giỏ đã mua về `active` (người mua tưởng chưa
/// đặt, đặt lại ra đơn thứ hai; giỏ đã gộp bị gộp lần nữa).
pub(crate) async fn touch(
    transaction: &TenantTx,
    cart_id: Uuid,
    ttl_days: i64,
) -> Result<(), Error> {
    let now: Timestamp = crate::service::now();
    let changed = transaction
        .update::<Cart>()
        .set(Cart::STATUS, ACTIVE.to_owned())
        .set(Cart::UPDATED_AT, now)
        .set(Cart::EXPIRES_AT, now + Duration::from_hours(24 * ttl_days))
        .set(Cart::ABANDONED_NOTIFIED_AT, None)
        .filter(Cart::ID.eq(cart_id))
        .filter(!Cart::STATUS.is_in([MERGED.to_owned(), CONVERTED.to_owned()]))
        .exec()
        .await?;
    if changed == 0 {
        return Err(errors::cart_closed());
    }
    Ok(())
}

/// Dòng của biến thể `variant` trong giỏ `cart_id` (khoá chính `(tenant_id, cart_id, variant_id)`).
async fn line_of(
    transaction: &TenantTx,
    cart_id: Uuid,
    variant: Uuid,
) -> Result<Option<CartLine>, Error> {
    transaction
        .find::<CartLine>()
        .filter(CartLine::CART_ID.eq(cart_id))
        .filter(CartLine::VARIANT_ID.eq(variant))
        .one()
        .await
}

/// Ghi giỏ mới trong một transaction ghi ngắn (trước đây một câu tự commit).
async fn insert_cart(tenant: &TenantContext, row: &Cart) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction.insert(row.clone()).exec().await?;
    transaction.commit().await
}

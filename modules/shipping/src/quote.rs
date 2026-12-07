//! Báo giá phí giao (bước 44 mục 2): `ShippingRates::quote` cho `orders`, `POST /quote` cho nhân
//! viên / agent, và ước tính công khai dùng chung đúng hàm này.
//!
//! - Phương thức kế thừa theo cây: phương thức của nút bán và tổ tiên, nút gần hơn ghi đè cùng
//!   `code`.
//! - Hàng không cần giao không tính cân; giỏ toàn hàng không cần giao → báo giá rỗng.
//! - Cân tính phí = max(tổng cân thật, tổng cân quy đổi); cân quy đổi một món = D × R × C (cm³) ×
//!   1000 / `volumetric_divisor` gram, số nguyên, làm tròn lên.
//! - `TableRate`: vùng chứa tỉnh đích (vùng theo tỉnh thắng vùng cả nước), bậc `min ≤ cân < max`
//!   (max NULL = vô hạn), cạnh dài nhất ≤ giới hạn bậc; phí bậc + bước vượt.
//! - `Pickup`: mỗi điểm nhận một lựa chọn; không cần đích.
//! - `Carrier`: gọi hãng ngoài transaction, có giới hạn thời gian; lỗi → `unavailable`.
//! - `free_over` so với `order_value` → 0đ.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, HashMap};

use autoxide_address::api::AddressInput;
use autoxide_kernel::db::{Cond, Queries};
use autoxide_kernel::error::Error;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::api::{
    MAX_SIDE_MM, MethodKind, Quote, QuoteItem, QuoteRequest, ShippingOption, ShippingRates,
    UnavailableMethod,
};
use crate::entity::{MethodRow, PickupPointRow, RateRow, ZoneRegionRow};
use crate::errors;
use crate::service::ShippingService;
use crate::settings::method_name;

/// Mã lý do khi một phương thức không dùng được.
pub(crate) const WEIGHT_MISSING: &str = "shipping.weight_missing";

/// Các lựa chọn một phương thức của hãng trả: (phí, nút nhận hàng, mã dịch vụ, số ngày giao ước tính).
pub(crate) type CarrierOptions = Vec<(i64, Option<OrgId>, Option<String>, Option<(u16, u16)>)>;
pub(crate) const NO_RATE: &str = "shipping.no_rate";
pub(crate) const COUNTRY_NOT_SERVED: &str = "shipping.country_not_served";
pub(crate) const NO_PICKUP_POINT: &str = "shipping.no_pickup_point";

/// Số liệu của giỏ theo một phương thức.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Load {
    pub chargeable_grams: i64,
    pub longest_side_mm: i64,
}

/// Cân quy đổi (gram) của một món: D × R × C mm³ → cm³ (÷ 1000) → kg (÷ divisor) → gram (× 1000),
/// gộp lại là mm³ / divisor, làm tròn lên. Thiếu một kích thước → 0. Tính bằng `i128`: với cạnh đã
/// kiểm (≤ 10⁷ mm) không tràn; nơi gọi so tổng với trần một lần giao.
pub(crate) fn volumetric_grams(item: &QuoteItem, divisor: i64) -> i128 {
    match (item.length_mm, item.width_mm, item.height_mm) {
        (Some(l), Some(w), Some(h)) if divisor > 0 && l > 0 && w > 0 && h > 0 => {
            let cubic = i128::from(l) * i128::from(w) * i128::from(h);
            let divisor = i128::from(divisor);
            (cubic + divisor - 1) / divisor
        }
        _ => 0,
    }
}

/// Kích thước (mm) của một kiện gom mọi món cần giao: dài và rộng lớn nhất, cao cộng dồn (xếp chồng).
/// Một món cần giao thiếu kích thước → không biết (`None` cả ba): hãng dùng mặc định của nó.
pub(crate) fn parcel_sides(items: &[QuoteItem]) -> (Option<i64>, Option<i64>, Option<i64>) {
    let (mut length, mut width, mut height) = (0i64, 0i64, 0i64);
    let mut any = false;
    for item in items.iter().filter(|item| item.requires_shipping && item.quantity > 0) {
        let (Some(l), Some(w), Some(h)) = (item.length_mm, item.width_mm, item.height_mm) else {
            return (None, None, None);
        };
        if l <= 0 || w <= 0 || h <= 0 {
            return (None, None, None);
        }
        length = length.max(l);
        width = width.max(w);
        // Chiều cao xếp chồng chỉ là thông tin gửi hãng (cân mới quyết phí): kẹp về trần cạnh
        // `MAX_SIDE_MM`, như mọi cạnh khác gửi hãng.
        height = height.saturating_add(h.saturating_mul(item.quantity)).min(MAX_SIDE_MM);
        any = true;
    }
    if any { (Some(length), Some(width), Some(height)) } else { (None, None, None) }
}

/// Kiểm số liệu các món của giỏ (trần cân nặng, kích thước, số lượng): mọi đường báo giá (REST, MCP,
/// `ShippingRates` cho `orders`, ước tính công khai) đi qua đây. Báo mọi lỗi một lần.
pub(crate) fn check_items(items: &[QuoteItem]) -> Result<(), Error> {
    let mut problems = Vec::new();
    for (index, item) in items.iter().enumerate() {
        crate::limits::check_item(
            &mut problems,
            &format!("items[{index}]"),
            item.quantity,
            item.weight_grams,
            [item.length_mm, item.width_mm, item.height_mm],
        );
    }
    crate::shipments::invalid(problems)
}

/// Vì sao không tính được số liệu của giỏ.
#[derive(Debug)]
pub(crate) enum LoadError {
    /// Món cần giao thiếu cân nặng và phương thức không có cân mặc định.
    WeightMissing,
    /// Cân tính phí vượt trần một lần giao (`shipping.load_too_large`).
    TooLarge(Error),
}

/// Cân tính phí và cạnh dài nhất của giỏ. Món cần giao thiếu cân nặng dùng `default_weight`;
/// không có thì `WeightMissing`. Tính bằng `i128` rồi so trần (không bão hoà, P17).
pub(crate) fn load_of(
    items: &[QuoteItem],
    divisor: i64,
    default_weight: Option<i64>,
) -> Result<Load, LoadError> {
    let (mut actual, mut volumetric, mut longest) = (0i128, 0i128, 0i64);
    for item in items.iter().filter(|item| item.requires_shipping && item.quantity > 0) {
        let Some(weight) = item.weight_grams.or(default_weight) else {
            return Err(LoadError::WeightMissing);
        };
        let quantity = i128::from(item.quantity);
        actual += i128::from(weight.max(0)) * quantity;
        volumetric += volumetric_grams(item, divisor) * quantity;
        for side in [item.length_mm, item.width_mm, item.height_mm].into_iter().flatten() {
            longest = longest.max(side);
        }
    }
    let chargeable =
        crate::limits::within_load(actual.max(volumetric)).map_err(LoadError::TooLarge)?;
    Ok(Load { chargeable_grams: chargeable, longest_side_mm: longest })
}

/// Phí của một bậc cho cân `grams`: phí bậc + mỗi `step_grams` (hay phần lẻ) vượt `min_weight`
/// thêm `step_amount`. Tràn `i64` → `money.overflow` (422), không bão hoà (P17).
pub(crate) fn tier_amount(
    tier: &RateRow,
    grams: i64,
    currency: autoxide_kernel::money::Currency,
) -> Result<i64, Error> {
    let mut amount = Money::new(tier.amount_minor, currency);
    if let (Some(step), Some(extra)) = (tier.step_grams, tier.step_amount_minor)
        && step > 0
    {
        // `grams` ≤ trần một lần giao và `min_weight_grams` ≥ 0 nên phép trừ không tràn; chia làm
        // tròn lên không cộng trước.
        let over = grams.saturating_sub(tier.min_weight_grams).max(0);
        let steps = over / step + i64::from(over % step != 0);
        amount = amount.checked_add(Money::new(extra, currency).checked_mul(steps)?)?;
    }
    Ok(amount.minor())
}

/// Bậc khớp cân và cạnh dài nhất, trong các bậc của một vùng.
pub(crate) fn pick_tier(tiers: &[RateRow], load: Load) -> Option<&RateRow> {
    tiers.iter().find(|tier| {
        tier.min_weight_grams <= load.chargeable_grams
            && tier.max_weight_grams.is_none_or(|max| load.chargeable_grams < max)
            && tier.max_side_mm.is_none_or(|max| load.longest_side_mm <= max)
    })
}

/// Dấu vân tay của một lựa chọn: phương thức, số tiền, điểm nhận, đích, cân. Đổi một trong
/// chúng → `option_key` khác → `orders` biết phí đã đổi.
fn option_key(
    method_id: Uuid,
    amount: Money,
    pickup: Option<OrgId>,
    request: &QuoteRequest,
    grams: i64,
    service: Option<&str>,
) -> String {
    let destination = request
        .destination
        .as_ref()
        .map(|address| {
            format!(
                "{}|{}|{}|{}",
                address.country, address.province_code, address.commune_code, address.line
            )
        })
        .unwrap_or_default();
    let text = format!(
        "{method_id}|{}|{}|{}|{destination}|{grams}|{}",
        amount.minor(),
        amount.currency().code(),
        pickup.map(|org| org.to_string()).unwrap_or_default(),
        service.unwrap_or_default(),
    );
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

impl ShippingService {
    /// Phương thức đang bật áp cho nút `org`: của nút và tổ tiên, nút gần hơn ghi đè cùng `code`.
    pub(crate) async fn effective_methods(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<Vec<MethodRow>, Error> {
        let read = tenant.db().read();
        let mut chain = OrgTree::ancestors(&read, tenant.id(), org).await?;
        if chain.is_empty() {
            chain.push(org);
        }
        // Gần nhất trước: độ sâu 0 là chính nút.
        let rank: HashMap<Uuid, usize> =
            chain.iter().enumerate().map(|(depth, org)| (org.as_uuid(), depth)).collect();
        let rows = read
            .find::<MethodRow>()
            .filter(MethodRow::ORG_ID.is_in(rank.keys().copied()))
            .filter(MethodRow::ACTIVE.eq(true))
            .all()
            .await?;
        let mut by_code: BTreeMap<String, MethodRow> = BTreeMap::new();
        for row in rows {
            let depth = rank.get(&row.org_id).copied().unwrap_or(usize::MAX);
            match by_code.get(&row.code) {
                Some(kept) if rank.get(&kept.org_id).copied().unwrap_or(usize::MAX) <= depth => {}
                _ => {
                    by_code.insert(row.code.clone(), row);
                }
            }
        }
        let mut methods: Vec<MethodRow> = by_code.into_values().collect();
        methods.sort_by_key(|row| (row.position, row.code.clone()));
        Ok(methods)
    }

    /// Kiểm đích (Việt Nam: xã thuộc tỉnh, còn hiệu lực).
    async fn check_destination(&self, request: &QuoteRequest) -> Result<(), Error> {
        let Some(address) = &request.destination else {
            return Ok(());
        };
        if address.country != "VN" {
            return Ok(());
        }
        let Some(units) = &self.units else {
            return Ok(());
        };
        let input = AddressInput::new(
            "VN",
            address.province_code.clone(),
            address.commune_code.clone(),
            address.line.clone(),
        );
        units.validate(input, "destination.").await.map(|_| ()).map_err(errors::invalid_address)
    }

    /// Báo giá cho nhân viên / agent: cần `shipping.read` phủ cửa hàng bán.
    pub(crate) async fn quote_for(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        request: &QuoteRequest,
    ) -> Result<Quote, Error> {
        let target = autoxide_kernel::access::OrgTarget::new(request.org_id, None);
        principal.require_at(&tenant.db().read(), &crate::permissions::READ, target).await?;
        self.quote_options(tenant, request).await
    }

    /// Báo giá đầy đủ.
    pub(crate) async fn quote_options(
        &self,
        tenant: &TenantContext,
        request: &QuoteRequest,
    ) -> Result<Quote, Error> {
        self.check_destination(request).await?;
        self.quote_unchecked(tenant, request).await
    }

    /// Báo giá không kiểm đích (ước tính công khai: đích chỉ có tỉnh).
    pub(crate) async fn quote_unchecked(
        &self,
        tenant: &TenantContext,
        request: &QuoteRequest,
    ) -> Result<Quote, Error> {
        self.quote_with(tenant, request, None).await
    }

    /// Báo giá cho ước tính công khai của client `client`: giá hãng qua [`crate::public_guard`].
    pub(crate) async fn quote_public(
        &self,
        tenant: &TenantContext,
        request: &QuoteRequest,
        client: &str,
    ) -> Result<Quote, Error> {
        self.quote_with(tenant, request, Some(client)).await
    }

    async fn quote_with(
        &self,
        tenant: &TenantContext,
        request: &QuoteRequest,
        public: Option<&str>,
    ) -> Result<Quote, Error> {
        check_items(&request.items)?;
        if !request.items.iter().any(|item| item.requires_shipping && item.quantity > 0) {
            return Ok(Quote::default());
        }
        let currency = request.order_value.currency();
        let methods = self.effective_methods(tenant, request.org_id).await?;
        let mut quote = Quote::default();
        for method in methods {
            let Some(kind) = MethodKind::parse(&method.kind) else { continue };
            if method.currency != currency.code() {
                continue;
            }
            let load = match load_of(
                &request.items,
                i64::from(method.volumetric_divisor),
                method.default_item_weight_grams,
            ) {
                Ok(load) => load,
                Err(LoadError::TooLarge(error)) => return Err(error),
                Err(LoadError::WeightMissing) if kind == MethodKind::Pickup => {
                    Load { chargeable_grams: 0, longest_side_mm: 0 }
                }
                Err(LoadError::WeightMissing) => {
                    quote.unavailable.push(UnavailableMethod::new(&method.code, WEIGHT_MISSING));
                    continue;
                }
            };
            let options = match kind {
                MethodKind::Pickup => self.pickup_options(tenant, &method, load).await?,
                MethodKind::TableRate => {
                    let Some(destination) = &request.destination else { continue };
                    if !serves(&method, &destination.country) {
                        quote
                            .unavailable
                            .push(UnavailableMethod::new(&method.code, COUNTRY_NOT_SERVED));
                        continue;
                    }
                    match self.table_rate(tenant, &method, destination, load, currency).await? {
                        Some(amount) => vec![(amount, None, None, None)],
                        None => {
                            quote.unavailable.push(UnavailableMethod::new(&method.code, NO_RATE));
                            continue;
                        }
                    }
                }
                MethodKind::Carrier => {
                    let Some(destination) = &request.destination else { continue };
                    if !serves(&method, &destination.country) {
                        quote
                            .unavailable
                            .push(UnavailableMethod::new(&method.code, COUNTRY_NOT_SERVED));
                        continue;
                    }
                    match self.carrier_rates(tenant, &method, request, load, public).await {
                        Ok(rates) if !rates.is_empty() => rates,
                        Ok(_) => {
                            quote.unavailable.push(UnavailableMethod::new(&method.code, NO_RATE));
                            continue;
                        }
                        Err(error) => {
                            quote
                                .unavailable
                                .push(UnavailableMethod::new(&method.code, error.code()));
                            continue;
                        }
                    }
                }
            };
            if options.is_empty() {
                quote.unavailable.push(UnavailableMethod::new(&method.code, NO_PICKUP_POINT));
                continue;
            }
            let carrier_code = match (kind, method.carrier_account_id) {
                (MethodKind::Carrier, Some(account)) => Some(
                    crate::carriers::find_account(&tenant.db().read(), account).await?.carrier_code,
                ),
                _ => None,
            };
            let calendar =
                self.calendar_for(tenant, method.calendar_id, request.at.date_utc()).await?;
            for (amount, pickup, service, days) in options {
                let mut option =
                    self.option(&method, kind, amount, pickup, service, days, load, request)?;
                option.carrier_code.clone_from(&carrier_code);
                let days = option.estimated_days;
                option.eta = crate::eta::estimate(
                    &calendar,
                    request.at,
                    method.cutoff_minute,
                    method.same_day,
                    days,
                );
                if let Some(store) = pickup {
                    option.ready_at =
                        Some(self.ready_at(tenant, &method, store, &calendar, request).await?);
                }
                quote.options.push(option);
            }
        }
        quote.options.sort_by_key(|option| option.amount.minor());
        Ok(quote)
    }

    /// Dựng một lựa chọn (áp phí xử lý, miễn phí, dấu vân tay).
    #[expect(clippy::too_many_arguments, reason = "các phần của một lựa chọn, chỉ gọi ở một chỗ")]
    fn option(
        &self,
        method: &MethodRow,
        kind: MethodKind,
        base_minor: i64,
        pickup: Option<OrgId>,
        service: Option<String>,
        days: Option<(u16, u16)>,
        load: Load,
        request: &QuoteRequest,
    ) -> Result<ShippingOption, Error> {
        let currency = request.order_value.currency();
        let free_over = method.free_over_minor.map(|minor| Money::new(minor, currency));
        let free = free_over.is_some_and(|limit| request.order_value.minor() >= limit.minor());
        let amount = if free {
            Money::zero(currency)
        } else {
            Money::new(base_minor, currency)
                .checked_add(Money::new(method.handling_fee_minor, currency))?
        };
        let estimated_days =
            days.or_else(|| match (method.estimated_min_days, method.estimated_max_days) {
                (Some(min), Some(max)) => {
                    Some((u16::try_from(min).unwrap_or(0), u16::try_from(max).unwrap_or(0)))
                }
                _ => None,
            });
        let key = option_key(
            method.id,
            amount,
            pickup,
            request,
            load.chargeable_grams,
            service.as_deref(),
        );
        Ok(ShippingOption {
            method_id: method.id,
            method_code: method.code.clone(),
            name: method_name(&method.names, &request.locale),
            kind,
            amount,
            free_shipping_applied: free,
            free_over,
            tax_category: method.tax_category.clone(),
            carrier_code: None,
            service_code: service.or_else(|| method.service_code.clone()),
            pickup_org_id: pickup,
            chargeable_weight_grams: load.chargeable_grams,
            estimated_days,
            eta: None,
            ready_at: None,
            hold_days: method.hold_days.and_then(|days| u16::try_from(days).ok()),
            option_key: key,
        })
    }

    /// Phí bảng của phương thức tới `destination`, hay `None` khi không vùng / bậc nào khớp.
    async fn table_rate(
        &self,
        tenant: &TenantContext,
        method: &MethodRow,
        destination: &crate::api::Address,
        load: Load,
        currency: autoxide_kernel::money::Currency,
    ) -> Result<Option<i64>, Error> {
        let read = tenant.db().read();
        // Vùng có tỉnh đích, và vùng cả nước (`province_code IS NULL` — không `= NULL`).
        let regions = read
            .find::<ZoneRegionRow>()
            .filter(ZoneRegionRow::COUNTRY.eq(destination.country.clone()))
            .filter(
                Cond::any()
                    .with(ZoneRegionRow::PROVINCE_CODE.eq(Some(destination.province_code.clone())))
                    .with(ZoneRegionRow::PROVINCE_CODE.is_null()),
            )
            .all()
            .await?;
        if regions.is_empty() {
            return Ok(None);
        }
        let tiers = read
            .find::<RateRow>()
            .filter(RateRow::METHOD_ID.eq(method.id))
            .filter(RateRow::ZONE_ID.is_in(regions.iter().map(|region| region.zone_id)))
            .order_asc(RateRow::MIN_WEIGHT_GRAMS)
            .all()
            .await?;
        // Vùng theo tỉnh thắng vùng cả nước.
        for specific in [true, false] {
            let zones: Vec<Uuid> = regions
                .iter()
                .filter(|region| region.province_code.is_some() == specific)
                .map(|region| region.zone_id)
                .collect();
            let candidates: Vec<RateRow> =
                tiers.iter().filter(|tier| zones.contains(&tier.zone_id)).cloned().collect();
            if candidates.is_empty() {
                continue;
            }
            return pick_tier(&candidates, load)
                .map(|tier| tier_amount(tier, load.chargeable_grams, currency))
                .transpose();
        }
        Ok(None)
    }

    /// Mỗi điểm nhận một lựa chọn, phí 0 (phí xử lý của phương thức cộng sau).
    async fn pickup_options(
        &self,
        tenant: &TenantContext,
        method: &MethodRow,
        _load: Load,
    ) -> Result<Vec<(i64, Option<OrgId>, Option<String>, Option<(u16, u16)>)>, Error> {
        let points = tenant
            .db()
            .read()
            .find::<PickupPointRow>()
            .filter(PickupPointRow::METHOD_ID.eq(method.id))
            .order_asc(PickupPointRow::ID)
            .all()
            .await?;
        Ok(points
            .into_iter()
            .map(|point| (0, Some(OrgId::from_uuid(point.org_id)), None, None))
            .collect())
    }
}

impl ShippingService {
    /// Phí của hãng cho phương thức `Carrier`: gọi `ShippingCarrier::quote` ngoài transaction, có
    /// giới hạn thời gian. Lỗi → phương thức vào `unavailable` (không làm hỏng cả báo giá).
    async fn carrier_rates(
        &self,
        tenant: &TenantContext,
        method: &MethodRow,
        request: &QuoteRequest,
        load: Load,
        public: Option<&str>,
    ) -> Result<CarrierOptions, Error> {
        let account_id = method.carrier_account_id.ok_or_else(errors::no_carrier)?;
        let Some(destination) = request.destination.clone() else { return Ok(Vec::new()) };
        let (length, width, height) = parcel_sides(&request.items);
        // Ước tính công khai: dùng lại câu trả lời của hãng cho cùng câu hỏi, và giới hạn số lần hỏi hãng của mỗi
        // client — người lạ không gọi API của hãng bằng tài khoản của khách tuỳ ý.
        let cache_key = public.map(|_| {
            format!(
                "{}|{account_id}|{}|{}|{}|{}|{}|{length:?}x{width:?}x{height:?}|{}|{}",
                tenant.id(),
                method.service_code.as_deref().unwrap_or(""),
                destination.country,
                destination.province_code,
                destination.commune_code,
                load.chargeable_grams,
                request.order_value.minor(),
                request.order_value.currency().code(),
            )
        });
        // Tài khoản hãng đọc trước bộ nhớ đệm: tài khoản vừa tắt không còn hiện giá cũ.
        let (row, account, carrier) = self.account(tenant, account_id).await?;
        if !row.active {
            return Err(errors::no_carrier());
        }
        if let (Some(client), Some(key)) = (public, &cache_key) {
            if let Some(options) = self.public_carrier.cached(key) {
                return Ok(options);
            }
            if !self.public_carrier.allow(tenant, client).await? {
                return Err(errors::estimate_busy());
            }
        }
        let parcel = crate::api::CarrierParcel::new(load.chargeable_grams.max(1))
            .dimensions(length, width, height);
        let ask =
            crate::api::CarrierQuoteRequest::new(destination, vec![parcel], request.order_value)
                .service(method.service_code.clone())
                .recipient(request.recipient.clone());
        let rates = match crate::carriers::within(
            self.config.carrier_timeout_seconds,
            carrier.quote(&account, &ask),
        )
        .await
        {
            Ok(rates) => rates,
            Err(error) => {
                self.note_carrier_error(tenant, account_id, &error).await;
                return Err(error);
            }
        };
        let currency = request.order_value.currency();
        let options: CarrierOptions = rates
            .into_iter()
            .filter(|rate| rate.amount.currency() == currency)
            .map(|rate| (rate.amount.minor(), None, Some(rate.service_code), rate.estimated_days))
            .collect();
        if let Some(key) = cache_key {
            self.public_carrier.remember(key, options.clone());
        }
        Ok(options)
    }
}

/// Phương thức giao tới `country` (cột `countries`, mảng JSON; rỗng = chỉ `VN`).
fn serves(method: &MethodRow, country: &str) -> bool {
    let countries: Vec<String> = serde_json::from_str(&method.countries).unwrap_or_default();
    if countries.is_empty() {
        country == "VN"
    } else {
        countries.iter().any(|code| code == country)
    }
}

#[autoxide_kernel::async_trait]
impl ShippingRates for ShippingService {
    async fn quote(&self, tenant: &TenantContext, request: &QuoteRequest) -> Result<Quote, Error> {
        self.quote_options(tenant, request).await
    }

    async fn confirm_option(
        &self,
        tenant: &TenantContext,
        request: &QuoteRequest,
        option_key: &str,
    ) -> Result<ShippingOption, Error> {
        let quote = self.quote_options(tenant, request).await?;
        quote
            .options
            .into_iter()
            .find(|option| option.option_key == option_key)
            .ok_or_else(errors::option_changed)
    }
}

impl ShippingService {
    /// Giờ hàng sẵn sàng ở cửa hàng `store`: chuẩn bị của điểm nhận + giờ mở cửa (hồ sơ công khai
    /// của nút qua `OrgDirectory`; chưa khai thì 08:00–21:00 theo lịch của phương thức).
    async fn ready_at(
        &self,
        tenant: &TenantContext,
        method: &MethodRow,
        store: OrgId,
        calendar: &crate::eta::Calendar,
        request: &QuoteRequest,
    ) -> Result<Timestamp, Error> {
        let prep = tenant
            .db()
            .read()
            .find::<PickupPointRow>()
            .filter(PickupPointRow::METHOD_ID.eq(method.id))
            .filter(PickupPointRow::ORG_ID.eq(store.as_uuid()))
            .one()
            .await?
            .map_or(0, |point| point.prep_hours);
        let ranges = match &self.orgs {
            Some(orgs) => orgs.opening_hours(tenant, store).await?,
            None => None,
        };
        let hours = crate::eta::Hours::from_ranges(ranges);
        Ok(crate::eta::ready_at(calendar, &hours, request.at, prep))
    }
}

#[cfg(test)]
mod parcel_tests {
    use super::*;

    fn item(quantity: i64, sides: Option<(i64, i64, i64)>) -> QuoteItem {
        let item = QuoteItem::new(Uuid::now_v7(), quantity).weight(Some(100));
        match sides {
            Some((l, w, h)) => item.dimensions(Some(l), Some(w), Some(h)),
            None => item,
        }
    }

    #[test]
    fn kien_gom_dai_rong_lon_nhat_cao_cong_don() {
        let items = [item(2, Some((300, 200, 50))), item(1, Some((250, 250, 100)))];
        assert_eq!(parcel_sides(&items), (Some(300), Some(250), Some(200)));
        // Một món thiếu kích thước: không đoán.
        let items = [item(1, Some((300, 200, 50))), item(1, None)];
        assert_eq!(parcel_sides(&items), (None, None, None));
        assert_eq!(parcel_sides(&[]), (None, None, None));
    }
}

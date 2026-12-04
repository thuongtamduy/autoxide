//! Đọc / ghi bảng của chương trình. Chỉ dùng trong `programs` và bộ nạp `compiled`.

use crate::events;
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use super::input::{
    ConditionInput, FundingInput, GiftOptionInput, PromotionInput, TierInput, WindowInput,
    weekday_mask,
};
use super::{FlashItemInput, PromotionView, TargetInput, locked_after_start};
use crate::entity::{
    channel, condition, customer_group, flash_item, funding, gift_option, participation, promotion,
    schedule, target, tier, translation,
};
use crate::model::{
    ClassName, ConditionKind, Exclusivity, GiftPolicy, Kind, Operator, Payer, Period, ProgramKind,
    RewardSelection, Role, Scope, ThresholdKind, Trigger, parse_class,
};
use crate::service::{micros, now};

/// Đọc một chương trình kèm phần con.
// `H: Queries`: handle đọc hay transaction ghi của khách — handle tự lọc theo khách.
pub(crate) async fn load<H: Queries>(
    connection: &H,
    id: Uuid,
) -> Result<Option<PromotionView>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let Some(row) =
        connection.find::<promotion::Model>().filter(promotion::Model::ID.eq(id)).one().await?
    else {
        return Ok(None);
    };
    let mut views = load_children(connection, vec![row]).await?;
    Ok(views.pop())
}

/// Như [`load`], nhưng khoá dòng chương trình tới hết `transaction` ghi trước khi đọc: hai
/// lần đổi trạng thái cùng lúc (tạm dừng và kết thúc, hai lần kích hoạt) nối đuôi nhau trên
/// Postgres — bên sau thấy trạng thái bên trước vừa ghi, không cùng xuất phát từ trạng thái cũ rồi
/// phát event / nhả suất hạn mức cho bước chuyển không xảy ra. SQLite vốn một bên ghi mỗi lúc.
pub(crate) async fn load_locked(
    transaction: &TenantTx,
    id: Uuid,
) -> Result<Option<PromotionView>, Error> {
    let Some(row) = transaction
        .find::<promotion::Model>()
        .filter(promotion::Model::ID.eq(id))
        .for_update()
        .one()
        .await?
    else {
        return Ok(None);
    };
    let mut views = load_children(transaction, vec![row]).await?;
    Ok(views.pop())
}

/// Đọc phần con của nhiều chương trình một lượt (vài câu query, không phụ thuộc số chương trình).
pub(crate) async fn load_children<H: Queries>(
    connection: &H,
    rows: Vec<promotion::Model>,
) -> Result<Vec<PromotionView>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    macro_rules! children {
        ($module:ident) => {
            connection
                .find::<$module::Model>()
                .filter($module::Model::PROMOTION_ID.is_in(ids.clone()))
                .order_asc($module::Model::ID)
                .all()
                .await?
        };
    }
    let texts = children!(translation);
    let targets = children!(target);
    let groups = children!(customer_group);
    let channels = children!(channel);
    let conditions = children!(condition);
    let schedules = children!(schedule);
    let tiers = children!(tier);
    let gifts = children!(gift_option);
    let flash = children!(flash_item);
    let funding = children!(funding);
    let participations = children!(participation);
    macro_rules! of {
        ($list:ident, $id:expr) => {
            $list.iter().filter(|item| item.promotion_id == $id).cloned().collect()
        };
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let id = row.id;
            PromotionView {
                texts: of!(texts, id),
                targets: of!(targets, id),
                groups: of!(groups, id),
                channels: of!(channels, id),
                conditions: of!(conditions, id),
                schedules: of!(schedules, id),
                tiers: of!(tiers, id),
                gifts: of!(gifts, id),
                flash: of!(flash, id),
                funding: of!(funding, id),
                participations: of!(participations, id),
                row,
            }
        })
        .collect())
}

/// Dạng JSON của dòng chương trình (cho ảnh chụp).
pub(crate) fn event_row(row: &promotion::Model) -> events::PromotionRow {
    events::PromotionRow {
        id: row.id,
        org_id: row.org_id,
        kind: row.kind.clone(),
        scope: row.scope.clone(),
        trigger: row.trigger.clone(),
        status: row.status.clone(),
        currency: row.currency.clone(),
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        usage_count: row.usage_count,
        budget_used_minor: row.budget_used_minor,
        issued_count: row.issued_count,
        version: row.version,
        activated_at: row.activated_at,
    }
}

fn money(minor: Option<i64>, currency: &str) -> Option<Money> {
    minor.and_then(|minor| Money::from_columns(minor, currency).ok())
}

/// Đầu vào tương ứng với chương trình đã lưu (để sửa bằng cách gộp, và để lưu vết).
pub(crate) fn input_of(view: &PromotionView) -> PromotionInput {
    let row = &view.row;
    let currency = row.currency.as_str();
    let text = view.texts.first();
    PromotionInput {
        org_id: Some(row.org_id),
        kind: Kind::parse(&row.kind).unwrap_or(Kind::PercentOff),
        scope: Scope::parse(&row.scope),
        trigger: Trigger::parse(&row.trigger),
        currency: row.currency.clone(),
        value_bp: row.value_bp,
        value: money(row.value_minor, currency),
        min_order: money(row.min_order_minor, currency),
        min_quantity: row.min_quantity,
        max_discount: money(row.max_discount_minor, currency),
        buy_quantity: row.buy_quantity,
        get_quantity: row.get_quantity,
        reward_selection: row.reward_selection.as_deref().and_then(RewardSelection::parse),
        reward_value_bp: row.reward_value_bp,
        max_applications: row.max_applications,
        bundle_quantity: row.bundle_quantity,
        bundle_price: money(row.bundle_price_minor, currency),
        max_add_on_quantity: row.max_add_on_quantity,
        gift_quantity: row.gift_quantity,
        first_order_only: row.first_order_only,
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        priority: row.priority,
        exclusivity: Exclusivity::parse(&row.exclusivity),
        combines_with: Some(
            row.combines_with.split(',').filter_map(parse_class).map(ClassName::of).collect(),
        ),
        stop_after: row.stop_after,
        usage_limit: row.usage_limit,
        per_customer_limit: row.per_customer_limit,
        per_customer_period: Period::parse(&row.per_customer_period),
        daily_usage_limit: row.daily_usage_limit,
        budget: money(row.budget_minor, currency),
        return_usage_on_cancel: Some(row.return_usage_on_cancel),
        gift_return_policy: GiftPolicy::parse(&row.gift_return_policy),
        program_kind: ProgramKind::parse(&row.program_kind),
        voucher_quota: row.voucher_quota,
        per_user_claim_limit: row.per_user_claim_limit,
        voucher_valid_days: row.voucher_valid_days,
        claimable: row.claimable,
        claim_requires_verified_phone: row.claim_requires_verified_phone,
        public: row.public,
        locale: text.map_or_else(|| "en".to_owned(), |text| text.locale.clone()),
        title: text.map(|text| text.title.clone()).unwrap_or_default(),
        terms: text.map(|text| text.terms.clone()).unwrap_or_default(),
        customer_groups: view.groups.iter().map(|group| group.group_id).collect(),
        channels: view.channels.iter().map(|found| found.channel.clone()).collect(),
        conditions: view
            .conditions
            .iter()
            .filter_map(|found| {
                Some(ConditionInput {
                    kind: ConditionKind::parse(&found.kind)?,
                    operator: Operator::parse(&found.operator)?,
                    values: serde_json::from_str(&found.values).unwrap_or_default(),
                })
            })
            .collect(),
        schedules: view
            .schedules
            .iter()
            .map(|found| WindowInput {
                weekdays: (1..=7u8).filter(|day| found.weekdays & (1 << (day - 1)) != 0).collect(),
                start_minute: found.start_minute,
                end_minute: found.end_minute,
            })
            .collect(),
        tiers: view
            .tiers
            .iter()
            .filter_map(|found| {
                Some(TierInput {
                    threshold_kind: ThresholdKind::parse(&found.threshold_kind)?,
                    threshold: found.threshold,
                    value_bp: found.value_bp,
                    value: money(found.value_minor, currency),
                })
            })
            .collect(),
        gift_options: view
            .gifts
            .iter()
            .map(|found| GiftOptionInput {
                variant_id: found.variant_id,
                stock_limit: found.stock_limit,
            })
            .collect(),
        funding: view
            .funding
            .iter()
            .filter_map(|found| {
                Some(FundingInput {
                    payer_kind: Payer::parse(&found.payer_kind)?,
                    payer_org_id: found.payer_org_id,
                    share_bp: found.share_bp,
                })
            })
            .collect(),
    }
}

/// Sau khi bật chỉ được: kéo dài `ends_at`, tăng (hay bỏ) giới hạn lượt / ngày / ngân sách /
/// số voucher, sửa tiêu đề và điều kiện người mua đọc.
pub(crate) fn check_running_change(
    current: &PromotionInput,
    next: &PromotionInput,
) -> Result<(), Error> {
    let raised = |old: Option<i64>, new: Option<i64>| match (old, new) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(old), Some(new)) => new >= old,
    };
    let minor = |value: &Option<Money>| value.map(Money::minor);
    let mut allowed = current.clone();
    allowed.ends_at = next.ends_at;
    allowed.usage_limit = next.usage_limit;
    allowed.daily_usage_limit = next.daily_usage_limit;
    allowed.voucher_quota = next.voucher_quota;
    allowed.budget = next.budget;
    allowed.title = next.title.clone();
    allowed.terms = next.terms.clone();
    if allowed != *next
        || next.ends_at < current.ends_at
        || !raised(current.usage_limit, next.usage_limit)
        || !raised(current.daily_usage_limit, next.daily_usage_limit)
        || !raised(current.voucher_quota, next.voucher_quota)
        || !raised(minor(&current.budget), minor(&next.budget))
    {
        return Err(locked_after_start());
    }
    Ok(())
}

/// Ghi chương trình mới (dòng chính, bản dịch, phần con).
pub(crate) async fn insert_promotion(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
    org: OrgId,
    currency: Currency,
    input: &PromotionInput,
    actor: &Actor,
) -> Result<(), Error> {
    let at = now();
    let fields = Fields::of(currency, input);
    let row = promotion::Model {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        org_id: org.as_uuid(),
        kind: fields.kind,
        scope: fields.scope,
        trigger: fields.trigger,
        status: "draft".to_owned(),
        currency: fields.currency,
        value_bp: fields.value_bp,
        value_minor: fields.value_minor,
        min_order_minor: fields.min_order_minor,
        min_quantity: fields.min_quantity,
        max_discount_minor: fields.max_discount_minor,
        buy_quantity: fields.buy_quantity,
        get_quantity: fields.get_quantity,
        reward_selection: fields.reward_selection,
        reward_value_bp: fields.reward_value_bp,
        max_applications: fields.max_applications,
        bundle_quantity: fields.bundle_quantity,
        bundle_price_minor: fields.bundle_price_minor,
        max_add_on_quantity: fields.max_add_on_quantity,
        gift_quantity: fields.gift_quantity,
        first_order_only: fields.first_order_only,
        starts_at: fields.starts_at,
        ends_at: fields.ends_at,
        priority: fields.priority,
        exclusivity: fields.exclusivity,
        combines_with: fields.combines_with,
        stop_after: fields.stop_after,
        usage_limit: fields.usage_limit,
        usage_count: 0,
        per_customer_limit: fields.per_customer_limit,
        per_customer_period: fields.per_customer_period,
        daily_usage_limit: fields.daily_usage_limit,
        budget_minor: fields.budget_minor,
        budget_used_minor: 0,
        return_usage_on_cancel: fields.return_usage_on_cancel,
        gift_return_policy: fields.gift_return_policy,
        program_kind: fields.program_kind,
        voucher_quota: fields.voucher_quota,
        issued_count: 0,
        per_user_claim_limit: fields.per_user_claim_limit,
        voucher_valid_days: fields.voucher_valid_days,
        claimable: fields.claimable,
        claim_requires_verified_phone: fields.claim_requires_verified_phone,
        public: fields.public,
        version: 0,
        created_by: actor.user_id,
        created_at: at,
        updated_at: at,
        activated_at: None,
    };
    transaction.insert(row).exec().await?;
    transaction
        .insert(translation::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            promotion_id: id,
            locale: autoxide_kernel::i18n::canonical_locale(&input.locale).unwrap_or_default(),
            title: input.title.trim().to_owned(),
            terms: input.terms.clone(),
        })
        .exec()
        .await?;
    replace_children(transaction, tenant, id, org, input).await
}

/// Các cột lấy từ đầu vào (tạo và sửa ghi cùng một bộ).
struct Fields {
    kind: String,
    scope: String,
    trigger: String,
    currency: String,
    value_bp: Option<i32>,
    value_minor: Option<i64>,
    min_order_minor: Option<i64>,
    min_quantity: Option<i32>,
    max_discount_minor: Option<i64>,
    buy_quantity: Option<i32>,
    get_quantity: Option<i32>,
    reward_selection: Option<String>,
    reward_value_bp: Option<i32>,
    max_applications: Option<i32>,
    bundle_quantity: Option<i32>,
    bundle_price_minor: Option<i64>,
    max_add_on_quantity: Option<i32>,
    gift_quantity: Option<i32>,
    first_order_only: bool,
    starts_at: autoxide_kernel::time::Timestamp,
    ends_at: autoxide_kernel::time::Timestamp,
    priority: i32,
    exclusivity: String,
    combines_with: String,
    stop_after: bool,
    usage_limit: Option<i64>,
    per_customer_limit: Option<i64>,
    per_customer_period: String,
    daily_usage_limit: Option<i64>,
    budget_minor: Option<i64>,
    return_usage_on_cancel: bool,
    gift_return_policy: String,
    program_kind: String,
    voucher_quota: Option<i64>,
    per_user_claim_limit: Option<i32>,
    voucher_valid_days: Option<i32>,
    claimable: bool,
    claim_requires_verified_phone: bool,
    public: bool,
}

impl Fields {
    fn of(currency: Currency, input: &PromotionInput) -> Self {
        let minor = |value: &Option<Money>| value.map(Money::minor);
        Fields {
            kind: input.kind.as_str().to_owned(),
            scope: input.scope().as_str().to_owned(),
            trigger: input.trigger().as_str().to_owned(),
            currency: currency.code().to_owned(),
            value_bp: input.value_bp,
            value_minor: minor(&input.value),
            min_order_minor: minor(&input.min_order),
            min_quantity: input.min_quantity,
            max_discount_minor: minor(&input.max_discount),
            buy_quantity: input.buy_quantity,
            get_quantity: input.get_quantity,
            reward_selection: input.reward_selection.map(|found| found.as_str().to_owned()),
            reward_value_bp: input.reward_value_bp,
            max_applications: input.max_applications,
            bundle_quantity: input.bundle_quantity,
            bundle_price_minor: minor(&input.bundle_price),
            max_add_on_quantity: input.max_add_on_quantity,
            gift_quantity: input.gift_quantity,
            first_order_only: input.first_order_only,
            starts_at: micros(input.starts_at),
            ends_at: micros(input.ends_at),
            priority: input.priority,
            exclusivity: input.exclusivity.unwrap_or(Exclusivity::None).as_str().to_owned(),
            combines_with: input.combines_with(),
            stop_after: input.stop_after,
            usage_limit: input.usage_limit,
            per_customer_limit: input.per_customer_limit,
            per_customer_period: input
                .per_customer_period
                .unwrap_or(Period::Lifetime)
                .as_str()
                .to_owned(),
            daily_usage_limit: input.daily_usage_limit,
            budget_minor: minor(&input.budget),
            return_usage_on_cancel: input.return_usage_on_cancel.unwrap_or(true),
            gift_return_policy: input
                .gift_return_policy
                .unwrap_or(GiftPolicy::ReturnGift)
                .as_str()
                .to_owned(),
            program_kind: input.program_kind.unwrap_or(ProgramKind::Regular).as_str().to_owned(),
            voucher_quota: input.voucher_quota,
            per_user_claim_limit: input.per_user_claim_limit,
            voucher_valid_days: input.voucher_valid_days,
            claimable: input.claimable,
            claim_requires_verified_phone: input.claim_requires_verified_phone,
            public: input.public,
        }
    }
}

/// Sửa dòng chính và thay phần con theo đầu vào mới.
pub(crate) async fn update_promotion(
    transaction: &TenantTx,
    tenant: &TenantContext,
    before: &PromotionView,
    currency: Currency,
    input: &PromotionInput,
) -> Result<(), Error> {
    use promotion::Model as P;
    let fields = Fields::of(currency, input);
    transaction
        .update::<P>()
        .set(P::KIND, fields.kind)
        .set(P::SCOPE, fields.scope)
        .set(P::TRIGGER, fields.trigger)
        .set(P::CURRENCY, fields.currency)
        .set(P::VALUE_BP, fields.value_bp)
        .set(P::VALUE_MINOR, fields.value_minor)
        .set(P::MIN_ORDER_MINOR, fields.min_order_minor)
        .set(P::MIN_QUANTITY, fields.min_quantity)
        .set(P::MAX_DISCOUNT_MINOR, fields.max_discount_minor)
        .set(P::BUY_QUANTITY, fields.buy_quantity)
        .set(P::GET_QUANTITY, fields.get_quantity)
        .set(P::REWARD_SELECTION, fields.reward_selection)
        .set(P::REWARD_VALUE_BP, fields.reward_value_bp)
        .set(P::MAX_APPLICATIONS, fields.max_applications)
        .set(P::BUNDLE_QUANTITY, fields.bundle_quantity)
        .set(P::BUNDLE_PRICE_MINOR, fields.bundle_price_minor)
        .set(P::MAX_ADD_ON_QUANTITY, fields.max_add_on_quantity)
        .set(P::GIFT_QUANTITY, fields.gift_quantity)
        .set(P::FIRST_ORDER_ONLY, fields.first_order_only)
        .set(P::STARTS_AT, fields.starts_at)
        .set(P::ENDS_AT, fields.ends_at)
        .set(P::PRIORITY, fields.priority)
        .set(P::EXCLUSIVITY, fields.exclusivity)
        .set(P::COMBINES_WITH, fields.combines_with)
        .set(P::STOP_AFTER, fields.stop_after)
        .set(P::USAGE_LIMIT, fields.usage_limit)
        .set(P::PER_CUSTOMER_LIMIT, fields.per_customer_limit)
        .set(P::PER_CUSTOMER_PERIOD, fields.per_customer_period)
        .set(P::DAILY_USAGE_LIMIT, fields.daily_usage_limit)
        .set(P::BUDGET_MINOR, fields.budget_minor)
        .set(P::RETURN_USAGE_ON_CANCEL, fields.return_usage_on_cancel)
        .set(P::GIFT_RETURN_POLICY, fields.gift_return_policy)
        .set(P::PROGRAM_KIND, fields.program_kind)
        .set(P::VOUCHER_QUOTA, fields.voucher_quota)
        .set(P::PER_USER_CLAIM_LIMIT, fields.per_user_claim_limit)
        .set(P::VOUCHER_VALID_DAYS, fields.voucher_valid_days)
        .set(P::CLAIMABLE, fields.claimable)
        .set(P::CLAIM_REQUIRES_VERIFIED_PHONE, fields.claim_requires_verified_phone)
        .set(P::PUBLIC, fields.public)
        .set(P::UPDATED_AT, now())
        .filter(P::ID.eq(before.row.id))
        .exec()
        .await?;
    let locale = autoxide_kernel::i18n::canonical_locale(&input.locale).unwrap_or_default();
    put_translation(transaction, tenant, before, &locale, input.title.trim(), &input.terms).await?;
    replace_children(transaction, tenant, before.row.id, OrgId::from_uuid(before.row.org_id), input)
        .await
}

/// Thay nhóm khách, kênh, điều kiện, khung giờ, bậc, quà, người trả tiền.
async fn replace_children(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
    org: OrgId,
    input: &PromotionInput,
) -> Result<(), Error> {
    let tenant_id = TenantKey::new(tenant.id());
    macro_rules! clear {
        ($module:ident) => {
            transaction
                .delete::<$module::Model>()
                .filter($module::Model::PROMOTION_ID.eq(id))
                .exec()
                .await?;
        };
    }
    clear!(customer_group);
    clear!(channel);
    clear!(condition);
    clear!(schedule);
    clear!(tier);
    clear!(funding);
    // Quà: giữ số đã dùng của quà còn trong danh sách.
    let used: Vec<gift_option::Model> = transaction
        .find::<gift_option::Model>()
        .filter(gift_option::Model::PROMOTION_ID.eq(id))
        .all()
        .await?;
    clear!(gift_option);
    let groups: std::collections::BTreeSet<Uuid> = input.customer_groups.iter().copied().collect();
    for group in groups {
        transaction
            .insert(customer_group::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                group_id: group,
            })
            .exec()
            .await?;
    }
    let channels: std::collections::BTreeSet<&String> = input.channels.iter().collect();
    for name in channels {
        transaction
            .insert(channel::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                channel: name.clone(),
            })
            .exec()
            .await?;
    }
    for found in &input.conditions {
        transaction
            .insert(condition::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                kind: found.kind.as_str().to_owned(),
                operator: found.operator.as_str().to_owned(),
                values: serde_json::to_string(&found.values).unwrap_or_else(|_| "[]".to_owned()),
            })
            .exec()
            .await?;
    }
    for window in &input.schedules {
        transaction
            .insert(schedule::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                weekdays: weekday_mask(&window.weekdays),
                start_minute: window.start_minute,
                end_minute: window.end_minute,
            })
            .exec()
            .await?;
    }
    for found in &input.tiers {
        transaction
            .insert(tier::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                threshold_kind: found.threshold_kind.as_str().to_owned(),
                threshold: found.threshold,
                value_bp: found.value_bp,
                value_minor: found.value.map(Money::minor),
            })
            .exec()
            .await?;
    }
    for gift in &input.gift_options {
        let used = used
            .iter()
            .find(|found| found.variant_id == gift.variant_id)
            .map_or(0, |found| found.quantity_used);
        transaction
            .insert(gift_option::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                variant_id: gift.variant_id,
                stock_limit: gift.stock_limit,
                quantity_used: used,
            })
            .exec()
            .await?;
    }
    // Mặc định: nút chạy chương trình trả 100%.
    let shares = if input.funding.is_empty() {
        vec![FundingInput {
            payer_kind: Payer::Seller,
            payer_org_id: Some(org.as_uuid()),
            share_bp: 10_000,
        }]
    } else {
        input.funding.clone()
    };
    for share in shares {
        transaction
            .insert(funding::Model {
                id: Uuid::now_v7(),
                tenant_id,
                promotion_id: id,
                payer_kind: share.payer_kind.as_str().to_owned(),
                payer_org_id: share.payer_org_id,
                share_bp: share.share_bp,
            })
            .exec()
            .await?;
    }
    Ok(())
}

/// Xoá chương trình `draft` và mọi phần con.
pub(crate) async fn delete_promotion(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    macro_rules! clear {
        ($module:ident) => {
            transaction
                .delete::<$module::Model>()
                .filter($module::Model::PROMOTION_ID.eq(id))
                .exec()
                .await?;
        };
    }
    clear!(translation);
    clear!(target);
    clear!(customer_group);
    clear!(channel);
    clear!(condition);
    clear!(schedule);
    clear!(tier);
    clear!(gift_option);
    clear!(flash_item);
    clear!(funding);
    use crate::entity::code;
    clear!(code);
    transaction.delete::<promotion::Model>().filter(promotion::Model::ID.eq(id)).exec().await?;
    Ok(())
}

/// Đặt bản dịch của `locale`.
pub(crate) async fn put_translation(
    transaction: &TenantTx,
    tenant: &TenantContext,
    view: &PromotionView,
    locale: &str,
    title: &str,
    terms: &str,
) -> Result<(), Error> {
    match view.texts.iter().find(|text| text.locale == locale) {
        Some(found) => {
            transaction
                .update::<translation::Model>()
                .set(translation::Model::TITLE, title.to_owned())
                .set(translation::Model::TERMS, terms.to_owned())
                .filter(translation::Model::ID.eq(found.id))
                .exec()
                .await?;
        }
        None => {
            transaction
                .insert(translation::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    promotion_id: view.row.id,
                    locale: locale.to_owned(),
                    title: title.to_owned(),
                    terms: terms.to_owned(),
                })
                .exec()
                .await?;
        }
    }
    Ok(())
}

/// Thay mục tiêu.
pub(crate) async fn put_targets(
    transaction: &TenantTx,
    tenant: &TenantContext,
    view: &PromotionView,
    targets: &[TargetInput],
) -> Result<(), Error> {
    transaction
        .delete::<target::Model>()
        .filter(target::Model::PROMOTION_ID.eq(view.row.id))
        .exec()
        .await?;
    let mut seen = std::collections::BTreeSet::new();
    for found in targets {
        let role = found.role.unwrap_or(Role::Condition);
        if !seen.insert((found.target_type, found.target_id, role)) {
            continue;
        }
        transaction
            .insert(target::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                promotion_id: view.row.id,
                target_type: found.target_type.as_str().to_owned(),
                target_id: found.target_id,
                role: role.as_str().to_owned(),
            })
            .exec()
            .await?;
    }
    Ok(())
}

/// Thay giá flash sale / giá mua kèm.
pub(crate) async fn put_flash_items(
    transaction: &TenantTx,
    tenant: &TenantContext,
    view: &PromotionView,
    items: &[FlashItemInput],
) -> Result<(), Error> {
    transaction
        .delete::<flash_item::Model>()
        .filter(flash_item::Model::PROMOTION_ID.eq(view.row.id))
        .exec()
        .await?;
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        if !seen.insert(item.variant_id) {
            continue;
        }
        transaction
            .insert(flash_item::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                promotion_id: view.row.id,
                variant_id: item.variant_id,
                sale_price_minor: item.sale_price_minor,
                value_bp: item.value_bp,
                quantity_limit: item.quantity_limit,
                quantity_used: 0,
                per_customer_quantity_limit: item.per_customer_quantity_limit,
            })
            .exec()
            .await?;
    }
    Ok(())
}

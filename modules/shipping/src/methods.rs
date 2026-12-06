//! Phương thức giao, bậc phí, điểm nhận tại cửa hàng (bước 44 mục 2). Mỗi phương thức thuộc một nút;
//! đọc / ghi kiểm `shipping.settings.manage` ở nút đó. Vùng ở `settings.rs`.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{
    AcceptedBy, Col, Queries, Tenant, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use uuid::Uuid;

use crate::api::MethodKind;
use crate::entity::{MethodRow, PickupPointRow, RateRow};
use crate::errors;
use crate::permissions::SETTINGS_MANAGE;
use crate::service::{ShippingService, check_length, now};
use crate::settings::{
    MethodFields, MethodView, PickupInput, RateInput, check_overlaps, default_org, fail_if_any,
    find_method, find_zone, readable, writable,
};

impl ShippingService {
    // ---- Phương thức ----------------------------------------------------------------------

    pub(crate) async fn list_methods(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<MethodRow>, Error> {
        let read = tenant.db().read();
        let mut select = read.find::<MethodRow>().filter(principal.scope(
            &SETTINGS_MANAGE,
            MethodRow::ORG_ID,
            None::<Col<MethodRow, Uuid>>,
        )?);
        if let Some(org) = org {
            select = select.filter(MethodRow::ORG_ID.eq(org));
        }
        select.page(MethodRow::ID, page).await
    }

    pub(crate) async fn get_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<MethodView, Error> {
        let read = tenant.db().read();
        let method = find_method(&read, id).await?;
        readable(principal, &read, &SETTINGS_MANAGE, method.org_id, || {
            errors::method_not_found(id)
        })
        .await?;
        view_of(&read, method).await
    }

    pub(crate) async fn create_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        fields: MethodFields,
    ) -> Result<MethodView, Error> {
        let org = match fields.org_id {
            Some(org) => org,
            None => default_org(tenant, principal, &SETTINGS_MANAGE)?.as_uuid(),
        };
        let at = now();
        let blank = MethodRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            code: String::new(),
            kind: String::new(),
            names: "{}".to_owned(),
            active: true,
            position: 0,
            carrier_account_id: None,
            service_code: None,
            free_over_minor: None,
            handling_fee_minor: 0,
            currency: String::new(),
            tax_category: "vat.standard".to_owned(),
            volumetric_divisor: 6000,
            default_item_weight_grams: None,
            countries: "[\"VN\"]".to_owned(),
            estimated_min_days: None,
            estimated_max_days: None,
            calendar_id: None,
            cutoff_minute: None,
            same_day: false,
            hold_days: None,
            auto_book: false,
            created_at: at,
            updated_at: at,
        };
        let row = apply(blank, fields, true)?;
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(
                &transaction,
                &SETTINGS_MANAGE,
                OrgTarget::new(OrgId::from_uuid(org), None),
            )
            .await?;
        match transaction.insert(row.clone()).exec().await {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => {
                return Err(errors::method_code_taken(&row.code));
            }
            Err(error) => return Err(error),
        }
        transaction.commit().await?;
        Ok(MethodView { method: row, rates: Vec::new(), pickup_points: Vec::new() })
    }

    pub(crate) async fn update_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fields: MethodFields,
    ) -> Result<MethodView, Error> {
        let transaction = tenant.db().begin_write().await?;
        let current = find_method(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, current.org_id, || {
            errors::method_not_found(id)
        })
        .await?;
        let mut row = apply(current, fields, false)?;
        row.updated_at = now();
        // Ghi mọi cột đổi được: `apply` đã dựng lại toàn bộ dòng.
        save(&transaction, &row).await?;
        let view = view_of(&transaction, row).await?;
        transaction.commit().await?;
        Ok(view)
    }

    pub(crate) async fn delete_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let current = find_method(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, current.org_id, || {
            errors::method_not_found(id)
        })
        .await?;
        transaction.delete::<RateRow>().filter(RateRow::METHOD_ID.eq(id)).exec().await?;
        transaction
            .delete::<PickupPointRow>()
            .filter(PickupPointRow::METHOD_ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<MethodRow>().filter(MethodRow::ID.eq(id)).exec().await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Thay toàn bộ bậc phí của phương thức. Vùng phải đọc được; bậc chồng nhau bị từ chối.
    pub(crate) async fn put_rates(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        rates: Vec<RateInput>,
    ) -> Result<MethodView, Error> {
        let mut problems = Vec::new();
        for (index, input) in rates.iter().enumerate() {
            if input.min_weight_grams < 0 {
                problems.push(FieldError::new(
                    format!("rates[{index}].min_weight_grams"),
                    "range",
                    "must be 0 or more",
                ));
            }
            if input.max_weight_grams.is_some_and(|max| max <= input.min_weight_grams) {
                problems.push(FieldError::new(
                    format!("rates[{index}].max_weight_grams"),
                    "range",
                    "must be more than `min_weight_grams`",
                ));
            }
            if input.max_side_mm.is_some_and(|side| side <= 0) {
                problems.push(FieldError::new(
                    format!("rates[{index}].max_side_mm"),
                    "range",
                    "must be more than 0",
                ));
            }
            if input.amount.is_negative() {
                problems.push(FieldError::new(
                    format!("rates[{index}].amount"),
                    "range",
                    "must be 0 or more",
                ));
            }
            if input.step_grams.is_some() != input.step_amount.is_some()
                || input.step_grams.is_some_and(|step| step <= 0)
            {
                problems.push(FieldError::new(
                    format!("rates[{index}].step_grams"),
                    "step",
                    "give both `step_grams` (more than 0) and `step_amount`, or neither",
                ));
            }
        }
        fail_if_any(problems)?;
        check_overlaps(&rates)?;

        let transaction = tenant.db().begin_write().await?;
        let method = find_method(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, method.org_id, || {
            errors::method_not_found(id)
        })
        .await?;
        let mut problems = Vec::new();
        for (index, input) in rates.iter().enumerate() {
            for (field, money) in
                [("amount", Some(input.amount)), ("step_amount", input.step_amount)]
            {
                if let Some(money) = money
                    && money.currency().code() != method.currency
                {
                    problems.push(
                        FieldError::new(
                            format!("rates[{index}].{field}"),
                            "currency",
                            "must be in {currency}",
                        )
                        .with_param("currency", &method.currency),
                    );
                }
            }
        }
        fail_if_any(problems)?;
        let zone_ids: BTreeSet<Uuid> = rates.iter().map(|input| input.zone_id).collect();
        for zone_id in &zone_ids {
            let zone = find_zone(&transaction, *zone_id).await?;
            readable(principal, &transaction, &SETTINGS_MANAGE, zone.org_id, || {
                errors::zone_not_found(*zone_id)
            })
            .await?;
        }
        transaction.delete::<RateRow>().filter(RateRow::METHOD_ID.eq(id)).exec().await?;
        transaction
            .insert_many(rates.iter().map(|input| RateRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                method_id: id,
                zone_id: input.zone_id,
                min_weight_grams: input.min_weight_grams,
                max_weight_grams: input.max_weight_grams,
                max_side_mm: input.max_side_mm,
                amount_minor: input.amount.minor(),
                currency: method.currency.clone(),
                step_grams: input.step_grams,
                step_amount_minor: input.step_amount.map(Money::minor),
            }))
            .exec()
            .await?;
        let view = view_of(&transaction, method).await?;
        transaction.commit().await?;
        Ok(view)
    }

    /// Thay toàn bộ điểm nhận của phương thức nhận tại cửa hàng. Mỗi cửa hàng phải thuộc nhánh của
    /// nút sở hữu phương thức.
    pub(crate) async fn put_pickup_points(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        points: Vec<PickupInput>,
    ) -> Result<MethodView, Error> {
        let mut problems = Vec::new();
        let mut seen = BTreeSet::new();
        for (index, point) in points.iter().enumerate() {
            check_length(
                &mut problems,
                &format!("pickup_points[{index}].instructions"),
                &point.instructions,
                0,
                2000,
            );
            if !(0..=720).contains(&point.prep_hours) {
                problems.push(FieldError::new(
                    format!("pickup_points[{index}].prep_hours"),
                    "range",
                    "must be 0 to 720",
                ));
            }
            if !seen.insert(point.org_id) {
                problems.push(FieldError::new(
                    format!("pickup_points[{index}].org_id"),
                    "duplicate",
                    "is listed twice",
                ));
            }
        }
        fail_if_any(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let method = find_method(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, method.org_id, || {
            errors::method_not_found(id)
        })
        .await?;
        if method.kind != MethodKind::Pickup.as_str() {
            return Err(errors::not_pickup_method());
        }
        let owner = OrgId::from_uuid(method.org_id);
        let mut problems = Vec::new();
        for (index, point) in points.iter().enumerate() {
            let store = OrgId::from_uuid(point.org_id);
            if store != owner
                && !OrgTree::is_within(&transaction, tenant.id(), store, &[owner]).await?
            {
                problems.push(FieldError::new(
                    format!("pickup_points[{index}].org_id"),
                    "org_outside",
                    "must be the unit of the method or a unit below it",
                ));
            }
        }
        fail_if_any(problems)?;
        transaction
            .delete::<PickupPointRow>()
            .filter(PickupPointRow::METHOD_ID.eq(id))
            .exec()
            .await?;
        transaction
            .insert_many(points.iter().map(|point| PickupPointRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                method_id: id,
                org_id: point.org_id,
                instructions: point.instructions.trim().to_owned(),
                prep_hours: point.prep_hours,
            }))
            .exec()
            .await?;
        let view = view_of(&transaction, method).await?;
        transaction.commit().await?;
        Ok(view)
    }
}

/// Áp `fields` lên `row` và kiểm toàn bộ dòng. `creating`: `code`, `kind`, `names`, `currency`
/// bắt buộc; khi sửa thì không đổi được `code`, `kind`, `org_id`, `currency`.
fn apply(mut row: MethodRow, fields: MethodFields, creating: bool) -> Result<MethodRow, Error> {
    let mut problems = Vec::new();
    let immutable = |problems: &mut Vec<FieldError>, field: &str| {
        problems.push(FieldError::new(
            field,
            "immutable",
            "cannot be changed; create another method",
        ));
    };
    match (creating, fields.code) {
        (true, Some(code)) => {
            let code = code.trim().to_owned();
            if !autoxide_kernel::unstable::slug::is_valid(&code) || code.len() > 64 {
                problems.push(FieldError::new(
                    "code",
                    "code",
                    "must be 1 to 64 lower-case letters, digits and `-`, like `standard`",
                ));
            }
            row.code = code;
        }
        (true, None) => problems.push(FieldError::new("code", "required", "is required")),
        (false, Some(_)) => immutable(&mut problems, "code"),
        (false, None) => {}
    }
    match (creating, fields.kind) {
        (true, Some(kind)) => row.kind = kind.as_str().to_owned(),
        (true, None) => problems.push(FieldError::new("kind", "required", "is required")),
        (false, Some(_)) => immutable(&mut problems, "kind"),
        (false, None) => {}
    }
    match (creating, fields.currency) {
        (true, Some(code)) => match Currency::parse(code.trim()) {
            Ok(currency) => row.currency = currency.code().to_owned(),
            Err(_) => problems.push(FieldError::new(
                "currency",
                "currency",
                "must be an ISO 4217 code like `VND`",
            )),
        },
        (true, None) => problems.push(FieldError::new("currency", "required", "is required")),
        (false, Some(_)) => immutable(&mut problems, "currency"),
        (false, None) => {}
    }
    if !creating && fields.org_id.is_some() {
        immutable(&mut problems, "org_id");
    }
    if let Some(names) = fields.names {
        let names: BTreeMap<String, String> = names
            .into_iter()
            .map(|(locale, name)| (locale.trim().to_owned(), name.trim().to_owned()))
            .filter(|(locale, _)| !locale.is_empty())
            .collect();
        for (locale, name) in &names {
            check_length(&mut problems, &format!("names.{locale}"), name, 1, 200);
        }
        row.names = serde_json::to_string(&names).unwrap_or_else(|_| "{}".to_owned());
    }
    if row.names == "{}" {
        problems.push(FieldError::new(
            "names",
            "required",
            "give the name in at least one language",
        ));
    }
    if let Some(active) = fields.active {
        row.active = active;
    }
    if let Some(position) = fields.position {
        row.position = position;
    }
    if let Some(account) = fields.carrier_account_id {
        row.carrier_account_id = account;
    }
    if let Some(service) = fields.service_code {
        row.service_code =
            service.map(|code| code.trim().to_owned()).filter(|code| !code.is_empty());
    }
    let currency = row.currency.clone();
    let money = |problems: &mut Vec<FieldError>, field: &str, value: Money| -> i64 {
        if value.currency().code() != currency && !currency.is_empty() {
            problems.push(
                FieldError::new(field, "currency", "must be in {currency}")
                    .with_param("currency", &currency),
            );
        }
        if value.is_negative() {
            problems.push(FieldError::new(field, "range", "must be 0 or more"));
        }
        value.minor()
    };
    if let Some(free_over) = fields.free_over {
        row.free_over_minor = free_over.map(|value| money(&mut problems, "free_over", value));
    }
    if let Some(fee) = fields.handling_fee {
        row.handling_fee_minor = money(&mut problems, "handling_fee", fee);
    }
    if let Some(category) = fields.tax_category {
        let category = category.trim().to_owned();
        check_length(&mut problems, "tax_category", &category, 1, 64);
        row.tax_category = category;
    }
    if let Some(divisor) = fields.volumetric_divisor {
        if !(1000..=10_000).contains(&divisor) {
            problems.push(FieldError::new("volumetric_divisor", "range", "must be 1000 to 10000"));
        }
        row.volumetric_divisor = divisor;
    }
    if let Some(weight) = fields.default_item_weight_grams {
        if weight.is_some_and(|grams| grams <= 0) {
            problems.push(FieldError::new(
                "default_item_weight_grams",
                "range",
                "must be more than 0",
            ));
        }
        row.default_item_weight_grams = weight;
    }
    if let Some(countries) = fields.countries {
        let mut codes = BTreeSet::new();
        for (index, code) in countries.iter().enumerate() {
            let code = code.trim().to_ascii_uppercase();
            if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_uppercase()) {
                problems.push(FieldError::new(
                    format!("countries[{index}]"),
                    "country",
                    "must be a two-letter country code",
                ));
            }
            codes.insert(code);
        }
        if codes.is_empty() {
            problems.push(FieldError::new("countries", "required", "list at least one country"));
        }
        row.countries = serde_json::to_string(&codes).unwrap_or_else(|_| "[\"VN\"]".to_owned());
    }
    if let Some(days) = fields.estimated_days {
        if let Some((min, max)) = days
            && (min < 0 || max < min || max > 365)
        {
            problems.push(FieldError::new(
                "estimated_days",
                "range",
                "must be 0 to 365 days, the minimum first",
            ));
        }
        row.estimated_min_days = days.map(|(min, _)| min);
        row.estimated_max_days = days.map(|(_, max)| max);
    }
    if let Some(calendar) = fields.calendar_id {
        row.calendar_id = calendar;
    }
    if let Some(cutoff) = fields.cutoff_minute {
        if cutoff.is_some_and(|minute| !(0..1440).contains(&minute)) {
            problems.push(FieldError::new(
                "cutoff_minute",
                "range",
                "must be 0 to 1439 (minutes after midnight)",
            ));
        }
        row.cutoff_minute = cutoff;
    }
    if let Some(same_day) = fields.same_day {
        row.same_day = same_day;
    }
    if let Some(hold) = fields.hold_days {
        if hold.is_some_and(|days| !(1..=60).contains(&days)) {
            problems.push(FieldError::new("hold_days", "range", "must be 1 to 60"));
        }
        row.hold_days = hold;
    }
    if let Some(auto_book) = fields.auto_book {
        row.auto_book = auto_book;
    }
    if row.kind == MethodKind::Carrier.as_str() && row.carrier_account_id.is_none() {
        problems.push(FieldError::new(
            "carrier_account_id",
            "required",
            "is required for a `carrier` method",
        ));
    }
    fail_if_any(problems)?;
    Ok(row)
}

/// Ghi mọi cột đổi được của phương thức (`id`, `tenant_id`, `created_at` giữ nguyên).
async fn save(transaction: &TenantTx, row: &MethodRow) -> Result<(), Error> {
    transaction
        .update::<MethodRow>()
        .set(MethodRow::ORG_ID, row.org_id)
        .set(MethodRow::CODE, row.code.clone())
        .set(MethodRow::KIND, row.kind.clone())
        .set(MethodRow::NAMES, row.names.clone())
        .set(MethodRow::ACTIVE, row.active)
        .set(MethodRow::POSITION, row.position)
        .set(MethodRow::CARRIER_ACCOUNT_ID, row.carrier_account_id)
        .set(MethodRow::SERVICE_CODE, row.service_code.clone())
        .set(MethodRow::FREE_OVER_MINOR, row.free_over_minor)
        .set(MethodRow::HANDLING_FEE_MINOR, row.handling_fee_minor)
        .set(MethodRow::CURRENCY, row.currency.clone())
        .set(MethodRow::TAX_CATEGORY, row.tax_category.clone())
        .set(MethodRow::VOLUMETRIC_DIVISOR, row.volumetric_divisor)
        .set(MethodRow::DEFAULT_ITEM_WEIGHT_GRAMS, row.default_item_weight_grams)
        .set(MethodRow::COUNTRIES, row.countries.clone())
        .set(MethodRow::ESTIMATED_MIN_DAYS, row.estimated_min_days)
        .set(MethodRow::ESTIMATED_MAX_DAYS, row.estimated_max_days)
        .set(MethodRow::CALENDAR_ID, row.calendar_id)
        .set(MethodRow::CUTOFF_MINUTE, row.cutoff_minute)
        .set(MethodRow::SAME_DAY, row.same_day)
        .set(MethodRow::HOLD_DAYS, row.hold_days)
        .set(MethodRow::AUTO_BOOK, row.auto_book)
        .set(MethodRow::UPDATED_AT, row.updated_at)
        .filter(MethodRow::ID.eq(row.id))
        .exec()
        .await?;
    Ok(())
}

async fn view_of<H: Queries>(db: &H, method: MethodRow) -> Result<MethodView, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let rates = db
        .find::<RateRow>()
        .filter(RateRow::METHOD_ID.eq(method.id))
        .order_asc(RateRow::ZONE_ID)
        .order_asc(RateRow::MIN_WEIGHT_GRAMS)
        .all()
        .await?;
    let pickup_points = db
        .find::<PickupPointRow>()
        .filter(PickupPointRow::METHOD_ID.eq(method.id))
        .order_asc(PickupPointRow::ID)
        .all()
        .await?;
    Ok(MethodView { method, rates, pickup_points })
}

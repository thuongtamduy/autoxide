//! Chứng từ nháp: lập (thuế tính sẵn qua `TaxEngine`), sửa, xoá, đọc. Nháp không có số; số chỉ cấp
//! khi phát hành ([`crate::issue`]).

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::decimal::{Decimal, Rounding, to_column};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::reference::{self, Reference, Submitted};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Buyer, Document, KINDS, NewDocument, NewDocumentLine, is_sales_kind};
use crate::entity::{document, line};
use crate::permissions::{READ, WRITE};
use crate::service::{
    InvoicesService, describe, describe_fresh, document_not_found, fresh, next_version, not_draft,
    now, retention_hold, submit_once, valid_tax_code,
};

/// Một dòng đã tính.
#[derive(Debug, Clone)]
pub(crate) struct ComputedLine {
    pub input: NewDocumentLine,
    pub quantity: Decimal,
    pub unit_price: Money,
    pub discount: Money,
    pub net: Money,
    pub rate_percent: Option<String>,
    pub tax: Money,
    pub total: Money,
}

/// Những gì cần để tính một chứng từ.
pub(crate) struct Spec<'a> {
    /// Người bán (nút có hồ sơ thuế quyết định chế độ thuế).
    pub seller: OrgId,
    pub kind: &'a str,
    pub prices_include_tax: bool,
    pub currency: Currency,
    pub buyer: &'a Buyer,
    pub on: Date,
    pub lines: &'a [NewDocumentLine],
}

/// Chứng từ đã tính thuế.
#[derive(Debug, Clone)]
pub(crate) struct Computed {
    pub lines: Vec<ComputedLine>,
    pub subtotal: Money,
    pub tax: Money,
    pub total: Money,
    pub snapshot: Value,
}

/// Thay đổi một chứng từ nháp (`PATCH`): trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct DraftChange {
    pub buyer: Option<Buyer>,
    pub lines: Option<Vec<NewDocumentLine>>,
    pub series: Option<Option<Uuid>>,
    pub issue_date: Option<Option<Date>>,
    pub prices_include_tax: Option<bool>,
}

/// Bộ lọc danh sách chứng từ.
#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentFilter {
    pub org: Option<OrgId>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub source_module: Option<String>,
    pub source_id: Option<String>,
}

/// Kiểm người mua; lỗi vào `problems`.
pub(crate) fn check_buyer(buyer: &Buyer, kind: &str, problems: &mut Vec<FieldError>) {
    if !["consumer", "business"].contains(&buyer.kind.as_str()) {
        problems.push(FieldError::new("buyer.kind", "invalid", "must be `consumer` or `business`"));
    }
    if buyer.name.as_ref().is_some_and(|name| !(1..=200).contains(&name.chars().count())) {
        problems.push(FieldError::new("buyer.name", "length", "must be 1 to 200 characters long"));
    }
    if buyer.address.as_ref().is_some_and(|text| text.chars().count() > 400) {
        problems.push(FieldError::new(
            "buyer.address",
            "length",
            "must be at most 400 characters long",
        ));
    }
    if let Some(email) = &buyer.email {
        autoxide_kernel::email::checked(email, "buyer.email", problems);
    }
    match &buyer.tax_code {
        Some(code) if !valid_tax_code(code) => problems.push(FieldError::new(
            "buyer.tax_code",
            "format",
            "must have 10 or 13 digits (10-3), or be a 12-digit personal id",
        )),
        None if buyer.kind == "business" && kind == "vat_invoice" => problems.push(
            FieldError::new("buyer.tax_code", "required", "is required for a business buyer"),
        ),
        _ => {}
    }
}

impl InvoicesService {
    /// Tính tiền và thuế các dòng. Chỉ đọc; không gọi trong transaction ghi (`TaxEngine` đọc
    /// database điều khiển).
    pub(crate) async fn compute(
        &self,
        tenant: &TenantContext,
        spec: &Spec<'_>,
    ) -> Result<Computed, Error> {
        let Spec { seller, kind, prices_include_tax, currency, buyer, on, lines } = *spec;
        let mut problems = Vec::new();
        if lines.is_empty() || lines.len() > 1000 {
            problems.push(FieldError::new("lines", "count", "must have 1 to 1000 lines"));
        }
        let sales = is_sales_kind(kind);
        let mut computed = Vec::with_capacity(lines.len());
        for (index, item) in lines.iter().enumerate() {
            let field = |name: &str| format!("lines[{index}].{name}");
            if !["goods", "service", "note"].contains(&item.kind.as_str()) {
                problems.push(FieldError::new(
                    field("kind"),
                    "invalid",
                    "must be `goods`, `service` or `note`",
                ));
            }
            if !(1..=500).contains(&item.description.trim().chars().count()) {
                problems.push(FieldError::new(
                    field("description"),
                    "length",
                    "must be 1 to 500 characters long",
                ));
            }
            let zero = Money::zero(currency);
            if item.fixed_tax.is_some() && (item.kind == "note" || !sales) {
                problems.push(FieldError::new(
                    field("fixed_tax"),
                    "not_allowed",
                    "is only allowed on a goods or service line of a sales document",
                ));
            }
            if item.kind == "note" {
                computed.push(ComputedLine {
                    input: item.clone(),
                    quantity: Decimal::ZERO,
                    unit_price: zero,
                    discount: zero,
                    net: zero,
                    rate_percent: None,
                    tax: zero,
                    total: zero,
                });
                continue;
            }
            let quantity = item.quantity.map_or(Decimal::ONE, |quantity| quantity.0);
            if quantity <= Decimal::ZERO {
                problems.push(FieldError::new(
                    field("quantity"),
                    "range",
                    "must be greater than zero",
                ));
            }
            let Some(unit_price) = item.unit_price else {
                problems.push(FieldError::new(field("unit_price"), "required", "is required"));
                continue;
            };
            if unit_price.currency() != currency || unit_price.is_negative() {
                problems.push(FieldError::new(
                    field("unit_price"),
                    "invalid",
                    "must not be negative and must be in the document currency",
                ));
                continue;
            }
            let discount = item.discount.unwrap_or(zero);
            let gross = unit_price.apply_rate(quantity, Rounding::HalfUp)?;
            if discount.currency() != currency
                || discount.is_negative()
                || discount.minor() > gross.minor()
            {
                problems.push(FieldError::new(
                    field("discount"),
                    "range",
                    "must be between zero and the line amount, in the document currency",
                ));
                continue;
            }
            if sales && item.tax_category.is_none() {
                problems.push(FieldError::new(
                    field("tax_category"),
                    "required",
                    "is required on a sales document",
                ));
            }
            let net = gross.checked_sub(discount)?;
            let inclusive = item.prices_include_tax.unwrap_or(prices_include_tax);
            if let Some(fixed) = item.fixed_tax
                && (fixed.currency() != currency
                    || fixed.is_negative()
                    || (inclusive && fixed.minor() > net.minor()))
            {
                problems.push(FieldError::new(
                    field("fixed_tax"),
                    "range",
                    "must not be negative, must be in the document currency and, for a price that includes tax, \
                     must not exceed the line amount",
                ));
            }
            computed.push(ComputedLine {
                input: item.clone(),
                quantity,
                unit_price,
                discount,
                net,
                rate_percent: None,
                tax: zero,
                total: net,
            });
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let zero = Money::zero(currency);
        if !sales {
            let subtotal = Money::sum(currency, computed.iter().map(|line| line.net))?;
            return Ok(Computed {
                lines: computed,
                subtotal,
                tax: zero,
                total: subtotal,
                snapshot: json!({}),
            });
        }
        let jurisdiction = self
            .tax
            .profile(tenant, seller)
            .await?
            .map_or_else(|| "VN".to_owned(), |profile| profile.jurisdiction);
        let request = crate::line_tax::Request {
            jurisdiction: &jurisdiction,
            on,
            seller,
            currency,
            prices_include_tax,
            for_business: buyer.kind == "business",
        };
        let taxed =
            crate::line_tax::tax_lines(self.tax.as_ref(), tenant, &request, &mut computed).await?;
        Ok(Computed {
            lines: computed,
            subtotal: taxed.subtotal,
            tax: taxed.tax,
            total: taxed.total,
            snapshot: taxed.snapshot,
        })
    }

    /// Ghi dòng của chứng từ `document_id` (thay hết dòng cũ).
    pub(crate) async fn write_lines(
        transaction: &TenantTx,
        tenant: &TenantContext,
        document_id: Uuid,
        computed: &Computed,
    ) -> Result<(), Error> {
        transaction
            .delete::<line::Model>()
            .filter(line::Model::DOCUMENT_ID.eq(document_id))
            .exec()
            .await?;
        let rows: Vec<line::Model> = computed
            .lines
            .iter()
            .enumerate()
            .map(|(index, item)| line::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                document_id,
                line_no: i32::try_from(index + 1).unwrap_or(i32::MAX),
                kind: item.input.kind.clone(),
                item_ref: item.input.item_ref.clone(),
                description: item.input.description.trim().to_owned(),
                unit: item.input.unit.clone(),
                quantity: to_column(item.quantity),
                unit_price_minor: item.unit_price.minor(),
                discount_minor: item.discount.minor(),
                net_minor: item.net.minor(),
                tax_category: item.input.tax_category.clone(),
                rate_percent: item.rate_percent.clone(),
                tax_minor: item.tax.minor(),
                total_minor: item.total.minor(),
                tax_inclusive: item.input.prices_include_tax,
                fixed_tax_minor: item.input.fixed_tax.map(Money::minor),
            })
            .collect();
        // Danh sách rỗng thì `insert_many` không gửi gì.
        transaction.insert_many(rows).exec().await?;
        Ok(())
    }

    /// Lập chứng từ nháp (`dyn Invoices`, REST, MCP).
    pub(crate) async fn create_document(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        draft: NewDocument,
    ) -> Result<Submitted<Document>, Error> {
        self.create_inner(tenant, actor, draft, None).await
    }

    /// Ngày tính thuế của chứng từ gốc `id` (điều chỉnh, thay thế giữ thuế suất của nó): ngày lập của nó.
    pub(crate) async fn original_tax_date<H: Handle<Access = InTenant>>(
        &self,
        connection: &H,
        id: Uuid,
    ) -> Result<Option<Date>, Error> {
        Ok(connection
            .find::<document::Model>()
            .filter(document::Model::ID.eq(id))
            .one()
            .await?
            .and_then(|found| found.issue_date))
    }

    /// Lập nháp; `related`: (chứng từ gốc, `adjustment` / `replacement`, hướng).
    pub(crate) async fn create_inner(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        draft: NewDocument,
        related: Option<(Uuid, &'static str, String)>,
    ) -> Result<Submitted<Document>, Error> {
        let mut problems = Vec::new();
        if !KINDS.contains(&draft.kind.as_str()) {
            problems.push(
                FieldError::new("kind", "invalid", "must be one of {values}")
                    .with_param("values", KINDS.join(", ")),
            );
        }
        let reference = Reference::checked(&draft.reference, "reference", &mut problems);
        check_buyer(&draft.buyer, &draft.kind, &mut problems);
        if draft.on_behalf_of.is_some()
            && !is_sales_kind(&draft.kind)
            && draft.kind != "withholding_certificate"
        {
            problems.push(FieldError::new(
                "on_behalf_of_org_id",
                "kind",
                "only invoices can be issued on behalf of a seller",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some(reference) = reference else {
            return Err(Error::internal("a checked reference went missing"));
        };
        let seller = draft.on_behalf_of.unwrap_or(draft.org);
        let db = tenant.db();
        // Ngày tính thuế: điều chỉnh / thay thế theo ngày của chứng từ gốc (thuế suất của hoá đơn bị điều
        // chỉnh); không thì ngày lập đã nêu, hay hôm nay theo múi giờ của vùng thuế người bán (LG-2).
        let original_date = match &related {
            Some((original, _, _)) => self.original_tax_date(&db.read(), *original).await?,
            None => None,
        };
        let on = match (original_date, draft.issue_date) {
            (Some(day), _) | (None, Some(day)) => day,
            (None, None) => self.tax.tax_date(tenant, seller, Timestamp::now()).await?,
        };
        let computed = self
            .compute(
                tenant,
                &Spec {
                    seller,
                    kind: &draft.kind,
                    prices_include_tax: draft.prices_include_tax,
                    currency: draft.currency,
                    buyer: &draft.buyer,
                    on,
                    lines: &draft.lines,
                },
            )
            .await?;
        let fingerprint = reference::fingerprint(&json!({
            "org": draft.org.as_uuid(), "on_behalf_of": draft.on_behalf_of.map(|org| org.as_uuid()),
            "kind": draft.kind, "series": draft.series, "issue_date": draft.issue_date,
            "include_tax": draft.prices_include_tax, "currency": draft.currency.code(),
            "buyer": draft.buyer, "lines": draft.lines, "source_id": draft.source_id,
            "related": related.as_ref().map(|(id, relation, direction)| json!([id, relation, direction])),
        }))?;
        let (reference, fingerprint, draft, computed, related) =
            (&reference, &fingerprint, &draft, &computed, &related);
        let outcome = submit_once(&db, move || async move {
            let transaction = db.begin_write().await?;
            let stored = transaction
                .find::<document::Model>()
                .filter(document::Model::SOURCE_MODULE.eq(draft.source_module.clone()))
                .filter(document::Model::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let fingerprint = row.reference_fingerprint.clone();
                    (row, fingerprint)
                });
            if let Some(existing) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(existing));
            }
            // Điều chỉnh / thay thế: chứng từ gốc phải còn sửa được (đọc trong transaction, sau replay).
            if let Some((original, _, _)) = related {
                let found = transaction
                    .find::<document::Model>()
                    .filter(document::Model::ID.eq(*original))
                    .one()
                    .await?
                    .ok_or_else(document_not_found)?;
                if !crate::issue::CORRECTABLE.contains(&found.status.as_str()) {
                    return Err(crate::issue::not_correctable(&found.status));
                }
            }
            let at = now();
            let id = Uuid::now_v7();
            let saved = document::Model {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: draft.org.as_uuid(),
                on_behalf_of_org_id: draft.on_behalf_of.map(|org| org.as_uuid()),
                kind: draft.kind.clone(),
                relation: related.as_ref().map(|(_, relation, _)| (*relation).to_owned()),
                related_document_id: related.as_ref().map(|(id, _, _)| *id),
                direction: related
                    .as_ref()
                    .map_or_else(|| "increase".to_owned(), |(_, _, direction)| direction.clone()),
                series_id: draft.series,
                number: None,
                status: "draft".to_owned(),
                issue_date: draft.issue_date,
                prices_include_tax: draft.prices_include_tax,
                currency: draft.currency.code().to_owned(),
                subtotal_minor: computed.subtotal.minor(),
                tax_minor: computed.tax.minor(),
                total_minor: computed.total.minor(),
                buyer: serde_json::to_string(&draft.buyer).map_err(Error::internal)?,
                seller: "{}".to_owned(),
                tax_snapshot: computed.snapshot.to_string(),
                provider_ref: None,
                provider_number: None,
                authority_code: None,
                lookup_code: None,
                rejection_reason: None,
                retention_until: None,
                source_module: draft.source_module.clone(),
                source_id: draft.source_id.clone(),
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                issued_by: None,
                issued_at: None,
                created_by: actor.user_id,
                created_at: at,
                updated_at: at,
                exchange_rate: None,
                exchange_rate_id: None,
                base_currency: None,
                base_total_minor: None,
                buyer_purged_at: None,
                booked_by_source: draft.booked_by_source,
            };
            transaction.insert(saved.clone()).exec().await?;
            Self::write_lines(&transaction, tenant, id, computed).await?;
            transaction.commit().await?;
            Ok(Submitted::Created(saved))
        })
        .await?;
        let created = matches!(outcome, Submitted::Created(_));
        let described = describe_fresh(tenant, outcome.into_inner()).await?;
        Ok(if created { Submitted::Created(described) } else { Submitted::Replayed(described) })
    }

    /// Lập nháp qua REST / MCP: cần `invoices.write` ở nút lập.
    pub(crate) async fn create_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        draft: NewDocument,
    ) -> Result<Submitted<Document>, Error> {
        principal.require(&WRITE)?;
        principal.require_at(&tenant.db().read(), &WRITE, OrgTarget::new(draft.org, None)).await?;
        self.create_document(tenant, Actor::from(principal), draft).await
    }

    /// Chứng từ `id` cho người có `permission` ở nút lập.
    pub(crate) async fn document_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::Permission,
        id: Uuid,
    ) -> Result<document::Model, Error> {
        principal.require(permission)?;
        let found = tenant
            .db()
            .read()
            .find::<document::Model>()
            .filter(document::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(document_not_found)?;
        Self::require_at(tenant, principal, permission, found.org_id, document_not_found).await?;
        Ok(found)
    }

    pub(crate) async fn list_documents(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: DocumentFilter,
        page: &PageRequest,
    ) -> Result<Page<Document>, Error> {
        let scope =
            principal.scope(&READ, document::Model::ORG_ID, None::<Col<document::Model, Uuid>>)?;
        let read = tenant.db().read();
        // Mỗi `filter` nối bằng AND: bộ lọc chỉ thu hẹp phạm vi quyền, không bao giờ nới nó.
        let mut select = read.find::<document::Model>().filter(scope);
        if let Some(org) = filter.org {
            select = select.filter(document::Model::ORG_ID.eq(org.as_uuid()));
        }
        if let Some(kind) = filter.kind {
            select = select.filter(document::Model::KIND.eq(kind));
        }
        if let Some(status) = filter.status {
            select = select.filter(document::Model::STATUS.eq(status));
        }
        if let Some(module) = filter.source_module {
            select = select.filter(document::Model::SOURCE_MODULE.eq(module));
        }
        if let Some(id) = filter.source_id {
            select = select.filter(document::Model::SOURCE_ID.eq(Some(id)));
        }
        let Page { data, pagination } = select.page(document::Model::ID, page).await?;
        let mut described = Vec::with_capacity(data.len());
        for row in data {
            described.push(describe(&read, row).await?);
        }
        Ok(Page { data: described, pagination })
    }

    /// Sửa chứng từ nháp; chứng từ bị từ chối chỉ sửa được người mua (gửi lại cùng số).
    ///
    /// `expected`: phiên bản (`updated_at`, từ `If-Match`) người gọi đã đọc. Dù có gửi hay không, lúc khoá dòng vẫn
    /// so `updated_at` với bản đã đọc ở đầu hàm: các dòng giữ nguyên được tính lại từ bản đọc đó, nên một PATCH khác
    /// ghi xen giữa (vd đổi dòng trong khi lượt này chỉ đổi người mua) thì lượt này trả 412 thay vì ghi đè dòng
    /// của lượt kia (G15).
    pub(crate) async fn update_draft(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: DraftChange,
        expected: Option<Timestamp>,
    ) -> Result<Document, Error> {
        let found = self.document_for(tenant, principal, &WRITE, id).await?;
        // Bản làm gốc cho lượt sửa đọc qua đường ghi, không qua read replica: replica trễ sẽ làm lượt sửa ngay sau
        // lượt trước luôn trả 412 (bản đọc cũ hơn dòng đang khoá) — và `stored_lines` cũng đọc qua đường ghi.
        // Transaction ngắn chỉ đọc qua handle `tenant.db()` của kernel (luật raw-database).
        let found = fresh(tenant, document::Model::ID.eq(found.id))
            .await?
            .ok_or_else(document_not_found)?;
        if expected.is_some_and(|version| version != found.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let rejected = found.status == "rejected";
        if found.status != "draft" && !rejected {
            return Err(not_draft());
        }
        if rejected
            && (change.lines.is_some()
                || change.series.is_some()
                || change.issue_date.is_some()
                || change.prices_include_tax.is_some())
        {
            return Err(not_draft());
        }
        let buyer: Buyer = match &change.buyer {
            Some(buyer) => buyer.clone(),
            None => serde_json::from_str(&found.buyer).unwrap_or_default(),
        };
        let mut problems = Vec::new();
        check_buyer(&buyer, &found.kind, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let issue_date = change.issue_date.unwrap_or(found.issue_date);
        let include_tax = change.prices_include_tax.unwrap_or(found.prices_include_tax);
        let lines = match change.lines.clone() {
            Some(lines) => Some(lines),
            None if change.buyer.is_some()
                || change.issue_date.is_some()
                || change.prices_include_tax.is_some() =>
            {
                if rejected {
                    None
                } else {
                    Some(self.stored_lines(tenant, found.id).await?)
                }
            }
            None => None,
        };
        let currency = Currency::parse(&found.currency)?;
        let seller = OrgId::from_uuid(found.on_behalf_of_org_id.unwrap_or(found.org_id));
        // Nháp điều chỉnh / thay thế: thuế theo ngày của chứng từ gốc, như lúc tạo (qua đường ghi).
        let original_date = match found.related_document_id {
            Some(original) => fresh(tenant, document::Model::ID.eq(original))
                .await?
                .and_then(|row| row.issue_date),
            None => None,
        };
        let on = match (original_date, issue_date) {
            (Some(day), _) | (None, Some(day)) => day,
            (None, None) => self.tax.tax_date(tenant, seller, Timestamp::now()).await?,
        };
        let computed = match &lines {
            Some(lines) => Some(
                self.compute(
                    tenant,
                    &Spec {
                        seller,
                        kind: &found.kind,
                        prices_include_tax: include_tax,
                        currency,
                        buyer: &buyer,
                        on,
                        lines,
                    },
                )
                .await?,
            ),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(
                &transaction,
                &WRITE,
                OrgTarget::new(OrgId::from_uuid(found.org_id), None),
            )
            .await?;
        let row = lock_document(&transaction, id).await?;
        if row.status != found.status {
            return Err(not_draft());
        }
        if row.updated_at != found.updated_at {
            return Err(autoxide_kernel::version::changed());
        }
        // Phiên bản mới luôn lớn hơn bản cũ, kể cả khi hai lượt sửa rơi vào cùng một micro giây: `ETag` cũ không
        // bao giờ khớp lại bản đã đổi.
        let version = next_version(row.updated_at);
        // Chỉ ghi các cột đổi (như các `Set` của `ActiveModel` trước đây).
        let mut update = transaction
            .update::<document::Model>()
            .set(document::Model::BUYER, serde_json::to_string(&buyer).map_err(Error::internal)?);
        if let Some(series) = change.series {
            update = update.set(document::Model::SERIES_ID, series);
        }
        update = update
            .set(document::Model::ISSUE_DATE, issue_date)
            .set(document::Model::PRICES_INCLUDE_TAX, include_tax);
        if let Some(computed) = &computed {
            update = update
                .set(document::Model::SUBTOTAL_MINOR, computed.subtotal.minor())
                .set(document::Model::TAX_MINOR, computed.tax.minor())
                .set(document::Model::TOTAL_MINOR, computed.total.minor())
                .set(document::Model::TAX_SNAPSHOT, computed.snapshot.to_string());
            Self::write_lines(&transaction, tenant, id, computed).await?;
        }
        let saved = saved_one(
            update
                .set(document::Model::UPDATED_AT, version)
                .filter(document::Model::ID.eq(id))
                .returning()
                .await?,
        )?;
        let described = describe(&transaction, saved).await?;
        transaction.commit().await?;
        Ok(described)
    }

    /// Dòng đã lưu, dạng đầu vào (để tính lại khi đổi người mua / ngày). Đọc qua đường ghi, không qua read
    /// replica: hai nơi gọi (sửa nháp, lập) ghi lại các dòng này — replica trễ sẽ ghi đè dòng vừa sửa bằng dòng cũ
    /// (kiểm độc lập #575, V1).
    pub(crate) async fn stored_lines(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Vec<NewDocumentLine>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<document::Model>()
            .filter(document::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(document_not_found)?;
        let found = describe(&transaction, row).await?;
        transaction.rollback().await?;
        Ok(found
            .lines
            .into_iter()
            .map(|item| NewDocumentLine {
                kind: item.kind,
                item_ref: item.item_ref,
                description: item.description,
                unit: item.unit,
                quantity: autoxide_kernel::decimal::parse(&item.quantity)
                    .ok()
                    .map(autoxide_kernel::decimal::DecimalString),
                unit_price: Some(item.unit_price),
                discount: Some(item.discount),
                tax_category: item.tax_category,
                prices_include_tax: item.prices_include_tax,
                fixed_tax: item.fixed_tax,
            })
            .collect())
    }

    /// Xoá chứng từ nháp. Đã phát hành → `invoices.retention_hold`.
    pub(crate) async fn delete_draft(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let found = self.document_for(tenant, principal, &WRITE, id).await?;
        if found.status != "draft" {
            return Err(retention_hold(found.retention_until));
        }
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(
                &transaction,
                &WRITE,
                OrgTarget::new(OrgId::from_uuid(found.org_id), None),
            )
            .await?;
        let row = lock_document(&transaction, id).await?;
        if row.status != "draft" {
            return Err(retention_hold(row.retention_until));
        }
        transaction.delete::<line::Model>().filter(line::Model::DOCUMENT_ID.eq(id)).exec().await?;
        transaction.delete::<document::Model>().filter(document::Model::ID.eq(id)).exec().await?;
        transaction.commit().await?;
        Ok(())
    }
}

impl InvoicesService {
    /// Chứng từ `id` cho người có `invoices.read` ở nút lập, đã mô tả.
    pub(crate) async fn document_detail(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Document, Error> {
        let row = self.document_for(tenant, principal, &READ, id).await?;
        describe(&tenant.db().read(), row).await
    }
}

/// Đọc và khoá chứng từ `id` tới hết `transaction` ghi (`SELECT … FOR UPDATE` trên Postgres; SQLite vốn một bên ghi
/// mỗi lúc).
pub(crate) async fn lock_document(
    transaction: &TenantTx,
    id: Uuid,
) -> Result<document::Model, Error> {
    transaction
        .find::<document::Model>()
        .for_update()
        .filter(document::Model::ID.eq(id))
        .one()
        .await?
        .ok_or_else(document_not_found)
}

/// Dòng duy nhất một câu `UPDATE … RETURNING` trên dòng đang khoá trả về; không có (dòng đã mất) → không tìm thấy.
pub(crate) fn saved_one(rows: Vec<document::Model>) -> Result<document::Model, Error> {
    rows.into_iter().next().ok_or_else(document_not_found)
}

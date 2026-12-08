//! Hồ sơ đánh giá tác động chuyển dữ liệu ra nước ngoài: lần khách ghi đã nộp (chỉ thêm) và bản nháp phần Mẫu 09 core
//! biết (tách khỏi `transfers.rs` cho file ngắn).

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::ProcessorService;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::json;
use uuid::Uuid;

use super::{
    FILING_KEYS_MAX, FilingView, NOTE_MAX, NewFiling, ProcessorView, REFERENCE_MAX,
    TransferAssessment, describe_filing, filing_not_found, sensitive,
};
use crate::entity::filing;
use crate::events;
use crate::permissions::{PRIVACY_MANAGE, PRIVACY_READ};
use crate::privacy::DISCLAIMER;
use crate::service::{ComplianceService, now};

impl ComplianceService {
    pub(crate) async fn list_filings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<FilingView>, Error> {
        principal.require(&PRIVACY_READ)?;
        let page = tenant.db().read().find::<filing::Model>().page(filing::Model::ID, page).await?;
        Ok(page.map(|row| describe_filing(&row)))
    }

    pub(crate) async fn filing(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FilingView, Error> {
        principal.require(&PRIVACY_READ)?;
        let row = tenant
            .db()
            .read()
            .find::<filing::Model>()
            .filter(filing::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(filing_not_found)?;
        Ok(describe_filing(&row))
    }

    /// Ghi khách đã nộp hồ sơ (chỉ thêm). Không nêu bên nào: mọi bên đang cần hồ sơ.
    pub(crate) async fn record_filing(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewFiling,
    ) -> Result<FilingView, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        let at = now();
        let mut problems = Vec::new();
        if !["initial", "update"].contains(&input.kind.as_str()) {
            problems.push(FieldError::new("kind", "invalid", "must be `initial` or `update`"));
        }
        if input.submitted_at > at {
            problems.push(FieldError::new(
                "submitted_at",
                "in_future",
                "must not be in the future",
            ));
        }
        let reference = input
            .reference
            .clone()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if reference.as_ref().is_some_and(|value| value.chars().count() > REFERENCE_MAX) {
            problems.push(FieldError::new(
                "reference",
                "too_long",
                "must be at most 200 characters",
            ));
        }
        let note = input.note.clone().filter(|value| !value.trim().is_empty());
        if note.as_ref().is_some_and(|note| note.chars().count() > NOTE_MAX) {
            problems.push(FieldError::new("note", "too_long", "must be at most 2000 characters"));
        }
        if let Some(keys) = &input.processor_keys
            && (keys.is_empty()
                || keys.len() > FILING_KEYS_MAX
                || keys.iter().any(|key| key.is_empty() || key.len() > 100))
        {
            problems.push(FieldError::new(
                "processor_keys",
                "invalid",
                "must name 1 to 200 processors by key (at most 100 characters each)",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let keys: Vec<String> = match input.processor_keys {
            Some(keys) => keys.into_iter().collect::<BTreeSet<_>>().into_iter().collect(),
            None => self
                .processors_view(tenant, true)
                .await?
                .into_iter()
                .filter(|item| item.abroad && item.exemption.is_none())
                .map(|item| item.key)
                .collect(),
        };
        let row = filing::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            kind: input.kind,
            submitted_at: input.submitted_at,
            reference,
            processor_keys: json!(keys).to_string(),
            note,
            recorded_by: Some(principal.user_id()),
            created_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        let saved = transaction
            .find::<filing::Model>()
            .filter(filing::Model::ID.eq(row.id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a transfer filing vanished"))?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("compliance.transfer_filing:{}", saved.id)),
                &events::TransferFilingRecorded {
                    filing_id: saved.id,
                    kind: saved.kind.clone(),
                    submitted_at: saved.submitted_at,
                    processors: keys.len(),
                },
            )
            .await?;
        transaction.commit().await?;
        Ok(describe_filing(&saved))
    }

    /// Bản nháp phần Mẫu 09 core biết (NĐ 356/2025/NĐ-CP Điều 18, Phụ lục): không AI, từ cấu hình.
    pub(crate) async fn transfer_assessment(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<TransferAssessment, Error> {
        principal.require(&PRIVACY_READ)?;
        let rule = self.cross_border_rule(tenant, now()).await?;
        let recipients: Vec<ProcessorView> = self
            .current_processors(tenant)
            .await?
            .into_iter()
            .filter(|item| item.abroad && item.exemption.is_none())
            .collect();
        let mut cases = BTreeSet::new();
        let (mut purposes, mut basic, mut sensitive_kinds, mut subjects) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for item in &recipients {
            cases.insert(if item.service == ProcessorService::Storage.as_str() {
                "foreign_cloud"
            } else {
                "foreign_platform"
            });
            purposes.extend(item.purpose.iter().cloned());
            for kind in &item.data {
                if sensitive(kind) {
                    sensitive_kinds.insert(kind.clone());
                } else {
                    basic.insert(kind.clone());
                }
            }
            subjects.extend(item.subjects.iter().cloned());
        }
        let last_filing = tenant
            .db()
            .read()
            .find::<filing::Model>()
            .order_desc(filing::Model::ID)
            .one()
            .await?
            .map(|row| describe_filing(&row));
        Ok(TransferAssessment {
            controller: tenant.name().to_owned(),
            home_country: rule.as_ref().map(|(rule, _)| rule.home_country.clone()),
            cases: cases.into_iter().map(str::to_owned).collect(),
            purposes: purposes.into_iter().collect(),
            basic_data: basic.into_iter().collect(),
            sensitive_data: sensitive_kinds.into_iter().collect(),
            subjects: subjects.into_iter().collect(),
            filing_due_at: recipients.iter().filter_map(|item| item.filing_due_at).min(),
            first_transfer_unknown: recipients.iter().any(|item| item.first_transfer_unknown),
            recipients,
            last_filing,
            legal_basis: rule.map(|(_, basis)| basis),
            generated_at: now(),
            disclaimer: DISCLAIMER.to_owned(),
        })
    }
}

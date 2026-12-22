//! Tool MCP đọc / sửa một sự cố và đọc một hồ sơ: cùng service, cùng permission với REST `/privacy/breaches/{id}`
//! và `/privacy/dossiers/{id}`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::breaches::BreachChanges;
use crate::http::{BreachResponse, DossierResponse};
use crate::permissions::{BREACHES_MANAGE, BREACHES_READ, DOSSIERS_READ};
use crate::service::PrivacyService;

/// One breach.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BreachIdInput {
    /// Id of the breach.
    id: Uuid,
}

/// Changes to an open breach record; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateBreachInput {
    /// Id of the breach.
    id: Uuid,
    /// 1 to 200 characters.
    title: Option<String>,
    /// What happened, up to 20000 characters.
    description: Option<String>,
    /// `low`, `medium`, `high` or `critical`.
    severity: Option<String>,
    /// Kinds of personal data concerned.
    data_kinds: Option<Vec<String>>,
    /// Sensitive personal data is concerned.
    sensitive: Option<bool>,
    /// Location or biometric data is concerned.
    special_data: Option<bool>,
    /// How many people are affected.
    subjects_affected: Option<i64>,
    /// How many records are affected.
    records_affected: Option<i64>,
    /// Possible consequences and harm.
    consequences: Option<String>,
    /// Measures taken to stop it and limit the harm.
    measures: Option<String>,
    /// Contact of the personal data protection staff.
    contact: Option<String>,
    /// `open`, `contained` or `closed`. Closing needs every required notification and the confirmation report
    /// recorded first.
    status: Option<String>,
    /// Number or code of the report confirming the breach that the controller must draw up, 1 to 200 characters; with
    /// `confirmed_at`.
    confirmation_reference: Option<String>,
    /// When that report was drawn up; not in the future, not before `detected_at`.
    confirmed_at: Option<autoxide_kernel::time::Timestamp>,
}

/// One dossier version.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierGetInput {
    /// Id of the dossier version.
    id: Uuid,
}

pub(super) fn tools(service: &Arc<PrivacyService>) -> Vec<Tool> {
    let (get, update, dossier) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_breach",
            "Get a personal data breach with its notification deadlines.",
            move |tenant: TenantContext, principal: Principal, input: BreachIdInput| {
                let service = get.clone();
                async move {
                    let breach = service.get_breach(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(BreachResponse::from(breach))
                }
            },
        )
        .requires(BREACHES_READ)
        .read_only(),
        Tool::new(
            "update_breach",
            "Update a breach record, or contain or close it; a closed record cannot change.",
            move |tenant: TenantContext, principal: Principal, input: UpdateBreachInput| {
                let service = update.clone();
                async move {
                    let changes = BreachChanges {
                        title: input.title,
                        description: input.description,
                        severity: input.severity,
                        data_kinds: input.data_kinds,
                        sensitive: input.sensitive,
                        special_data: input.special_data,
                        subjects_affected: input.subjects_affected,
                        records_affected: input.records_affected,
                        consequences: input.consequences,
                        measures: input.measures,
                        contact: input.contact,
                        status: input.status,
                        confirmation_reference: input.confirmation_reference,
                        confirmed_at: input.confirmed_at,
                    };
                    let breach = service.update_breach(&tenant, &principal, input.id, changes).await?;
                    Ok::<_, Error>(BreachResponse::from(breach))
                }
            },
        )
        .requires(BREACHES_MANAGE)
        // Như REST: ghi được cả khi khách chỉ đọc (hạn báo 72 giờ).
        .allowed_while_read_only()
        .idempotent(),
        Tool::new(
            "get_dossier",
            "Get one dossier version with its items; `export_dossier` adds legal names and missing items.",
            move |tenant: TenantContext, principal: Principal, input: DossierGetInput| {
                let service = dossier.clone();
                async move {
                    let dossier = service.get_dossier(&tenant, &principal, input.id).await?;
                    DossierResponse::try_from(dossier)
                }
            },
        )
        .requires(DOSSIERS_READ)
        .read_only(),
    ]
}

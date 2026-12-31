//! Tool MCP của module `audit`: cùng service và permission với `/api/v1/audit`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::{
    AUDIT_READ, AUDIT_VERIFY, ActivityResponse, AuditEntryResponse, ExportFormat, respond,
};
use crate::service::{AuditService, ExportLimits, Filter};

/// Which entries to list; every filter is optional. Paging as for every list.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListEntriesInput {
    /// Only changes made by this user.
    actor_user_id: Option<Uuid>,
    /// Only changes to this record, e.g. `auth.user:<id>`.
    subject: Option<String>,
    /// Only this action (event name), e.g. `auth.user_updated`.
    action: Option<String>,
    /// Only changes from this module, e.g. `auth`.
    module: Option<String>,
    /// Only changes made by these kinds of actor, comma-separated: `user`, `agent`, `service` (a service
    /// account), `support`, `app`, `scim` (only entries of 0.9 and earlier), `system` or `public`.
    actor_kind: Option<String>,
    /// Only changes that happened at or after this time (RFC 3339).
    from: Option<Timestamp>,
    /// Only changes that happened before this time (RFC 3339); must be later than `from`.
    to: Option<Timestamp>,
    /// Only changes made by this request (its `x-request-id`).
    request_id: Option<String>,
    /// `true` to add `actor_name`, the display name of who made each change.
    include_actor: Option<bool>,
    /// Maximum number of entries to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// Which entries to export, and as what; every filter is optional.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportEntriesInput {
    /// Only changes made by this user.
    actor_user_id: Option<Uuid>,
    /// Only changes to this record, e.g. `auth.user:<id>`.
    subject: Option<String>,
    /// Only this action (event name), e.g. `auth.user_updated`.
    action: Option<String>,
    /// Only changes from this module, e.g. `auth`.
    module: Option<String>,
    /// Only changes made by these kinds of actor, comma-separated: `user`, `agent`, `service` (a service
    /// account), `support`, `app`, `scim` (only entries of 0.9 and earlier), `system` or `public`.
    actor_kind: Option<String>,
    /// Only changes that happened at or after this time (RFC 3339).
    from: Option<Timestamp>,
    /// Only changes that happened before this time (RFC 3339); must be later than `from`.
    to: Option<Timestamp>,
    /// Only changes made by this request (its `x-request-id`).
    request_id: Option<String>,
    /// `true` to add `actor_name`, the display name of who made each change.
    include_actor: Option<bool>,
    /// `ndjson` (the default) or `csv`.
    #[schema(inline)]
    format: Option<ExportFormat>,
}

/// An exported part of the audit log.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuditExport {
    /// The file name, e.g. `audit-20261218T020000Z.ndjson`.
    file_name: String,
    /// `application/x-ndjson` or `text/csv; charset=utf-8`.
    media_type: String,
    /// Number of entries in the file.
    entries: u64,
    /// The file's content (UTF-8 text), oldest entry first.
    content: String,
}

/// Which page of recent activity, and in which language.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListActivityInput {
    /// Language of the sentences: `en` (the default) or `vi`.
    #[schema(example = "en")]
    language: Option<String>,
    /// Maximum number of lines to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
}

/// Nothing to give.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoInput {}

/// An entry to get.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntryId {
    /// Id of the entry.
    id: Uuid,
}

pub(crate) fn all(service: &Arc<AuditService>) -> Vec<Tool> {
    let (list, get, verify) = (service.clone(), service.clone(), service.clone());
    let (activity, verification, export) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_activity",
            "List recent activity as readable sentences (\"Ada published …\"), newest first — only the events whose \
             module lets you see them; no before / after values. Needs no `audit.read`: any signed-in user. Same \
             answer as `GET /api/v1/audit/activity`: personal data in a sentence is masked (`—`) unless you may read it, and \
             an old sign-in then fails with `step_up_required`. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListActivityInput| {
                let service = activity.clone();
                async move {
                    let language = match input.language.as_deref() {
                        None => Language::En,
                        Some(tag) => Language::from_tag(tag).ok_or_else(|| {
                            Error::validation(vec![FieldError::new(
                                "language",
                                "one_of",
                                "must be one of: {allowed}",
                            )
                            .with_param("allowed", "en, vi")])
                        })?,
                    };
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false));
                    let lines =
                        service.recent_activity(&tenant, &principal, &page.page()?, language).await?;
                    Ok::<_, Error>(lines.map(ActivityResponse::from))
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_entries",
            "List audit log entries — who changed what, when, before and after — newest first; \
             filter by user, record, action, module, kind of actor or time (`from` / `to`). Only \
             entries about records at the units where you hold `audit.read`. Follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListEntriesInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false));
                    let filter = Filter {
                        actor_user_id: input.actor_user_id,
                        subject: input.subject,
                        action: input.action,
                        module: input.module,
                        actor_kind: input.actor_kind,
                        from: input.from,
                        to: input.to,
                        request_id: input.request_id,
                    };
                    let page = service.list(&tenant, &principal, filter, &page.page()?).await?;
                    let with_actor = input.include_actor.unwrap_or(false);
                    respond(&service, &tenant, &principal, page, with_actor).await
                }
            },
        )
        .requires(AUDIT_READ)
        .read_only(),
        // Như `files.read_file`: nội dung nằm ngay trong câu trả lời, nên trần nhỏ hơn file REST (`ExportLimits::TOOL`).
        // Không cần người duyệt: cùng dữ liệu, cùng che như `list_entries`, chỉ gom thành một file.
        Tool::new(
            "export_entries",
            "Export the audit log as one file's content (NDJSON or CSV), oldest entry first: the same entries, filters \
             and masking as `audit.list_entries`, the same answer as `GET /api/v1/audit/export`, and recorded the \
             same way (event `audit.log_exported`). At most 2000 entries and 1 MB of content here; a larger result \
             answers `audit.export_too_large_for_tool` — narrow it with `from` / `to`, or download the file with \
             `GET /api/v1/audit/export` (up to 20000 entries).",
            move |tenant: TenantContext, principal: Principal, input: ExportEntriesInput| {
                let service = export.clone();
                async move {
                    let filter = Filter {
                        actor_user_id: input.actor_user_id,
                        subject: input.subject,
                        action: input.action,
                        module: input.module,
                        actor_kind: input.actor_kind,
                        from: input.from,
                        to: input.to,
                        request_id: input.request_id,
                    };
                    let file = crate::export::run(
                        &service,
                        &tenant,
                        &principal,
                        filter,
                        input.include_actor.unwrap_or(false),
                        input.format.unwrap_or_default(),
                        ExportLimits::TOOL,
                    )
                    .await?;
                    let content = String::from_utf8(file.content).map_err(|error| {
                        Error::internal(format!("the export is not UTF-8: {error}"))
                    })?;
                    Ok::<_, Error>(AuditExport {
                        file_name: file.file_name,
                        media_type: file.media_type.to_owned(),
                        entries: file.entries,
                        content,
                    })
                }
            },
        )
        .requires(AUDIT_READ)
        .read_only(),
        Tool::new(
            "get_entry",
            "Get one audit log entry.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = get.clone();
                async move {
                    Ok::<_, Error>(AuditEntryResponse::from(
                        service.get(&tenant, &principal, input.id).await?,
                    ))
                }
            },
        )
        .requires(AUDIT_READ)
        .read_only(),
        Tool::new(
            "verify_chain",
            "Start a check that the tenant's audit log was not changed, removed or inserted into after it was \
             written (recomputes the hash chain, compares it with the latest outside checkpoint). The check runs \
             in the background; this returns the previous result with `pending: true`. Read the result with \
             `audit.get_verification`. Changes no entry.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = verify.clone();
                async move { service.request_verification(&tenant, &principal).await }
            },
        )
        .requires(AUDIT_VERIFY),
        Tool::new(
            "get_verification",
            "Result of the latest audit log check: `status` `intact`, `broken` (with the first broken entry) or \
             `unchecked`, and `pending` while a check started with `audit.verify_chain` waits or runs.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = verification.clone();
                async move { service.verification(&tenant, &principal).await }
            },
        )
        .requires(AUDIT_VERIFY)
        .read_only(),
    ]
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::event::{Delivered, EventHandler, EventInfo};
    use autoxide_testkit::TestDatabase;
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn tool_doc_audit_log_nhu_rest() {
        TestDatabase::run(async |test| {
            let database = crate::chain::tests::database(test).await;
            let recorder = crate::chain::tests::recorder(&database);
            for (module, name) in [("auth", "auth.user_updated"), ("files", "files.file_deleted")] {
                let event = Delivered::new(
                    autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                        .default_tenant(),
                    module,
                    name.to_owned(),
                    json!({"after": {"x": 1}}),
                );
                recorder.handle(&event).await.unwrap();
            }
            let tenant =
                autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                    .default_tenant();
            let known = autoxide_kernel::unstable::event::EventCatalog::new(vec![
                ("auth", vec![EventInfo::new("auth.user_updated", "Test.")]),
                ("files", vec![EventInfo::new("files.file_deleted", "Test.")]),
            ])
            .unwrap();
            let service =
                AuditService::new(Default::default()).with_events(known, Default::default());
            let tools = all(&Arc::new(service));
            let auditor = Principal::new(Uuid::now_v7(), ["audit.read".to_owned()]);
            let nobody = Principal::new(Uuid::now_v7(), []);
            // "Hoạt động gần đây" mở cho mọi người đăng nhập (lọc theo quyền đọc của từng event), như REST.
            assert!(
                tools
                    .iter()
                    .filter(|tool| tool.name() != "list_activity")
                    .all(|tool| !tool.allows(&nobody))
            );

            let list = tools.iter().find(|tool| tool.name() == "list_entries").unwrap();
            let page = list
                .call(tenant.clone(), auditor.clone(), json!({"module": "files"}))
                .await
                .unwrap();
            assert_eq!(page["data"].as_array().unwrap().len(), 1);
            assert_eq!(page["data"][0]["after"], json!({"x": 1}));
            let id = page["data"][0]["id"].clone();
            let get = tools.iter().find(|tool| tool.name() == "get_entry").unwrap();
            let entry = get.call(tenant.clone(), auditor.clone(), json!({"id": id})).await.unwrap();
            assert_eq!(entry["action"], "files.file_deleted");
            let missing =
                get.call(tenant.clone(), auditor, json!({"id": Uuid::now_v7()})).await.unwrap_err();
            assert_eq!(missing.code(), "audit.entry_not_found");
        })
        .await
        .unwrap();
    }
}

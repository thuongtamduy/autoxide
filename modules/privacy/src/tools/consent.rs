//! Tool MCP về mục đích, thông báo, đồng ý và bảng thời hạn luật định: cùng service, cùng permission với REST
//! `/privacy/rules`, `/purposes`, `/me/consents/history`, `/users/{id}/consents…`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, page_of};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::consent::{ConsentInput, Party};
use crate::http::{ConsentRecordResponse, ConsentStateResponse, NoticeResponse, PurposeResponse};
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD, PURPOSES_MANAGE};
use crate::purposes::{NewNotice, NewPurpose, PurposeChanges};
use crate::rules::RuleVersion;
use crate::service::PrivacyService;

/// A new processing purpose and the first version of its notice.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePurposeInput {
    /// Stable key, unique in the tenant: 1 to 100 lowercase letters, digits, `_` or `.`.
    key: String,
    /// 1 to 200 characters.
    name: String,
    /// Up to 5000 characters.
    #[serde(default)]
    description: String,
    /// The notice shown before consent (version 1), 1 to 20000 characters: the data processed, the purpose, who
    /// controls the data, the person's rights.
    notice: String,
    /// Kinds of personal data processed (up to 30), e.g. `email`.
    #[serde(default)]
    data_kinds: Vec<String>,
    /// Sensitive personal data is processed.
    #[serde(default)]
    sensitive: bool,
    /// `consent` (the default), or a case where the law needs no consent (`legal_bases` of `list_privacy_rules`).
    legal_basis: Option<String>,
    /// Required for a basis other than `consent`: the agreement, the law or the reason, 1 to 1000 characters.
    basis_detail: Option<String>,
}

/// One purpose.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PurposeIdInput {
    /// Id of the purpose.
    id: Uuid,
}

/// Changes to a purpose; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePurposeInput {
    /// Id of the purpose.
    id: Uuid,
    /// A new key (only for a purpose turned off); every consent stops counting afterwards.
    key: Option<String>,
    /// A label.
    name: Option<String>,
    /// A label.
    description: Option<String>,
    /// `false`: take no new consent, and existing consents stop counting until it is `true` again.
    active: Option<bool>,
    /// The `etag` of the purpose you read. When given, the change is made only if nobody changed the purpose since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// A new version of the notice of a purpose.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishNoticeInput {
    /// Id of the purpose.
    id: Uuid,
    /// 1 to 20000 characters.
    text: String,
    /// Kinds of personal data processed.
    #[serde(default)]
    data_kinds: Vec<String>,
    /// Sensitive personal data is processed.
    #[serde(default)]
    sensitive: bool,
    /// `true` (default): consents to earlier versions stop counting. `false`: a wording fix only; refused when the
    /// version adds data kinds or sensitive data, or changes the legal basis.
    reconsent: Option<bool>,
    /// The legal basis; omitted: that of the notice in use.
    legal_basis: Option<String>,
    /// Required for a basis other than `consent`; omitted: kept when the basis stays.
    basis_detail: Option<String>,
    /// The `etag` of the purpose you read. When given, the change is made only if nobody changed the purpose since
    /// (otherwise `precondition_failed`). Omit to make it without checking.
    version: Option<String>,
}

/// One version of the notice of a purpose.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetNoticeInput {
    /// Id of the purpose.
    id: Uuid,
    /// Version of the notice, from 1.
    version: i32,
}

/// The notice versions of a purpose, paged.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListNoticesInput {
    /// Id of the purpose.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A person whose consents to list, paged.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserPageInput {
    /// Id of the person.
    user_id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A consent or withdrawal a person gave on another channel.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordUserConsentInput {
    /// Id of the person.
    user_id: Uuid,
    /// Id of the purpose.
    purpose_id: Uuid,
    /// `true`: consent; `false`: refuse or withdraw.
    granted: bool,
    /// The notice version the person read; must be the one in use.
    notice_version: i32,
    /// `paper`, `call`, `sms`, `email` or `other`.
    channel: String,
    /// Proof of the answer (a document number, a call recording id), up to 500 characters.
    evidence: Option<String>,
}

pub(super) fn tools(service: &Arc<PrivacyService>) -> Vec<Tool> {
    let (rules, create, get, update) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (publish, notices, my_history) = (service.clone(), service.clone(), service.clone());
    let notice = service.clone();
    let (user_consents, user_history, record) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_privacy_rules",
            "List the legal deadlines this server applies to data subject requests and breach notifications, by \
             version, newest first.",
            move |_tenant: TenantContext, _principal: Principal, input: PageInput| {
                let service = rules.clone();
                async move {
                    let versions = service.rules.all();
                    page_of::<RuleVersion, String>(
                        versions,
                        |version| version.effective_from.clone(),
                        &input.page()?,
                    )
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "create_purpose",
            "Declare a processing purpose with the first version of its notice.",
            move |tenant: TenantContext, principal: Principal, input: CreatePurposeInput| {
                let service = create.clone();
                async move {
                    let purpose = NewPurpose {
                        key: input.key,
                        name: input.name,
                        description: input.description,
                        notice: NewNotice {
                            text: input.notice,
                            data_kinds: input.data_kinds,
                            sensitive: input.sensitive,
                            reconsent: None,
                            legal_basis: input.legal_basis,
                            basis_detail: input.basis_detail,
                        },
                    };
                    let created = service.create_purpose(&tenant, &principal, purpose).await?;
                    Ok::<_, Error>(PurposeResponse::from(created))
                }
            },
        )
        .requires(PURPOSES_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "get_purpose",
            "Get a purpose and the notice in use.",
            move |tenant: TenantContext, _principal: Principal, input: PurposeIdInput| {
                let service = get.clone();
                async move {
                    let purpose = service.get_purpose(&tenant, input.id).await?;
                    Ok::<_, Error>(PurposeResponse::from(purpose))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "update_purpose",
            "Rename, re-key, describe, or turn a purpose on or off. A new notice text is a new version: use \
             `publish_purpose_notice`.",
            move |tenant: TenantContext, principal: Principal, input: UpdatePurposeInput| {
                let service = update.clone();
                async move {
                    let changes = PurposeChanges {
                        key: input.key,
                        name: input.name,
                        description: input.description,
                        active: input.active,
                    };
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let purpose = service
                        .update_purpose(&tenant, &principal, input.id, changes, expected)
                        .await?;
                    Ok::<_, Error>(PurposeResponse::from(purpose))
                }
            },
        )
        .requires(PURPOSES_MANAGE)
        .idempotent(),
        Tool::new(
            "publish_purpose_notice",
            "Publish a new version of the notice of a purpose; unless `reconsent` is `false`, earlier consents stop \
             counting until people consent again.",
            move |tenant: TenantContext, principal: Principal, input: PublishNoticeInput| {
                let service = publish.clone();
                async move {
                    let notice = NewNotice {
                        text: input.text,
                        data_kinds: input.data_kinds,
                        sensitive: input.sensitive,
                        reconsent: input.reconsent,
                        legal_basis: input.legal_basis,
                        basis_detail: input.basis_detail,
                    };
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let purpose = service
                        .publish_notice(&tenant, &principal, input.id, notice, expected)
                        .await?;
                    Ok::<_, Error>(PurposeResponse::from(purpose))
                }
            },
        )
        .requires(PURPOSES_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "list_purpose_notices",
            "List every version of the notice of a purpose: what each said, as proof of what a person consented to.",
            move |tenant: TenantContext, _principal: Principal, input: ListNoticesInput| {
                let service = notices.clone();
                async move {
                    let page = super::paging(input.limit, input.cursor, input.order, input.count)?;
                    let page = service.list_notices(&tenant, input.id, &page).await?;
                    Ok::<Page<NoticeResponse>, Error>(page.map(NoticeResponse::from))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "get_purpose_notice",
            "Get one version of the notice of a purpose: what it said, as proof of what a person consented to.",
            move |tenant: TenantContext, _principal: Principal, input: GetNoticeInput| {
                let service = notice.clone();
                async move {
                    let notice = service.get_notice(&tenant, input.id, input.version).await?;
                    Ok::<NoticeResponse, Error>(NoticeResponse::from(notice))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "list_my_consent_history",
            "List every consent and withdrawal you gave, with the notice version and channel; entries never change.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = my_history.clone();
                async move {
                    let page = service
                        .consent_history(&tenant, &principal, principal.user_id(), &input.page()?)
                        .await?;
                    Ok::<Page<ConsentRecordResponse>, Error>(page.map(ConsentRecordResponse::for_subject))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "list_user_consents",
            "List a person's latest answer to each purpose and whether it counts now.",
            move |tenant: TenantContext, principal: Principal, input: UserPageInput| {
                let service = user_consents.clone();
                async move {
                    let page = super::paging(input.limit, input.cursor, input.order, input.count)?;
                    let page =
                        service.list_consents(&tenant, &principal, input.user_id, &page).await?;
                    Ok::<Page<ConsentStateResponse>, Error>(page.map(ConsentStateResponse::from))
                }
            },
        )
        .requires(CONSENTS_READ)
        .read_only(),
        Tool::new(
            "list_user_consent_history",
            "List the history of a person's consents and withdrawals, newest first.",
            move |tenant: TenantContext, principal: Principal, input: UserPageInput| {
                let service = user_history.clone();
                async move {
                    let page = super::paging(input.limit, input.cursor, input.order, input.count)?;
                    let page =
                        service.consent_history(&tenant, &principal, input.user_id, &page).await?;
                    Ok::<Page<ConsentRecordResponse>, Error>(page.map(|record| ConsentRecordResponse::for_reader(&principal, record)))
                }
            },
        )
        .requires(CONSENTS_READ)
        .read_only(),
        Tool::new(
            "record_user_consent",
            "Record a withdrawal or refusal (`granted: false`) a person gave on another channel (paper, call, sms, \
             email); `channel` is required, `evidence` recommended. A consent (`granted: true`) is not recorded \
             through MCP: send it to `PUT /api/v1/privacy/users/{user_id}/consents/{purpose_id}`, where an AI \
             agent's call waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: RecordUserConsentInput| {
                let service = record.clone();
                async move {
                    let consent = ConsentInput {
                        purpose_id: input.purpose_id,
                        granted: input.granted,
                        notice_version: input.notice_version,
                        channel: input.channel,
                        evidence: input.evidence,
                        party: Party::Subject,
                    };
                    let state =
                        service.record_consent_for(&tenant, &principal, input.user_id, consent).await?;
                    Ok::<_, Error>(ConsentStateResponse::from(state))
                }
            },
        )
        .requires_approval_for_agent_unless("granted", false)
        .requires(CONSENTS_RECORD),
    ]
}

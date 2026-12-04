//! Văn bản pháp lý có phiên bản (Luật Giao dịch điện tử 20/2023 — cần đối chiếu): điều khoản, chính
//! sách dữ liệu cá nhân, điều kiện giao dịch chung, quy chế sàn, hợp đồng người bán… Mỗi lần phát hành
//! là một **ảnh chụp bất biến** (tiêu đề, nội dung, SHA-256); chấp nhận ghi ai, bản nào, lúc nào, kênh
//! nào, kèm SHA-256 của chính bản đã hiện. Bản đòi chấp nhận lại chặn ở `AcceptanceGate` tới khi chấp
//! nhận.

use autoxide_kernel::time::Timestamp;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantKey, TenantRead, count};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Order, Page, PageRequest, Pagination, page_of, text_key_cursor};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{DOCUMENT_KINDS, Subject};
use crate::entity::{acceptance, document, version};
use crate::events;
use crate::permissions::{DOCUMENTS_MANAGE, DOCUMENTS_READ};
use crate::service::{ComplianceService, now};

pub(crate) fn document_not_found() -> Error {
    Error::not_found("compliance.document_not_found", "There is no such legal document.")
}

fn version_not_found() -> Error {
    Error::not_found(
        "compliance.version_not_found",
        "There is no such version of a legal document.",
    )
}

fn acceptance_required(title: &str, version: i32) -> Error {
    Error::new(
        ErrorKind::Forbidden,
        "compliance.acceptance_required",
        "Accept {document}, version {version}, first.",
    )
    .with_param("document", title)
    .with_param("version", version)
}

/// Một phiên bản cần phát hành.
#[derive(Debug, Clone)]
pub(crate) struct NewVersion {
    pub locale: String,
    pub title: String,
    pub body: String,
    pub effective_from: Option<Timestamp>,
    pub requires_reacceptance: bool,
    /// Thêm bản dịch cho số phiên bản đã có.
    pub version: Option<i32>,
}

/// Một lần chấp nhận cần ghi.
#[derive(Debug, Clone)]
pub(crate) struct NewAcceptance {
    pub version_id: Uuid,
    pub channel: String,
    pub method: String,
    pub ip_fingerprint: Option<String>,
    pub user_agent: Option<String>,
}

/// Tên thứ tự trong con trỏ của số chấp nhận theo phiên bản.
const STATS_CURSOR: &str = "acceptance_stats:version";

fn invalid_cursor() -> Error {
    Error::validation(vec![FieldError::new(
        "cursor",
        "invalid",
        "must be the `next_cursor` value of a previous page of the same list and sort, unchanged",
    )])
}

impl ComplianceService {
    pub(crate) async fn create_document(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: String,
        audience: String,
        title: String,
    ) -> Result<document::Model, Error> {
        principal.require(&DOCUMENTS_MANAGE)?;
        let mut problems = Vec::new();
        if !DOCUMENT_KINDS.contains(&kind.as_str()) {
            problems.push(
                FieldError::new("kind", "invalid", "must be one of {values}")
                    .with_param("values", DOCUMENT_KINDS.join(", ")),
            );
        }
        if !["user", "buyer", "seller"].contains(&audience.as_str()) {
            problems.push(FieldError::new(
                "audience",
                "invalid",
                "must be `user`, `buyer` or `seller`",
            ));
        }
        let title = title.trim().to_owned();
        if !(1..=200).contains(&title.chars().count()) {
            problems.push(FieldError::new("title", "length", "must be 1 to 200 characters long"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let inserted = transaction
            .insert(document::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_key: String::new(),
                kind: kind.clone(),
                audience,
                title,
                current_version: None,
                created_at: at,
                updated_at: at,
            })
            .on_conflict_do_nothing([
                document::Model::TENANT_ID.key(),
                document::Model::ORG_KEY.key(),
                document::Model::KIND.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            return Err(Error::conflict(
                "compliance.document_exists",
                "The tenant already has a document of kind `{kind}`; publish a new version of it.",
            )
            .with_param("kind", kind));
        }
        let saved = Self::document_by_kind(&transaction, &kind)
            .await?
            .ok_or_else(|| Error::internal("a legal document vanished"))?;
        transaction.commit().await?;
        Ok(saved)
    }

    // `H: Handle<Access = InTenant>`: đọc được trên handle đọc lẫn transaction ghi của cùng một khách.
    async fn document_by_kind<H: Handle<Access = InTenant>>(
        handle: &H,
        kind: &str,
    ) -> Result<Option<document::Model>, Error> {
        handle
            .find::<document::Model>()
            .filter(document::Model::ORG_KEY.eq(String::new()))
            .filter(document::Model::KIND.eq(kind.to_owned()))
            .one()
            .await
    }

    pub(crate) async fn list_documents(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<document::Model>, Error> {
        principal.require(&DOCUMENTS_READ)?;
        // Theo loại rồi id (một loại có thể có văn bản của từng nút), keyset trong database (index
        // `compliance_documents_page_idx`).
        tenant
            .db()
            .read()
            .find::<document::Model>()
            .page_by(document::Model::KIND, |row| row.kind.clone(), document::Model::ID, page)
            .await
    }

    pub(crate) async fn document_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<document::Model, Error> {
        principal.require(&DOCUMENTS_READ)?;
        tenant
            .db()
            .read()
            .find::<document::Model>()
            .filter(document::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(document_not_found)
    }

    pub(crate) async fn versions_of(
        &self,
        tenant: &TenantContext,
        document_id: Uuid,
    ) -> Result<Vec<version::Model>, Error> {
        tenant
            .db()
            .read()
            .find::<version::Model>()
            .filter(version::Model::DOCUMENT_ID.eq(document_id))
            .order_desc(version::Model::VERSION)
            .order_asc(version::Model::LOCALE)
            .all()
            .await
    }

    /// Phát hành phiên bản mới (hay bản dịch của phiên bản đã có) của văn bản `id`.
    pub(crate) async fn publish_version(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: NewVersion,
    ) -> Result<version::Model, Error> {
        principal.require(&DOCUMENTS_MANAGE)?;
        let mut problems = Vec::new();
        let locale = input.locale.trim().to_owned();
        if !(2..=16).contains(&locale.len()) {
            problems.push(FieldError::new(
                "locale",
                "length",
                "must be a language code, e.g. `vi` or `en`",
            ));
        }
        let title = input.title.trim().to_owned();
        if !(1..=200).contains(&title.chars().count()) {
            problems.push(FieldError::new("title", "length", "must be 1 to 200 characters long"));
        }
        if input.body.trim().is_empty() || input.body.len() > 500_000 {
            problems.push(FieldError::new("body", "length", "must be 1 to 500000 bytes"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let sha = autoxide_kernel::secret::sha256(&format!("{title}\n{}", input.body));
        let db = tenant.db();
        let (outbox, input, locale, title, sha) = (&self.outbox, &input, &locale, &title, &sha);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let doc = transaction
                .find::<document::Model>()
                .for_update()
                .filter(document::Model::ID.eq(id))
                .one()
                .await?
                .ok_or_else(document_not_found)?;
            let latest = doc.current_version.unwrap_or(0);
            let number = match input.version {
                Some(number) if number >= 1 && number <= latest => number,
                Some(_) => {
                    return Err(Error::validation(vec![FieldError::new(
                        "version",
                        "range",
                        "must be a version already published, to add a translation",
                    )]));
                }
                None => latest + 1,
            };
            let at = now();
            let inserted = transaction
                .insert(version::Model {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    document_id: doc.id,
                    version: number,
                    locale: locale.clone(),
                    source: String::new(),
                    title: title.clone(),
                    body: input.body.clone(),
                    sha256: sha.clone(),
                    effective_from: input.effective_from.unwrap_or(at),
                    requires_reacceptance: input.requires_reacceptance || number == 1,
                    published_by: Some(principal.user_id()),
                    published_at: at,
                })
                .on_conflict_do_nothing([
                    version::Model::TENANT_ID.key(),
                    version::Model::DOCUMENT_ID.key(),
                    version::Model::VERSION.key(),
                    version::Model::LOCALE.key(),
                ])
                .exec()
                .await?;
            if inserted == 0 {
                return Err(Error::conflict(
                    "compliance.version_exists",
                    "Version {version} already has a `{locale}` text; versions never change.",
                )
                .with_param("version", number)
                .with_param("locale", locale));
            }
            if number > latest {
                transaction
                    .update::<document::Model>()
                    .set(document::Model::CURRENT_VERSION, Some(number))
                    .set(document::Model::UPDATED_AT, at)
                    .filter(document::Model::ID.eq(doc.id))
                    .exec()
                    .await?;
            }
            let saved = transaction
                .find::<version::Model>()
                .filter(version::Model::DOCUMENT_ID.eq(doc.id))
                .filter(version::Model::VERSION.eq(number))
                .filter(version::Model::LOCALE.eq(locale.clone()))
                .one()
                .await?
                .ok_or_else(|| Error::internal("a document version vanished"))?;
            let event = events::DocumentVersionPublished {
                document_id: doc.id,
                kind: doc.kind.clone(),
                version: number,
                requires_reacceptance: saved.requires_reacceptance,
            };
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    Some(format!("compliance.document:{}", doc.id)),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Phiên bản mà đối tượng phải chấp nhận (bản mới nhất đòi chấp nhận lại, có hiệu lực tới `at`).
    async fn required_version(
        read: &TenantRead<'_>,
        doc: &document::Model,
        at: Timestamp,
    ) -> Result<Option<i32>, Error> {
        let rows = read
            .find::<version::Model>()
            .filter(version::Model::DOCUMENT_ID.eq(doc.id))
            .filter(version::Model::REQUIRES_REACCEPTANCE.eq(true))
            .filter(version::Model::EFFECTIVE_FROM.lte(at))
            .order_desc(version::Model::VERSION)
            .one()
            .await?;
        Ok(rows.map(|row| row.version))
    }

    /// Đối tượng đã chấp nhận phiên bản `required` (hay mới hơn) của văn bản `doc` chưa.
    async fn has_accepted(
        read: &TenantRead<'_>,
        doc: &document::Model,
        subject: &Subject,
        required: i32,
    ) -> Result<bool, Error> {
        let (kind, id) = subject.columns();
        read.find::<acceptance::Model>()
            .filter(acceptance::Model::DOCUMENT_ID.eq(doc.id))
            .filter(acceptance::Model::SUBJECT_KIND.eq(kind.to_owned()))
            .filter(acceptance::Model::SUBJECT_ID.eq(id))
            .filter(acceptance::Model::VERSION.gte(required))
            .exists()
            .await
    }

    /// Văn bản đối tượng còn phải chấp nhận: (văn bản, phiên bản phải chấp nhận).
    pub(crate) async fn pending_acceptances(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        page: &PageRequest,
    ) -> Result<Page<(document::Model, version::Model)>, Error> {
        let read = tenant.db().read();
        let documents = read
            .find::<document::Model>()
            .filter(document::Model::ORG_KEY.eq(String::new()))
            .all()
            .await?;
        let at = Timestamp::now();
        let mut pending = Vec::new();
        for doc in documents {
            let Some(required) = Self::required_version(&read, &doc, at).await? else {
                continue;
            };
            if Self::has_accepted(&read, &doc, subject, required).await? {
                continue;
            }
            // Bản để chấp nhận: bản mới nhất đã có hiệu lực (có thể mới hơn bản bắt buộc).
            let current = Self::current_version(&read, doc.id, at).await?;
            if let Some(current) = current {
                pending.push((doc, current));
            }
        }
        // Một trang (`page_of`): việc "còn phải chấp nhận" tính trong code cho từng văn bản, và tập này bị chặn
        // theo cấu trúc — chỉ văn bản cấp khách (`org_key` rỗng), mỗi loại của `DOCUMENT_KINDS` tối đa một.
        page_of(pending, |(doc, _)| doc.kind.clone(), page)
    }

    /// Ghi chấp nhận (gọi lại vô hại).
    pub(crate) async fn accept(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        subject: &Subject,
        input: NewAcceptance,
    ) -> Result<acceptance::Model, Error> {
        if !["web", "mobile_app", "api", "mcp", "in_store"].contains(&input.channel.as_str()) {
            return Err(Error::validation(vec![FieldError::new(
                "channel",
                "invalid",
                "must be `web`, `mobile_app`, `api`, `mcp` or `in_store`",
            )]));
        }
        if !["checkbox", "click_wrap", "signature"].contains(&input.method.as_str()) {
            return Err(Error::validation(vec![FieldError::new(
                "method",
                "invalid",
                "must be `checkbox`, `click_wrap` or `signature`",
            )]));
        }
        let db = tenant.db();
        let found = db
            .read()
            .find::<version::Model>()
            .filter(version::Model::ID.eq(input.version_id))
            .one()
            .await?
            .ok_or_else(version_not_found)?;
        let (kind, id) = subject.columns();
        let transaction = db.begin_write().await?;
        let inserted = transaction
            .insert(acceptance::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                document_id: found.document_id,
                version: found.version,
                version_id: found.id,
                subject_kind: kind.to_owned(),
                subject_id: id.clone(),
                accepted_by: actor.user_id,
                channel: input.channel.clone(),
                method: input.method.clone(),
                ip_fingerprint: input.ip_fingerprint.clone(),
                user_agent: input
                    .user_agent
                    .as_ref()
                    .map(|agent| agent.chars().take(300).collect()),
                sha256: found.sha256.clone(),
                accepted_at: now(),
            })
            .on_conflict_do_nothing([
                acceptance::Model::TENANT_ID.key(),
                acceptance::Model::VERSION_ID.key(),
                acceptance::Model::SUBJECT_KIND.key(),
                acceptance::Model::SUBJECT_ID.key(),
            ])
            .exec()
            .await?;
        if inserted == 1 {
            let event = events::DocumentAccepted {
                document_id: found.document_id,
                version: found.version,
                subject_kind: kind.to_owned(),
                subject_id: (kind != "email").then(|| id.clone()),
                channel: input.channel.clone(),
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("compliance.document:{}", found.document_id)),
                    &event,
                )
                .await?;
        }
        let saved = transaction
            .find::<acceptance::Model>()
            .filter(acceptance::Model::VERSION_ID.eq(found.id))
            .filter(acceptance::Model::SUBJECT_KIND.eq(kind.to_owned()))
            .filter(acceptance::Model::SUBJECT_ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("an acceptance vanished"))?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// `AcceptanceGate::require_accepted`.
    pub(crate) async fn require_accepted(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        kind: &str,
    ) -> Result<(), Error> {
        let read = tenant.db().read();
        let Some(doc) = Self::document_by_kind(&read, kind).await? else { return Ok(()) };
        let Some(required) = Self::required_version(&read, &doc, Timestamp::now()).await? else {
            return Ok(());
        };
        if Self::has_accepted(&read, &doc, subject, required).await? {
            Ok(())
        } else {
            Err(acceptance_required(&doc.title, required))
        }
    }

    /// `AcceptanceGate::accept_current`.
    pub(crate) async fn accept_current(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        kind: &str,
        channel: &str,
    ) -> Result<Option<Uuid>, Error> {
        let read = tenant.db().read();
        let Some(doc) = Self::document_by_kind(&read, kind).await? else { return Ok(None) };
        let current = Self::current_version(&read, doc.id, Timestamp::now()).await?;
        let Some(current) = current else { return Ok(None) };
        let input = NewAcceptance {
            version_id: current.id,
            channel: channel.to_owned(),
            method: "checkbox".to_owned(),
            ip_fingerprint: None,
            user_agent: None,
        };
        self.accept(tenant, Actor::system(), subject, input).await?;
        Ok(Some(current.id))
    }

    pub(crate) async fn list_acceptances(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        document_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<acceptance::Model>, Error> {
        self.document_for(tenant, principal, document_id).await?;
        tenant
            .db()
            .read()
            .find::<acceptance::Model>()
            .filter(acceptance::Model::DOCUMENT_ID.eq(document_id))
            .page(acceptance::Model::ID, page)
            .await
    }

    /// Số đối tượng đã chấp nhận theo phiên bản.
    pub(crate) async fn acceptance_stats(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        document_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<(i32, u64)>, Error> {
        self.document_for(tenant, principal, document_id).await?;
        // `GROUP BY version` trong SQL, keyset theo số phiên bản (khoá của nhóm) ngay trong `WHERE`: database chỉ
        // trả `limit + 1` nhóm (index `compliance_acceptances_stats_idx`).
        let after = page
            .text_key_after(STATS_CURSOR)?
            .map(|key| key.parse::<i32>().map_err(|_| invalid_cursor()))
            .transpose()?;
        let read = tenant.db().read();
        let of_document = || {
            read.find::<acceptance::Model>().filter(acceptance::Model::DOCUMENT_ID.eq(document_id))
        };
        let total = if page.wants_total() {
            let total = of_document()
                .select((acceptance::Model::VERSION,))
                .group_by(acceptance::Model::VERSION)
                .count_groups()
                .await?;
            Some(u64::try_from(total).unwrap_or_default())
        } else {
            None
        };
        let ascending = page.order() == Order::Asc;
        let mut select = of_document();
        if let Some(after) = after {
            select = select.filter(if ascending {
                acceptance::Model::VERSION.gt(after)
            } else {
                acceptance::Model::VERSION.lt(after)
            });
        }
        let select = select
            .select((acceptance::Model::VERSION, count::<acceptance::Model>()))
            .group_by(acceptance::Model::VERSION);
        let select = if ascending {
            select.order_asc(acceptance::Model::VERSION)
        } else {
            select.order_desc(acceptance::Model::VERSION)
        };
        let mut rows: Vec<(i32, i64)> = select.limit(u64::from(page.limit()) + 1).all().await?;
        let has_more = rows.len() > page.limit() as usize;
        rows.truncate(page.limit() as usize);
        let next = has_more
            .then(|| rows.last())
            .flatten()
            .map(|(version, _)| text_key_cursor(STATS_CURSOR, &version.to_string()));
        Ok(Page {
            data: rows
                .into_iter()
                .map(|(version, accepted)| (version, u64::try_from(accepted).unwrap_or_default()))
                .collect(),
            pagination: Pagination::new(page.limit(), next).with_total(total),
        })
    }

    /// Bản hiện hành công khai của văn bản `kind` theo ngôn ngữ (không có bản ngôn ngữ đó: bản đầu
    /// tiên của phiên bản hiện hành).
    pub(crate) async fn public_document(
        &self,
        tenant: &TenantContext,
        kind: &str,
        locale: Option<&str>,
    ) -> Result<(document::Model, version::Model), Error> {
        let read = tenant.db().read();
        let doc = Self::document_by_kind(&read, kind).await?.ok_or_else(document_not_found)?;
        let latest = Self::current_version(&read, doc.id, Timestamp::now())
            .await?
            .ok_or_else(document_not_found)?;
        let localized = match locale {
            Some(locale) => {
                read.find::<version::Model>()
                    .filter(version::Model::DOCUMENT_ID.eq(doc.id))
                    .filter(version::Model::VERSION.eq(latest.version))
                    .filter(version::Model::LOCALE.eq(locale.to_owned()))
                    .one()
                    .await?
            }
            None => None,
        };
        Ok((doc, localized.unwrap_or(latest)))
    }

    /// Bản mới nhất (số phiên bản lớn nhất) đã có hiệu lực tới `at` của văn bản `document_id`.
    async fn current_version(
        read: &TenantRead<'_>,
        document_id: Uuid,
        at: Timestamp,
    ) -> Result<Option<version::Model>, Error> {
        read.find::<version::Model>()
            .filter(version::Model::DOCUMENT_ID.eq(document_id))
            .filter(version::Model::EFFECTIVE_FROM.lte(at))
            .order_desc(version::Model::VERSION)
            .one()
            .await
    }
}

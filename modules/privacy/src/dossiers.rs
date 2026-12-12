//! Hồ sơ theo luật của bên kiểm soát (khách): sổ hoạt động xử lý dữ liệu cá nhân, hồ sơ đánh giá tác động xử lý, hồ
//! sơ đánh giá tác động chuyển dữ liệu ra nước ngoài. Nội dung bắt buộc là DỮ LIỆU có ngày hiệu lực
//! (`rules/vn.json`, mục `dossiers`), không viết cứng ở đây: code chỉ biết "trường nào bắt buộc, là chữ hay danh sách,
//! điền sẵn từ đâu".
//!
//! Vòng đời một phiên bản: `draft` (sửa thoải mái) → `final` (đã lập: đủ trường bắt buộc theo bộ quy định đang hiệu
//! lực, không sửa nữa) → `submitted` (đã nộp cơ quan chuyên trách: ngày nộp, số tiếp nhận). Cập nhật hồ sơ đã lập là
//! lập PHIÊN BẢN MỚI (chép nội dung bản mới nhất thành nháp `version + 1`); khi bản mới được lập, bản trước ghi
//! `superseded_by`. Bản đã nộp vì thế giữ đúng như lúc nộp.
//!
//! Không nộp tự động lên cổng cơ quan nhà nước: module không gọi mạng ra ngoài; người phụ trách nộp rồi ghi lại.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::{Keep, Processor};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::controller;
use crate::entity::{Dossier, Notice, Purpose};
use crate::events::{self, DossierSnapshot};
use crate::permissions::{DOSSIERS_MANAGE, DOSSIERS_READ};
use crate::rules::{DOSSIER_KINDS, DossierRule, RuleVersion};
use crate::service::{PrivacyService, invalid, now, one_of, past_moment, staff, text};

pub(crate) const DRAFT: &str = "draft";
pub(crate) const FINAL: &str = "final";
pub(crate) const SUBMITTED: &str = "submitted";
pub(crate) const STATUSES: [&str; 3] = [DRAFT, FINAL, SUBMITTED];

/// Một trường chữ: tối đa chừng này ký tự; một trường danh sách: tối đa chừng này dòng, mỗi dòng tối đa chừng kia.
const TEXT_MAX: usize = 20_000;
const LIST_MAX: usize = 200;
const LINE_MAX: usize = 2_000;
/// Số mục đích đọc khi điền sẵn (khách khai vài chục; hơn thì phần còn lại tự điền).
const PREFILL_PURPOSES: u64 = 500;

/// Hồ sơ mới.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewDossier {
    pub kind: String,
    pub title: String,
    pub content: Map<String, Value>,
    /// Điền sẵn các trường có nguồn (`prefill` của bộ quy định) mà `content` chưa có.
    pub prefill: bool,
}

/// Sửa một bản nháp; `None` giữ nguyên. Trong `content`: khoá có giá trị thay giá trị cũ, `null` bỏ trường.
#[derive(Debug, Clone, Default)]
pub(crate) struct DossierChanges {
    pub title: Option<String>,
    pub content: Option<Map<String, Value>>,
}

/// Lọc danh sách.
#[derive(Debug, Clone, Default)]
pub(crate) struct DossierFilter {
    pub kind: Option<String>,
    pub status: Option<String>,
    pub series_id: Option<Uuid>,
}

/// One item of an exported dossier, in the order of the legal form.
#[derive(Debug, Clone, serde::Serialize, autoxide_kernel::http::Schema)]
pub(crate) struct ExportItem {
    pub key: String,
    /// The item as the legal text names it (Vietnamese).
    pub label: String,
    pub required: bool,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
    /// The text, or the list of lines; `null` when not filled in.
    pub value: Value,
}

/// Bản xuất một phiên bản hồ sơ.
pub(crate) struct Exported {
    pub dossier: Dossier,
    pub rule: DossierRule,
    pub sources: Vec<String>,
    pub items: Vec<ExportItem>,
    pub missing: Vec<String>,
}

impl PrivacyService {
    /// Mở một hồ sơ mới (bản 1, nháp). Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn create_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewDossier,
    ) -> Result<Dossier, Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let at = now();
        let rules = self.rules.at(at);
        let mut problems = Vec::new();
        one_of(&mut problems, "kind", &input.kind, &DOSSIER_KINDS);
        let title = text(&mut problems, "title", &input.title, 1, 200);
        let rule = rules.dossiers.get(&input.kind);
        let mut content = Map::new();
        if let Some(rule) = rule {
            merge(&mut problems, rule, &mut content, input.content);
        }
        invalid(problems)?;
        let Some(rule) = rule else { return Err(Error::internal("dossier kind checked above")) };
        if input.prefill {
            // Đọc nguồn TRƯỚC khi mở transaction ghi (sổ bên xử lý có thể hỏi cấu hình của từng module).
            for (key, value) in self.prefilled(tenant, rule).await? {
                content.entry(key).or_insert(value);
            }
        }
        let id = Uuid::now_v7();
        let dossier = Dossier {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            series_id: id,
            version: 1,
            kind: input.kind,
            title,
            status: DRAFT.to_owned(),
            content: Value::Object(content).to_string(),
            rule_version: rules.effective_from.clone(),
            superseded_by: None,
            finalized_at: None,
            submitted_at: None,
            submission_reference: None,
            created_by: Some(principal.user_id()),
            created_at: at,
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(dossier.clone()).exec().await?;
        self.created(&transaction, tenant, principal, &dossier).await?;
        transaction.commit().await?;
        Ok(dossier)
    }

    /// Một trang hồ sơ (mọi phiên bản), mới trước theo mặc định. Cần `privacy.dossiers.read` ở nút gốc.
    pub(crate) async fn list_dossiers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: DossierFilter,
        page: &PageRequest,
    ) -> Result<Page<Dossier>, Error> {
        staff(principal, &DOSSIERS_READ)?;
        let mut problems = Vec::new();
        if let Some(kind) = &filter.kind {
            one_of(&mut problems, "kind", kind, &DOSSIER_KINDS);
        }
        if let Some(status) = &filter.status {
            one_of(&mut problems, "status", status, &STATUSES);
        }
        invalid(problems)?;
        let read = tenant.db().read();
        let mut find = read.find::<Dossier>();
        if let Some(kind) = filter.kind {
            find = find.filter(Dossier::KIND.eq(kind));
        }
        if let Some(status) = filter.status {
            find = find.filter(Dossier::STATUS.eq(status));
        }
        if let Some(series) = filter.series_id {
            find = find.filter(Dossier::SERIES_ID.eq(series));
        }
        find.page(Dossier::ID, page).await
    }

    /// Phiên bản `id`. Cần `privacy.dossiers.read` ở nút gốc.
    pub(crate) async fn get_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Dossier, Error> {
        staff(principal, &DOSSIERS_READ)?;
        find_dossier(tenant, id).await
    }

    /// Sửa tiêu đề / nội dung một bản nháp. Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn update_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: DossierChanges,
    ) -> Result<Dossier, Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let mut problems = Vec::new();
        let title = changes.title.map(|value| text(&mut problems, "title", &value, 1, 200));
        let at = now();
        // Bản nháp luôn theo bộ quy định ĐANG hiệu lực (như lúc lập): luật đổi bộ trường trong lúc soạn thì sửa nháp
        // theo bộ mới được ngay, không kẹt giữa bộ cũ (lúc mở nháp) và bộ mới (lúc lập).
        let rules = self.rules.at(at);
        let transaction = tenant.db().begin_write().await?;
        let before = locked(&transaction, id).await?;
        if before.status != DRAFT {
            return Err(not_draft(id));
        }
        let rule = kind_rule(rules, &before.kind)?;
        let mut content = parse_content(&before)?;
        // Lỗi tiêu đề và lỗi nội dung báo cùng một lần.
        if let Some(changes) = changes.content {
            merge(&mut problems, rule, &mut content, changes);
        }
        invalid(problems)?;
        let mut after = before.clone();
        after.title = title.unwrap_or(after.title);
        after.content = Value::Object(content).to_string();
        after.rule_version = rules.effective_from.clone();
        after.updated_at = at;
        self.save(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Lập (chốt) bản nháp: đủ mọi trường bắt buộc theo bộ quy định ĐANG hiệu lực (luật có thể đổi trong lúc soạn),
    /// rồi không sửa nữa. Bản trước của cùng hồ sơ ghi `superseded_by`. Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn finalize_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Dossier, Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let at = now();
        let rules = self.rules.at(at);
        let transaction = tenant.db().begin_write().await?;
        let before = locked(&transaction, id).await?;
        if before.status != DRAFT {
            return Err(not_draft(id));
        }
        let rule = kind_rule(rules, &before.kind)?;
        let stored = parse_content(&before)?;
        let mut problems = Vec::new();
        // Kiểm lại MỌI giá trị theo bộ đang hiệu lực (khoá lạ, sai kiểu chữ / danh sách): nháp chép từ bộ cũ có thể
        // còn khoá hay kiểu bộ mới không nhận.
        let mut content = Map::new();
        merge(&mut problems, rule, &mut content, stored);
        for key in missing(rule, &content) {
            problems.push(FieldError::new(
                format!("content.{key}"),
                "required",
                "must be filled in before the dossier is completed",
            ));
        }
        invalid(problems)?;
        let previous = transaction
            .find::<Dossier>()
            .filter(Dossier::SERIES_ID.eq(before.series_id))
            .filter(Dossier::VERSION.lt(before.version))
            .filter(Dossier::SUPERSEDED_BY.is_null())
            .for_update()
            .all()
            .await?;
        for old in previous {
            let mut replaced = old.clone();
            replaced.superseded_by = Some(before.id);
            replaced.updated_at = at;
            self.save(&transaction, tenant, principal, &old, &replaced).await?;
        }
        let mut after = before.clone();
        after.status = FINAL.to_owned();
        after.rule_version = rules.effective_from.clone();
        after.finalized_at = Some(at);
        after.updated_at = at;
        self.save(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Ghi đã nộp bản đã lập cho cơ quan chuyên trách (ngày nộp, số tiếp nhận). Chỉ bản đã lập, chưa nộp, chưa bị bản
    /// mới thay. Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn record_dossier_submission(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        submitted_at: Option<Timestamp>,
        reference: Option<String>,
    ) -> Result<Dossier, Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let at = now();
        let mut problems = Vec::new();
        let submitted_at = past_moment(&mut problems, "submitted_at", submitted_at, at);
        let reference = reference.map(|value| text(&mut problems, "reference", &value, 1, 200));
        // Lỗi giá trị (kể cả ngày nộp trước lúc lập, cần đọc bản hồ sơ) báo cùng một lần, sau các lỗi trạng thái.
        let transaction = tenant.db().begin_write().await?;
        let before = locked(&transaction, id).await?;
        if self
            .rule_version_of(&before)?
            .dossiers
            .get(&before.kind)
            .is_some_and(|rule| rule.submit_within_days.is_none())
        {
            return Err(Error::conflict(
                "privacy.dossier_not_filed",
                "Dossier `{id}` is a kind that is kept, not filed with the authority (`submit_within_days` is `null`).",
            )
            .with_param("id", id));
        }
        match before.status.as_str() {
            DRAFT => {
                return Err(Error::conflict(
                    "privacy.dossier_not_final",
                    "Dossier `{id}` is a draft; complete it (`POST /privacy/dossiers/{id}/finalize`) before recording that it was filed.",
                )
                .with_param("id", id));
            }
            SUBMITTED => {
                return Err(Error::conflict(
                    "privacy.dossier_already_submitted",
                    "The filing of dossier `{id}` is already recorded; it cannot be overwritten.",
                )
                .with_param("id", id));
            }
            _ => {}
        }
        if before.superseded_by.is_some() {
            return Err(superseded(id));
        }
        if before.finalized_at.is_some_and(|finalized| submitted_at < finalized) {
            problems.push(FieldError::new(
                "submitted_at",
                "range",
                "must not be before the dossier was completed (`finalized_at`)",
            ));
        }
        invalid(problems)?;
        let mut after = before.clone();
        after.status = SUBMITTED.to_owned();
        after.submitted_at = Some(submitted_at);
        after.submission_reference = reference;
        after.updated_at = at;
        self.save(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Lập phiên bản mới (nháp `version + 1`, chép nội dung) từ bản mới nhất đã lập hay đã nộp, để cập nhật hồ sơ khi
    /// hoạt động xử lý thay đổi. Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn revise_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Dossier, Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let base = locked(&transaction, id).await?;
        if base.superseded_by.is_some() {
            return Err(superseded(id));
        }
        let versions = transaction
            .find::<Dossier>()
            .filter(Dossier::SERIES_ID.eq(base.series_id))
            .for_update()
            .all()
            .await?;
        if let Some(draft) = versions.iter().find(|version| version.status == DRAFT) {
            return Err(Error::conflict(
                "privacy.dossier_draft_exists",
                "Dossier `{id}` already has a draft (`{draft}`); edit or complete that one.",
            )
            .with_param("id", id)
            .with_param("draft", draft.id));
        }
        let latest = versions.iter().map(|version| version.version).max().unwrap_or(base.version);
        let new_id = Uuid::now_v7();
        let dossier = Dossier {
            id: new_id,
            tenant_id: TenantKey::new(tenant.id()),
            series_id: base.series_id,
            version: latest + 1,
            kind: base.kind.clone(),
            title: base.title.clone(),
            status: DRAFT.to_owned(),
            content: base.content.clone(),
            rule_version: self.rules.at(at).effective_from.clone(),
            superseded_by: None,
            finalized_at: None,
            submitted_at: None,
            submission_reference: None,
            created_by: Some(principal.user_id()),
            created_at: at,
            updated_at: at,
        };
        transaction.insert(dossier.clone()).exec().await?;
        self.created(&transaction, tenant, principal, &dossier).await?;
        transaction.commit().await?;
        Ok(dossier)
    }

    /// Bỏ một bản NHÁP (lập nhầm, hay bản mới không dùng nữa): xoá hẳn dòng — nháp chưa là hồ sơ của ai, bản đã lập
    /// thì không bao giờ xoá. Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn delete_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let draft = locked(&transaction, id).await?;
        if draft.status != DRAFT {
            return Err(not_draft(id));
        }
        transaction.delete::<Dossier>().filter(Dossier::ID.eq(id)).exec().await?;
        let event = events::DossierDeleted(Change::deleted(DossierSnapshot::from(&draft)));
        let subject = events::dossier_subject(draft.series_id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await
    }

    /// Bản xuất của phiên bản `id`: mọi trường theo thứ tự của bộ quy định đã dùng, kèm tên theo văn bản và căn cứ.
    /// Cần `privacy.dossiers.read` ở nút gốc.
    pub(crate) async fn export_dossier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Exported, Error> {
        staff(principal, &DOSSIERS_READ)?;
        let dossier = find_dossier(tenant, id).await?;
        // Nháp: theo bộ quy định đang hiệu lực (như lúc lập), để `missing` rỗng đúng khi lập được.
        let version = if dossier.status == DRAFT {
            self.rules.at(now())
        } else {
            self.rule_version_of(&dossier)?
        };
        let rule = kind_rule(version, &dossier.kind)?.clone();
        let content = parse_content(&dossier)?;
        let items = rule
            .fields
            .iter()
            .map(|field| ExportItem {
                key: field.key.clone(),
                label: field.label.clone(),
                required: field.required,
                basis: field.basis.clone(),
                value: content.get(&field.key).cloned().unwrap_or(Value::Null),
            })
            .collect();
        let missing = missing(&rule, &content);
        // Bản xuất nêu đúng bộ quy định đã dùng để liệt kê mục (nháp: bộ đang hiệu lực).
        let mut dossier = dossier;
        dossier.rule_version = version.effective_from.clone();
        Ok(Exported { sources: version.sources.clone(), dossier, rule, items, missing })
    }

    /// Bộ quy định của một phiên bản hồ sơ (theo ngày hiệu lực đã lưu).
    fn rule_version_of(&self, dossier: &Dossier) -> Result<&RuleVersion, Error> {
        self.rules.version(&dossier.rule_version).ok_or_else(|| {
            Error::internal(format!(
                "privacy rules version `{}` of dossier {} is missing",
                dossier.rule_version, dossier.id
            ))
        })
    }

    async fn created(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        dossier: &Dossier,
    ) -> Result<(), Error> {
        let event = events::DossierCreated(Change::created(DossierSnapshot::from(dossier)));
        let subject = events::dossier_subject(dossier.series_id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }

    async fn save(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Dossier,
        after: &Dossier,
    ) -> Result<(), Error> {
        transaction
            .update::<Dossier>()
            .set(Dossier::TITLE, after.title.clone())
            .set(Dossier::STATUS, after.status.clone())
            .set(Dossier::CONTENT, after.content.clone())
            .set(Dossier::RULE_VERSION, after.rule_version.clone())
            .set(Dossier::SUPERSEDED_BY, after.superseded_by)
            .set(Dossier::FINALIZED_AT, after.finalized_at)
            .set(Dossier::SUBMITTED_AT, after.submitted_at)
            .set(Dossier::SUBMISSION_REFERENCE, after.submission_reference.clone())
            .set(Dossier::UPDATED_AT, after.updated_at)
            .filter(Dossier::ID.eq(after.id))
            .exec()
            .await?;
        let change = Change::updated(DossierSnapshot::from(before), DossierSnapshot::from(after));
        let event = events::DossierUpdated(change);
        let subject = events::dossier_subject(after.series_id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }

    /// Bản nháp đầu tiên của các trường có nguồn (`prefill`), từ dữ liệu core: mục đích khách đã khai (bảng của chính
    /// module), hồ sơ pháp nhân của khách (cũng bảng của module), sổ bên xử lý và hạn lưu (công cụ kernel). Không đọc
    /// bảng của module khác.
    async fn prefilled(
        &self,
        tenant: &TenantContext,
        rule: &DossierRule,
    ) -> Result<Vec<(String, Value)>, Error> {
        let sources: BTreeSet<&str> =
            rule.fields.iter().filter_map(|field| field.prefill.as_deref()).collect();
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        let purposes = declared_purposes(tenant).await?;
        let processors = self.processors.for_tenant(tenant).await?;
        // Hồ sơ pháp nhân CHÉP vào nội dung ngay đây: sửa hồ sơ pháp nhân sau này không đổi hồ sơ đã có.
        let controller = controller::profile(tenant).await?;
        let mut filled = Vec::new();
        for field in &rule.fields {
            let Some(source) = field.prefill.as_deref() else { continue };
            let lines = match source {
                "purposes" => purposes.iter().map(|(purpose, _)| purpose_line(purpose)).collect(),
                "data_kinds" => {
                    let mut kinds = BTreeSet::new();
                    for (_, notice) in &purposes {
                        kinds.extend(crate::service::split_kinds(&notice.data_kinds));
                    }
                    for processor in &processors {
                        kinds.extend(processor.data.iter().cloned());
                    }
                    kinds.into_iter().collect()
                }
                "sensitive_data" => purposes
                    .iter()
                    .filter(|(_, notice)| notice.sensitive)
                    .map(|(purpose, notice)| {
                        format!("{}: {}", purpose.name, notice.data_kinds.replace(',', ", "))
                    })
                    .collect(),
                "recipients" => processors.iter().map(processor_line).collect(),
                "controller_and_recipients" => controller
                    .iter()
                    .map(controller::party_line)
                    .chain(processors.iter().map(processor_line))
                    .collect(),
                "controller_and_processors_abroad" => controller
                    .iter()
                    .map(controller::party_line)
                    .chain(
                        processors
                            .iter()
                            .filter(|processor| processor.outside(self.rules.country()))
                            .map(processor_line),
                    )
                    .collect(),
                "protection_contacts" => {
                    controller.iter().flat_map(controller::protection_lines).collect()
                }
                "processors_abroad" => processors
                    .iter()
                    .filter(|processor| processor.outside(self.rules.country()))
                    .map(processor_line)
                    .collect(),
                "destination_countries" => processors
                    .iter()
                    .filter(|processor| processor.outside(self.rules.country()))
                    .map(|processor| {
                        processor
                            .country
                            .clone()
                            .unwrap_or_else(|| format!("? ({})", processor.name))
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                "retention" => self
                    .retention
                    .all()
                    .iter()
                    .map(|(module, policy)| {
                        format!(
                            "{module} / {}: {} — {}",
                            policy.name,
                            policy.description,
                            keep_text(policy.keep)
                        )
                    })
                    .collect(),
                _ => continue,
            };
            let lines: Vec<String> = lines;
            if lines.is_empty() {
                continue;
            }
            // Dòng tự điền theo cùng giới hạn như dòng người gọi gửi (mô tả mục đích có thể dài hơn một dòng).
            let lines: Vec<String> = lines
                .into_iter()
                .take(LIST_MAX)
                .map(|line| line.chars().take(LINE_MAX).collect())
                .collect();
            let value = if field.list {
                Value::from(lines)
            } else {
                Value::from(lines.join("\n").chars().take(TEXT_MAX).collect::<String>())
            };
            filled.push((field.key.clone(), value));
        }
        Ok(filled)
    }
}

/// Mục đích đang bật của khách, với thông báo đang dùng.
async fn declared_purposes(tenant: &TenantContext) -> Result<Vec<(Purpose, Notice)>, Error> {
    // Dữ liệu này dẫn tới một lần ghi (nội dung hồ sơ): đọc bản vừa commit, không bản sao có thể trễ.
    let read = tenant.db().read_latest();
    let purposes = read
        .find::<Purpose>()
        .filter(Purpose::ACTIVE.eq(true))
        .order_asc(Purpose::ID)
        .limit(PREFILL_PURPOSES)
        .all()
        .await?;
    if purposes.is_empty() {
        return Ok(Vec::new());
    }
    let notices = read
        .find::<Notice>()
        .filter(Notice::PURPOSE_ID.is_in(purposes.iter().map(|purpose| purpose.id)))
        .all()
        .await?;
    let mut by_purpose: BTreeMap<(Uuid, i32), Notice> =
        notices.into_iter().map(|notice| ((notice.purpose_id, notice.version), notice)).collect();
    Ok(purposes
        .into_iter()
        .filter_map(|purpose| {
            let notice = by_purpose.remove(&(purpose.id, purpose.version))?;
            Some((purpose, notice))
        })
        .collect())
}

fn purpose_line(purpose: &Purpose) -> String {
    if purpose.description.trim().is_empty() {
        format!("{} ({})", purpose.name, purpose.key)
    } else {
        format!("{} ({}): {}", purpose.name, purpose.key, purpose.description)
    }
}

fn processor_line(processor: &Processor) -> String {
    let mut line = format!("{} — {}", processor.name, processor.service.as_str());
    if let Some(purpose) = &processor.purpose {
        line.push_str(&format!("; {purpose}"));
    }
    if !processor.data.is_empty() {
        line.push_str(&format!("; data: {}", processor.data.join(", ")));
    }
    if !processor.subjects.is_empty() {
        line.push_str(&format!("; subjects: {}", processor.subjects.join(", ")));
    }
    line.push_str(&format!("; country: {}", processor.country.as_deref().unwrap_or("not known")));
    line
}

fn keep_text(keep: Keep) -> String {
    match keep {
        Keep::Days(days) => format!("{days} days"),
        Keep::UntilDeleted => "until deleted".to_owned(),
        Keep::Forever => "kept permanently".to_owned(),
    }
}

/// Áp `changes` lên `content`: khoá phải là trường của hồ sơ; chữ với trường chữ, danh sách chữ với trường danh sách;
/// `null` bỏ trường; chuỗi rỗng / danh sách rỗng cũng bỏ (chưa điền).
fn merge(
    problems: &mut Vec<FieldError>,
    rule: &DossierRule,
    content: &mut Map<String, Value>,
    changes: Map<String, Value>,
) {
    for (key, value) in changes {
        let path = format!("content.{key}");
        // `null` luôn bỏ được một khoá, kể cả khoá bộ quy định mới đã bỏ (để lập được nháp chép từ bản cũ).
        if value.is_null() {
            content.remove(&key);
            continue;
        }
        let Some(field) = rule.field(&key) else {
            problems.push(FieldError::new(
                path,
                "unknown",
                "is not an item of this dossier; see `GET /privacy/rules`",
            ));
            continue;
        };
        match (&value, field.list) {
            (Value::String(raw), false) => {
                let trimmed = raw.trim();
                if trimmed.chars().count() > TEXT_MAX {
                    problems.push(
                        FieldError::new(path, "length", "must be at most {max} characters long")
                            .with_param("max", TEXT_MAX),
                    );
                } else if trimmed.is_empty() {
                    content.remove(&key);
                } else {
                    content.insert(key, Value::from(trimmed));
                }
            }
            (Value::Array(items), true) => {
                let lines: Option<Vec<String>> = items
                    .iter()
                    .map(|item| item.as_str().map(|line| line.trim().to_owned()))
                    .collect();
                match lines {
                    Some(lines)
                        if lines.len() <= LIST_MAX
                            && lines.iter().all(|line| line.chars().count() <= LINE_MAX) =>
                    {
                        let lines: Vec<String> =
                            lines.into_iter().filter(|line| !line.is_empty()).collect();
                        if lines.is_empty() {
                            content.remove(&key);
                        } else {
                            content.insert(key, Value::from(lines));
                        }
                    }
                    _ => problems.push(
                        FieldError::new(
                            path,
                            "format",
                            "must be at most {count} lines of text, each at most {max} characters long",
                        )
                        .with_param("count", LIST_MAX)
                        .with_param("max", LINE_MAX),
                    ),
                }
            }
            (_, true) => {
                problems.push(FieldError::new(path, "type", "must be a list of text lines"))
            }
            (_, false) => problems.push(FieldError::new(path, "type", "must be a text")),
        }
    }
}

/// Trường bắt buộc chưa điền, theo thứ tự của bộ quy định.
fn missing(rule: &DossierRule, content: &Map<String, Value>) -> Vec<String> {
    rule.fields
        .iter()
        .filter(|field| field.required && !content.contains_key(&field.key))
        .map(|field| field.key.clone())
        .collect()
}

fn kind_rule<'a>(version: &'a RuleVersion, kind: &str) -> Result<&'a DossierRule, Error> {
    version.dossiers.get(kind).ok_or_else(|| {
        Error::internal(format!(
            "privacy rules {} have no dossier kind `{kind}`",
            version.effective_from
        ))
    })
}

pub(crate) fn parse_content(dossier: &Dossier) -> Result<Map<String, Value>, Error> {
    match serde_json::from_str(&dossier.content) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Error::internal(format!("dossier {} has malformed content", dossier.id))),
    }
}

async fn find_dossier(tenant: &TenantContext, id: Uuid) -> Result<Dossier, Error> {
    tenant
        .db()
        .read()
        .find::<Dossier>()
        .filter(Dossier::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| dossier_not_found(id))
}

/// Phiên bản `id`, sau khi khoá MỌI phiên bản của cùng hồ sơ theo thứ tự `version` tới hết transaction. Mọi lệnh ghi
/// (sửa, lập, ghi nộp, lập bản mới) khoá cùng một thứ tự: lập bản v2 (chạm v1) và lập bản mới từ v1 (chạm v2) không khoá
/// ngược chiều nhau, nên Postgres không deadlock (SQLite vốn xếp hàng mọi transaction ghi).
async fn locked(transaction: &TenantTx, id: Uuid) -> Result<Dossier, Error> {
    let rows: Vec<(Uuid,)> = transaction
        .find::<Dossier>()
        .filter(Dossier::ID.eq(id))
        .select((Dossier::SERIES_ID,))
        .limit(1)
        .all()
        .await?;
    let (series,) = rows.into_iter().next().ok_or_else(|| dossier_not_found(id))?;
    transaction
        .find::<Dossier>()
        .filter(Dossier::SERIES_ID.eq(series))
        .order_asc(Dossier::VERSION)
        .for_update()
        .all()
        .await?
        .into_iter()
        .find(|dossier| dossier.id == id)
        .ok_or_else(|| dossier_not_found(id))
}

fn not_draft(id: Uuid) -> Error {
    Error::conflict(
        "privacy.dossier_not_draft",
        "Dossier `{id}` is completed and cannot change; start a new version (`POST /privacy/dossiers/{id}/revisions`).",
    )
    .with_param("id", id)
}

fn superseded(id: Uuid) -> Error {
    Error::conflict(
        "privacy.dossier_superseded",
        "Dossier version `{id}` was replaced by a newer version; work on the latest one.",
    )
    .with_param("id", id)
}

pub(crate) fn dossier_not_found(id: Uuid) -> Error {
    Error::not_found("privacy.dossier_not_found", "There is no dossier `{id}`.")
        .with_param("id", id)
}

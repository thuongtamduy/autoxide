//! Dữ liệu cá nhân (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15, NĐ 356/2025/NĐ-CP — cần đối chiếu văn bản
//! gốc / người có chuyên môn pháp lý):
//!
//! - **Sổ mục đích xử lý** và căn cứ xử lý: mặc định của quy tắc `privacy.default_purposes` cộng phần
//!   khách thêm / ghi đè (`compliance_purposes`); công khai ở `GET /public/purposes`.
//! - **Thời hạn lưu** theo loại dữ liệu: sổ `RetentionCatalog` của kernel (module khai qua
//!   `Manifest::retention`) đối chiếu giới hạn của quy tắc `privacy.retention_limits`.
//! - **Sổ hoạt động xử lý**: mục đích, căn cứ, loại dữ liệu, bên nhận, thời hạn, nơi lưu.
//! - **Nơi lưu** theo khách: đọc / đặt `data_residency` qua API kernel (chỉ nhân sự nền tảng đặt).
//! - Dữ liệu cá nhân module giữ về một người dùng: xuất (`PersonalData`) và xoá khi tài khoản bị xoá
//!   (`auth.user_deleted`) — số điện thoại đã xác thực và mã một lần.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, deleted_user};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use autoxide_kernel::unstable::tenancy::require_platform;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{
    acceptance, account_verification, case, case_respondent, consent, cookie_consent, kyc_profile,
    phone_challenge, subject_request,
};
use crate::events;
use crate::permissions::{PRIVACY_MANAGE, PRIVACY_READ};
use crate::service::{ComplianceService, now};

use crate::purposes::Purpose;

/// Lời nhắc chung của mọi bản xuất pháp lý.
pub(crate) const DISCLAIMER: &str = "Generated from the configuration. Have a legal professional \
     review it before use (Personal Data Protection Law 91/2025/QH15, Decree 356/2025/ND-CP).";

/// A kind of personal data and how long it is kept.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceRetentionItem)]
pub(crate) struct RetentionItem {
    /// Module that keeps the data.
    pub module: String,
    /// `<module>.<kind>`, e.g. `forms.submissions`.
    pub name: String,
    pub description: String,
    /// `basic`, `sensitive`, `security` or `accounting`.
    pub category: DataCategory,
    /// `days`, `until_deleted` or `forever`.
    pub keep: String,
    /// Days, when `keep` is `days`.
    pub days: Option<u32>,
    /// Server setting that sets it, if any.
    pub setting: Option<String>,
    /// Longest the legal rule `privacy.retention_limits` allows for the category, in days.
    pub limit_days: Option<u32>,
    /// `ok`, `exceeds_limit` (kept longer than the limit) or `forever_not_allowed` (kept forever
    /// although the category should not be).
    pub status: String,
}

/// Where the tenant's data is kept.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceResidency)]
pub(crate) struct ResidencyView {
    pub tenant_id: Uuid,
    /// Country the tenant must keep its data in (ISO 3166-1 alpha-2, e.g. `VN`); `null` when free.
    pub data_residency: Option<String>,
    /// The placement (database) that keeps the data.
    pub placement: String,
    /// Country of that placement; `null` when unknown.
    pub placement_country: Option<String>,
    /// `true` when there is no requirement or the placement is in the required country.
    pub compliant: bool,
}

impl From<autoxide_kernel::unstable::tenancy::Residency> for ResidencyView {
    fn from(found: autoxide_kernel::unstable::tenancy::Residency) -> Self {
        let compliant = found.compliant();
        ResidencyView {
            tenant_id: found.tenant.as_uuid(),
            data_residency: found.required,
            placement: found.placement,
            placement_country: found.placement_country,
            compliant,
        }
    }
}

/// The register of processing activities.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceProcessingRegister)]
pub(crate) struct ProcessingRegister {
    /// Name of the tenant (the data controller).
    pub controller: String,
    /// The `privacy.contact` policy of the tenant, if set.
    #[schema(value_type = Option<Object>)]
    pub contact: Option<Value>,
    pub purposes: Vec<Purpose>,
    pub retention: Vec<RetentionItem>,
    pub residency: ResidencyView,
    /// Parties that receive the tenant's personal data (`GET /api/v1/compliance/processors`).
    pub processors: Vec<crate::transfers::ProcessorView>,
    pub generated_at: Timestamp,
    /// Reminder that a legal professional should review it.
    pub disclaimer: String,
}

fn keep_parts(keep: Keep) -> (&'static str, Option<u32>) {
    match keep {
        Keep::Days(days) => ("days", Some(days)),
        Keep::UntilDeleted => ("until_deleted", None),
        Keep::Forever => ("forever", None),
    }
}

/// Trạng thái của một mục so với giới hạn của quy tắc.
pub(crate) fn retention_status(
    category: DataCategory,
    keep: Keep,
    limits: &Value,
) -> (Option<u32>, &'static str) {
    let category = category.as_str();
    let limit = limits
        .get("max_days")
        .and_then(|max| max.get(category))
        .and_then(Value::as_u64)
        .and_then(|days| u32::try_from(days).ok());
    let forever_allowed = limits
        .get("forever_allowed")
        .and_then(Value::as_array)
        .is_some_and(|allowed| allowed.iter().any(|item| item.as_str() == Some(category)));
    let status = match keep {
        Keep::Forever if !forever_allowed => "forever_not_allowed",
        Keep::Days(days) if limit.is_some_and(|limit| days > limit) => "exceeds_limit",
        _ => "ok",
    };
    (limit, status)
}

/// Mục của sổ thời hạn lưu mà thời hạn thật là quy tắc `privacy.consent_proof_days`.
const CONSENT_PROOF_ITEMS: [&str; 1] = ["compliance.cookie_consents"];

impl ComplianceService {
    // ---- Thời hạn lưu --------------------------------------------------------------------------

    /// Sổ thời hạn lưu (mọi module) đối chiếu giới hạn của quy tắc `privacy.retention_limits` của vùng
    /// `jurisdiction`.
    pub(crate) async fn retention_items(
        &self,
        jurisdiction: &str,
    ) -> Result<Vec<RetentionItem>, Error> {
        let at = Timestamp::now();
        let limits: Value = self
            .effective_rule(jurisdiction, "privacy.retention_limits", at)
            .await?
            .and_then(|row| serde_json::from_str(&row.body).ok())
            .unwrap_or_default();
        let proof_days = self.consent_proof_days_in(jurisdiction).await?;
        Ok(self
            .retention
            .all()
            .iter()
            .map(|(module, policy)| {
                let keep = if CONSENT_PROOF_ITEMS.contains(&policy.name) {
                    Keep::Days(proof_days)
                } else {
                    policy.keep
                };
                let (keep_name, days) = keep_parts(keep);
                let (limit_days, status) = retention_status(policy.category, keep, &limits);
                RetentionItem {
                    module: (*module).to_owned(),
                    name: policy.name.to_owned(),
                    description: policy.description.to_owned(),
                    category: policy.category,
                    keep: keep_name.to_owned(),
                    days,
                    setting: policy.setting.map(str::to_owned),
                    limit_days,
                    status: status.to_owned(),
                }
            })
            .collect())
    }

    /// Số ngày giữ bằng chứng đồng ý (quy tắc `privacy.consent_proof_days`, mặc định 1825).
    pub(crate) async fn consent_proof_days_in(&self, jurisdiction: &str) -> Result<u32, Error> {
        Ok(self
            .effective_rule(jurisdiction, "privacy.consent_proof_days", Timestamp::now())
            .await?
            .and_then(|row| serde_json::from_str::<Value>(&row.body).ok())
            .and_then(|body| body.get("days").and_then(Value::as_u64))
            .and_then(|days| u32::try_from(days).ok())
            .unwrap_or(1825))
    }

    pub(crate) async fn retention(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<RetentionItem>, Error> {
        principal.require(&PRIVACY_READ)?;
        let jurisdiction = self.jurisdiction(tenant).await?;
        // Một trang (`page_of`): mỗi module khai dữ liệu cá nhân nó giữ trong code (sổ dựng lúc khởi động), không
        // nằm trong database. Theo module rồi tên.
        let items = self.retention_items(&jurisdiction).await?;
        page_of(items, |item| format!("{}\u{1f}{}", item.module, item.name), page)
    }

    // ---- Nơi lưu ---------------------------------------------------------------------------

    pub(crate) async fn residency(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<ResidencyView, Error> {
        principal.require(&PRIVACY_READ)?;
        Ok(self.databases.residency(tenant.id()).await?.into())
    }

    /// Đặt nơi lưu của khách `target` (mặc định khách của người gọi): nhân sự nền tảng có
    /// `compliance.privacy.manage`.
    pub(crate) async fn set_residency(
        &self,
        principal: &Principal,
        target: Option<Uuid>,
        country: Option<&str>,
    ) -> Result<ResidencyView, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        require_platform(principal)?;
        let target = target.map_or_else(|| principal.tenant_id(), TenantId::from_uuid);
        let before = self.databases.residency(target).await?;
        let after = self.databases.set_residency(target, country).await?;
        if before.required != after.required {
            let tenant = self.databases.tenant(target).await?;
            let transaction = tenant.db().begin_write().await?;
            let event = events::ResidencyChanged {
                data_residency: after.required.clone(),
                previous: before.required.clone(),
            };
            self.outbox.record(&transaction, &tenant, Actor::from(principal), None, &event).await?;
            transaction.commit().await?;
        }
        Ok(after.into())
    }

    // ---- Sổ hoạt động xử lý ------------------------------------------------------------------

    pub(crate) async fn processing_register(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<ProcessingRegister, Error> {
        principal.require(&PRIVACY_READ)?;
        let jurisdiction = self.jurisdiction(tenant).await?;
        Ok(ProcessingRegister {
            controller: tenant.name().to_owned(),
            contact: self.policy(tenant, "privacy.contact").await?,
            purposes: self.public_purposes(tenant).await?,
            retention: self.retention_items(&jurisdiction).await?,
            residency: self.databases.residency(tenant.id()).await?.into(),
            processors: self.current_processors(tenant).await?,
            generated_at: now(),
            disclaimer: DISCLAIMER.to_owned(),
        })
    }

    // ---- Người dùng bị xoá -------------------------------------------------------------------

    /// Xoá dữ liệu `compliance` giữ về người dùng `user` đã bị xoá: số điện thoại đã xác thực, mã một
    /// lần; gỡ người dùng khỏi bằng chứng đồng ý cookie. Bằng chứng đồng ý / chấp nhận văn bản và hồ sơ
    /// KYC giữ theo luật (không có email / số trong đó). Gọi lại vô hại.
    // Không dùng `self` (cả `export_user`): module đang tắt (chế độ "nghỉ", bước 70 P9) gọi được mà không
    // có service.
    pub(crate) async fn erase_user(tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<account_verification::Model>()
            .filter(account_verification::Model::USER_ID.eq(user))
            .exec()
            .await?;
        transaction
            .delete::<phone_challenge::Model>()
            .filter(phone_challenge::Model::USER_ID.eq(user))
            .exec()
            .await?;
        transaction
            .update::<cookie_consent::Model>()
            .set(cookie_consent::Model::USER_ID, None)
            .filter(cookie_consent::Model::USER_ID.eq(Some(user)))
            .exec()
            .await?;
        // Vụ việc người đó gửi: bỏ liên kết tài khoản và cách liên lạc; nội dung báo là chứng cứ của
        // vụ. Người đó thôi là bên bị phản ánh của vụ nào.
        transaction
            .update::<case::Model>()
            .set(case::Model::REPORTER_USER_ID, None)
            .set(case::Model::REPORTER_EMAIL, None)
            .set(case::Model::REPORTER_PHONE, None)
            .filter(case::Model::REPORTER_USER_ID.eq(Some(user)))
            .exec()
            .await?;
        transaction
            .delete::<case_respondent::Model>()
            .filter(case_respondent::Model::USER_ID.eq(user))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Xoá giá trị email / số điện thoại của đối tượng `kind`/`key` trong sổ đồng ý (giữ khoá băm và
    /// bản ghi để chứng minh, không gửi lại) và số đã xác thực trùng số đó. Trả số dòng đã đổi.
    pub(crate) async fn erase_contact(
        &self,
        tenant: &TenantContext,
        subject: &crate::api::ConsentSubject,
    ) -> Result<u64, Error> {
        let (kind, key, _, _) = crate::consents::subject_columns(subject);
        let transaction = tenant.db().begin_write().await?;
        let mut changed = transaction
            .update::<consent::Model>()
            .set(consent::Model::SUBJECT_VALUE, None)
            .filter(consent::Model::SUBJECT_KIND.eq(kind.to_owned()))
            .filter(consent::Model::SUBJECT_KEY.eq(key))
            .exec()
            .await?;
        if let crate::api::ConsentSubject::Phone(phone) = subject {
            changed += transaction
                .delete::<account_verification::Model>()
                .filter(
                    account_verification::Model::PHONE_KEY
                        .eq(autoxide_kernel::secret::sha256(phone)),
                )
                .exec()
                .await?;
        }
        transaction.commit().await?;
        Ok(changed)
    }

    /// Dữ liệu `compliance` giữ về người dùng `user_id` (bản xuất dữ liệu cá nhân).
    pub(crate) async fn export_user(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let db_read = tenant.db().read();
        let verification = db_read
            .find::<account_verification::Model>()
            .filter(account_verification::Model::USER_ID.eq(user_id))
            .one()
            .await?;
        let consents = db_read
            .find::<consent::Model>()
            .filter(consent::Model::SUBJECT_KIND.eq("user".to_owned()))
            .filter(consent::Model::SUBJECT_KEY.eq(user_id.to_string()))
            .order_asc(consent::Model::ID)
            .all()
            .await?;
        let kyc = db_read
            .find::<kyc_profile::Model>()
            .filter(kyc_profile::Model::SUBJECT_KIND.eq("user".to_owned()))
            .filter(kyc_profile::Model::SUBJECT_ID.eq(user_id.to_string()))
            .one()
            .await?;
        let acceptances = db_read
            .find::<acceptance::Model>()
            .filter(acceptance::Model::SUBJECT_KIND.eq("user".to_owned()))
            .filter(acceptance::Model::SUBJECT_ID.eq(user_id.to_string()))
            .order_asc(acceptance::Model::ID)
            .all()
            .await?;
        let requests = db_read
            .find::<subject_request::Model>()
            .filter(subject_request::Model::SUBJECT_KIND.eq("user".to_owned()))
            .filter(subject_request::Model::SUBJECT.eq(user_id.to_string()))
            .order_asc(subject_request::Model::ID)
            .all()
            .await?;
        let cookies = db_read
            .find::<cookie_consent::Model>()
            .filter(cookie_consent::Model::USER_ID.eq(Some(user_id)))
            .order_asc(cookie_consent::Model::ID)
            .all()
            .await?;
        Ok(json!({
            "phone_verification": verification.map(|row| json!({
                "phone": row.phone, "phone_verified_at": row.phone_verified_at,
            })),
            "consents": consents.iter().map(|row| json!({
                "purpose": row.purpose, "scope": row.scope, "channel": row.channel, "state": row.state,
                "granted_at": row.granted_at, "withdrawn_at": row.withdrawn_at,
            })).collect::<Vec<_>>(),
            "identity_verification": kyc.map(|row| json!({
                "status": row.status, "verified_name": row.verified_name, "document_kind": row.document_kind,
                "document_last4": row.document_last4, "verified_at": row.verified_at, "expires_at": row.expires_at,
            })),
            "document_acceptances": acceptances.iter().map(|row| json!({
                "document_id": row.document_id, "version": row.version, "channel": row.channel,
                "accepted_at": row.accepted_at,
            })).collect::<Vec<_>>(),
            "cookie_consents": cookies.iter().map(|row| json!({
                "consent_id": row.consent_id, "categories": serde_json::from_str::<Value>(&row.categories).unwrap_or_default(),
                "policy_version": row.policy_version, "created_at": row.created_at,
            })).collect::<Vec<_>>(),
            "subject_requests": requests.iter().map(|row| json!({
                "id": row.id, "kind": row.kind, "status": row.status, "received_at": row.received_at,
                "due_at": row.due_at, "closed_at": row.closed_at,
            })).collect::<Vec<_>>(),
            "kept_after_deletion": "Proof of consents, of accepted legal documents and the identity \
                verification result are kept for the time the law requires; the phone number is \
                deleted with the account.",
        }))
    }
}

/// Phần dữ liệu cá nhân của `compliance` trong bản xuất của người dùng.
pub(crate) struct CompliancePersonalData;

#[autoxide_kernel::async_trait]
impl PersonalData for CompliancePersonalData {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        ComplianceService::export_user(tenant, user_id).await
    }
}

/// Nghe `auth.user_deleted` — cả khi module đang tắt.
pub(crate) struct UserDeletedListener;

#[autoxide_kernel::async_trait]
impl EventHandler for UserDeletedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        match deleted_user(event) {
            Some(user) => ComplianceService::erase_user(&event.tenant, user).await,
            None => Ok(()),
        }
    }
}

/// `autoxide doctor`: loại dữ liệu cá nhân giữ mãi hay quá giới hạn của quy tắc (vùng `vn`).
pub(crate) struct RetentionProbe(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl Probe for RetentionProbe {
    async fn probe(&self) -> Finding {
        let items = match self.0.retention_items("vn").await {
            Ok(items) => items,
            Err(error) => {
                return Finding::failed(format!("cannot read the retention rules: {error}"));
            }
        };
        let wrong: Vec<String> = items
            .iter()
            .filter(|item| item.status != "ok")
            .map(|item| format!("{} ({})", item.name, item.status))
            .collect();
        if wrong.is_empty() {
            Finding::ok(format!(
                "{} kinds of personal data have a retention within the limits.",
                items.len()
            ))
        } else {
            Finding::warning(format!(
                "Some personal data is kept longer than the legal rule `privacy.retention_limits` allows: {}.",
                wrong.join(", ")
            ))
            .with_hint("Lower the retention setting of each item (GET /api/v1/compliance/retention shows them).")
        }
    }
}

/// Lý do xuyên khách: doctor nơi lưu đọc vùng pháp lý của mọi khách chưa đặt nơi lưu.
pub(crate) const RESIDENCY: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "compliance.residency",
        "The `doctor` check of data residency reads the jurisdiction policy of every tenant that set no data residency, \
     to warn the ones whose law asks to keep data in one country.",
    );

/// `autoxide doctor`: khách buộc lưu dữ liệu ở một nước mà placement không đáp ứng.
pub(crate) struct ResidencyProbe(pub Arc<ComplianceService>);

/// Vùng pháp lý buộc doanh nghiệp trong nước lưu dữ liệu người dùng tại chỗ, và nước phải lưu.
const RESIDENCY_BY_JURISDICTION: [(&str, &str); 1] = [("vn", "VN")];

#[autoxide_kernel::async_trait]
impl Probe for ResidencyProbe {
    async fn probe(&self) -> Finding {
        let all = match self.0.databases.residencies().await {
            Ok(all) => all,
            Err(error) => return Finding::failed(format!("cannot read the tenants: {error}")),
        };
        let wrong: Vec<String> = all
            .iter()
            .filter(|found| !found.compliant())
            .map(|found| {
                format!(
                    "tenant {} must keep its data in {} but placement `{}` is in {}",
                    found.tenant,
                    found.required.as_deref().unwrap_or("?"),
                    found.placement,
                    found.placement_country.as_deref().unwrap_or("an unknown country")
                )
            })
            .collect();

        // Khách theo luật Việt Nam (vùng pháp lý `vn`, mặc định) chưa đặt nơi lưu: doanh nghiệp trong nước cung cấp
        // dịch vụ trên không gian mạng phải lưu dữ liệu người dùng tại Việt Nam (Luật An ninh mạng 116/2025/QH15
        // Điều 25, NĐ 333/2026/NĐ-CP Điều 19) — chỉ cảnh báo: doanh nghiệp nước ngoài chỉ phải lưu khi có quyết định
        // của Bộ Công an, core không biết người vận hành là ai.
        let mut missing = Vec::new();
        for found in all.iter().filter(|found| found.required.is_none()) {
            let jurisdiction =
                match self.0.tenants.open_other_tenant(found.tenant, &RESIDENCY).await {
                    Ok(tenant) => match self.0.jurisdiction(&tenant).await {
                        Ok(jurisdiction) => jurisdiction,
                        Err(error) => {
                            return Finding::failed(format!(
                                "cannot read the jurisdiction of tenant {}: {error}",
                                found.tenant
                            ));
                        }
                    },
                    Err(error) => {
                        return Finding::failed(format!(
                            "cannot open tenant {}: {error}",
                            found.tenant
                        ));
                    }
                };
            if let Some((_, country)) =
                RESIDENCY_BY_JURISDICTION.iter().find(|(name, _)| *name == jurisdiction)
            {
                missing.push(format!(
                    "tenant {} (jurisdiction `{jurisdiction}`) has no data residency {country}",
                    found.tenant
                ));
            }
        }
        if !wrong.is_empty() {
            let mut message = wrong.join("; ");
            if !missing.is_empty() {
                message = format!("{message}; {}", missing.join("; "));
            }
            return Finding::warning(message).with_hint(
                "Record the placement's country (`autoxide placement country <name> VN`) or move the \
                 tenant to a placement in that country (`autoxide tenant move`); a Vietnamese business must \
                 keep its users' data in Vietnam (Law on Cybersecurity 116/2025/QH15, Decree 333/2026/ND-CP \
                 Article 19).",
            );
        }
        if missing.is_empty() {
            return Finding::ok(format!(
                "{} tenant(s); every data residency requirement is met.",
                all.len()
            ));
        }
        Finding::warning(missing.join("; ")).with_hint(
            "A Vietnamese business that serves users in Vietnam must keep their personal data and the data they \
             create in Vietnam (Law on Cybersecurity 116/2025/QH15 Article 25, Decree 333/2026/ND-CP Article 19). \
             Record the placement's country (`autoxide placement country <name> VN`), then set the requirement \
             (`PUT /api/v1/compliance/residency` with `data_residency: \"VN\"`). A foreign operator only has to \
             once the Ministry of Public Security asks; set the tenant's jurisdiction if it is not Vietnam.",
        )
    }
}

/// `autoxide doctor`: sự cố quá hạn báo cáo, yêu cầu của chủ thể quá hạn trả lời.
pub(crate) struct DeadlinesProbe(pub Arc<ComplianceService>);

#[autoxide_kernel::async_trait]
impl Probe for DeadlinesProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.0.databases.databases().await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let at = Timestamp::now();
        let (mut incidents, mut requests) = (0usize, 0usize);
        for (_, name, database) in databases {
            // tenant-scope: việc nền / kiểm tra quét mọi khách của database, chủ ý không lọc khách (rà soát bảo mật 2026-11)
            let all_tenants = self.0.control.all_tenants_in(&database, "overdue privacy deadlines");
            let read = all_tenants.read();
            type Incident = crate::entity::incident::Model;
            let late = read
                .find::<Incident>()
                .filter(Incident::STATUS.is_in(["open".to_owned(), "contained".to_owned()]))
                .filter(Incident::AUTHORITY_NOTIFIED_AT.is_null())
                .filter(Incident::REPORT_DUE_AT.lt(at))
                .count()
                .await;
            let overdue = read
                .find::<subject_request::Model>()
                .filter(crate::subject_requests::overdue_condition(at))
                .count()
                .await;
            match (late, overdue) {
                (Ok(late), Ok(overdue)) => {
                    incidents += usize::try_from(late).unwrap_or_default();
                    requests += usize::try_from(overdue).unwrap_or_default();
                }
                (Err(error), _) | (_, Err(error)) => {
                    return Finding::failed(format!("cannot read database `{name}`: {error}"));
                }
            }
        }
        if incidents == 0 && requests == 0 {
            return Finding::ok(
                "No personal data breach or data subject request is past its deadline.",
            );
        }
        Finding::warning(format!(
            "{incidents} personal data breach(es) not reported in time and {requests} data subject \
             request(s) past their due date."
        ))
        .with_hint(
            "See GET /api/v1/compliance/incidents?overdue=true and \
             GET /api/v1/compliance/subject-requests?overdue=true of each tenant; docs/COMPLIANCE.md has the 72-hour runbook.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gioi_han_thoi_han_luu_theo_loai() {
        let limits = json!({"forever_allowed": ["accounting"], "max_days": {"basic": 365}});
        assert_eq!(
            retention_status(DataCategory::Basic, Keep::Days(30), &limits),
            (Some(365), "ok")
        );
        assert_eq!(
            retention_status(DataCategory::Basic, Keep::Days(400), &limits).1,
            "exceeds_limit"
        );
        assert_eq!(
            retention_status(DataCategory::Basic, Keep::Forever, &limits).1,
            "forever_not_allowed"
        );
        assert_eq!(retention_status(DataCategory::Accounting, Keep::Forever, &limits).1, "ok");
        assert_eq!(
            retention_status(DataCategory::Sensitive, Keep::UntilDeleted, &limits),
            (None, "ok")
        );
    }
}

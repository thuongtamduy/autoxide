//! Service của module `compliance`: lỗi chung, quy tắc pháp lý (dữ liệu có ngày hiệu lực, mặt điều
//! khiển), chính sách của khách. KYC ở [`crate::kyc`], văn bản ở [`crate::documents`], đồng ý ở
//! [`crate::consents`].

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{ControlPlane, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::identity::IdentityVerifier;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::api::Rule;
use crate::entity::{policy, rule};
use crate::events;
use crate::permissions::{POLICIES_MANAGE, RULES_MANAGE};

pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Gói quy tắc `vn` đi kèm máy chủ.
pub(crate) const BUNDLED_VN: &str = include_str!("../rules/vn.json");

pub(crate) struct ComplianceService {
    pub databases: DatabaseRegistry,
    /// Cửa sang khách khác, theo lý do đã khai trong `Manifest::cross_tenant` (job và doctor xem mọi khách).
    pub tenants: autoxide_kernel::unstable::tenancy::TenantDirectory,
    /// Handle mặt điều khiển của module (bảng `compliance_rules`).
    pub control: ControlPlane,
    pub outbox: Outbox,
    pub jobs: JobQueue,
    /// Nhà cung cấp xác thực danh tính; `None` thì chỉ duyệt tay.
    pub verifier: Option<Arc<dyn IdentityVerifier>>,
    /// `AUTOXIDE_COMPLIANCE_KYC_CALLBACK_RETENTION_DAYS`.
    pub callback_retention_days: i64,
    /// Nhà cung cấp SMS (gửi mã một lần); `None` thì xác thực số trả `sms_disabled`.
    pub sms: Option<Arc<dyn autoxide_kernel::unstable::sms::SmsSender>>,
    /// Cấu hình theo khách (mẫu câu SMS mang mã).
    pub settings: Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    /// Tên miền đã xác minh của khách (chế độ nhiều khách): `return_url` của xác minh danh tính phải thuộc khách.
    pub domains: Option<Arc<autoxide_kernel::unstable::tenancy::TenantDomains>>,
    /// Khoá gốc, để dẫn pepper của mã một lần.
    pub secret: autoxide_kernel::secret::SecretKey,
    /// Giới hạn của mã một lần (`AUTOXIDE_COMPLIANCE_OTP_*`).
    pub otp: crate::config::Otp,
    /// Ngân sách mã SMS chung của kernel (theo mạng /48 · /24, trần cả khách): mọi chỗ gửi mã cùng tiêu.
    pub sms_codes: autoxide_kernel::unstable::throttle::SmsCodeBudget,
    /// Kiểm địa chỉ của hồ sơ pháp lý (module `address`); `None` thì không nhận địa chỉ.
    pub units: Option<Arc<dyn autoxide_address::api::AdministrativeUnits>>,
    /// Sổ đối tượng: kiểm trang bắt buộc gắn với website (`content.entry`).
    pub resources: autoxide_kernel::unstable::resource::ResourceDirectory,
    /// Bộ dựng mẫu của kernel: bản nháp đề án, quy chế của bộ hồ sơ.
    pub templates: autoxide_kernel::unstable::template::TemplateEngine,
    /// "Fact" của danh sách kiểm do module khác đăng ký.
    pub facts: Arc<crate::checklist::FactRegistry>,
    /// Gửi mail nhắc hạn sự cố (module `mail`); `None` thì chỉ phát event.
    pub mailer: Option<Arc<dyn autoxide_kernel::unstable::mail::Mailer>>,
    /// Tra email của bên bị phản ánh (báo khi đích bị tạm gỡ theo yêu cầu của chủ thể quyền).
    pub users: Option<Arc<dyn autoxide_auth::api::Users>>,
    /// Bản dịch (mẫu mail, bản nháp thông báo sự cố, câu chữ của banner cookie).
    pub translations: autoxide_kernel::i18n::Translations,
    /// Sổ dữ liệu cá nhân của mọi module (yêu cầu `access` của chủ thể).
    pub personal_data: autoxide_kernel::privacy::PersonalDataExport,
    /// Sổ thời hạn lưu của mọi module.
    pub retention: autoxide_kernel::privacy::RetentionCatalog,
    /// Bên xử lý dữ liệu của mọi module (G22 mục 5).
    pub processors: autoxide_kernel::privacy::DataProcessorRegistry,
    /// `AUTOXIDE_COMPLIANCE_COOKIE_CONSENTS_PER_IP_PER_HOUR`.
    pub cookie_consents_per_hour: u32,
    /// Chống spam cho hai kênh báo công khai.
    pub guard: autoxide_kernel::unstable::antispam::SpamGuard,
    /// `AUTOXIDE_COMPLIANCE_PUBLIC_REPORTS_PER_IP_PER_HOUR`.
    pub public_reports_per_hour: u32,
    /// `AUTOXIDE_COMPLIANCE_CASE_TRACKING_URL`.
    pub case_tracking_url: Option<String>,
    /// `AUTOXIDE_COMPLIANCE_PURPOSES_TENANT_MAX`: trần mục đích riêng của một khách (sổ mục đích đọc gộp trong
    /// bộ nhớ ở mỗi lần đọc, kể cả trang công khai).
    pub purposes_tenant_max: u64,
    /// Link trong thư theo khách (`kernel.public_url`, `compliance.link.case_tracking`).
    pub links: autoxide_kernel::unstable::tenancy::SiteLinks,
}

/// Duyệt hay quyết định cần phiên đăng nhập của người, không nhận API key.
pub(crate) fn require_session(principal: &Principal) -> Result<(), Error> {
    if !principal.is_session() {
        return Err(Error::forbidden(
            "compliance.session_required",
            "This needs a signed-in person; API keys cannot do it.",
        ));
    }
    Ok(())
}

pub(crate) fn rules_invalid(detail: impl ToString) -> Error {
    Error::new(
        ErrorKind::Validation,
        "compliance.rules_invalid",
        "The rules are not valid: {detail}.",
    )
    .with_param("detail", detail)
}

/// Gói quy tắc.
#[derive(Debug, Deserialize)]
struct Pack {
    jurisdiction: String,
    rules: Vec<PackRule>,
}

#[derive(Debug, Deserialize)]
struct PackRule {
    key: String,
    version: i64,
    effective_from: Timestamp,
    effective_to: Option<Timestamp>,
    body: Value,
    legal_basis: String,
    #[serde(default = "yes")]
    needs_legal_review: bool,
}

const fn yes() -> bool {
    true
}

/// Các bản quy tắc `key` trong gói đi kèm của vùng `jurisdiction` (chưa nhập vào database).
fn bundled_rules(jurisdiction: &str, key: &str) -> Vec<rule::Model> {
    let Ok(pack) = serde_json::from_str::<Pack>(BUNDLED_VN) else {
        return Vec::new();
    };
    if pack.jurisdiction != jurisdiction {
        return Vec::new();
    }
    pack.rules
        .into_iter()
        .filter(|item| item.key == key)
        .map(|item| rule::Model {
            id: Uuid::nil(),
            jurisdiction: pack.jurisdiction.clone(),
            key: item.key,
            version: item.version,
            effective_from: item.effective_from,
            effective_to: item.effective_to,
            body: item.body.to_string(),
            legal_basis: item.legal_basis,
            needs_legal_review: item.needs_legal_review,
            source: "bundled".to_owned(),
            imported_at: item.effective_from,
        })
        .collect()
}

pub(crate) fn describe_rule(row: &rule::Model) -> Rule {
    Rule {
        jurisdiction: row.jurisdiction.clone(),
        key: row.key.clone(),
        version: row.version,
        effective_from: row.effective_from,
        effective_to: row.effective_to,
        body: serde_json::from_str(&row.body).unwrap_or_default(),
        legal_basis: row.legal_basis.clone(),
        needs_legal_review: row.needs_legal_review,
    }
}

/// Khoá trang của quy tắc pháp lý (`page_of`): vùng, khoá, rồi hiệu lực và phiên bản MỚI trước (đảo số để so theo
/// byte đúng thứ tự giảm dần), cuối là id cho duy nhất. Quy tắc là dữ liệu luật dùng chung mọi khách ở mặt điều khiển,
/// nạp bằng gói của nhân sự nền tảng — không lớn dần theo dữ liệu khách (như bảng thuế).
fn rule_key(row: &rule::Model) -> String {
    let from = i64::MAX.saturating_sub(row.effective_from.as_unix_micros().max(0));
    let version = i64::MAX.saturating_sub(row.version.max(0));
    format!(
        "{}\u{1f}{}\u{1f}{from:020}\u{1f}{version:020}\u{1f}{}",
        row.jurisdiction, row.key, row.id
    )
}

impl ComplianceService {
    // ---- Quy tắc ---------------------------------------------------------------------------

    /// Nhập gói quy tắc `text` (JSON). Bản đã có (vùng, khoá, phiên bản) giữ nguyên — quy tắc chỉ thêm,
    /// không sửa. Trả số bản mới.
    pub(crate) async fn import_rules(
        &self,
        actor: Actor,
        text: &str,
        source: &str,
    ) -> Result<u64, Error> {
        let pack: Pack = serde_json::from_str(text).map_err(rules_invalid)?;
        let mut problems = Vec::new();
        if !(1..=8).contains(&pack.jurisdiction.len()) {
            problems.push(FieldError::new("jurisdiction", "length", "must be 1 to 8 characters"));
        }
        for (index, item) in pack.rules.iter().enumerate() {
            if item.key.is_empty() || item.key.len() > 64 {
                problems.push(FieldError::new(
                    format!("rules[{index}].key"),
                    "length",
                    "must be 1 to 64 characters",
                ));
            }
            if item.version < 1 {
                problems.push(FieldError::new(
                    format!("rules[{index}].version"),
                    "range",
                    "must be at least 1",
                ));
            }
            if item.effective_to.is_some_and(|to| to <= item.effective_from) {
                problems.push(FieldError::new(
                    format!("rules[{index}].effective_to"),
                    "range",
                    "must be after `effective_from`",
                ));
            }
            if item.legal_basis.trim().is_empty() {
                problems.push(FieldError::new(
                    format!("rules[{index}].legal_basis"),
                    "required",
                    "is required",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = self.control.begin_write().await?;
        let at = now();
        let mut inserted = 0;
        for item in &pack.rules {
            inserted += transaction
                .insert(rule::Model {
                    id: Uuid::now_v7(),
                    jurisdiction: pack.jurisdiction.clone(),
                    key: item.key.clone(),
                    version: item.version,
                    effective_from: item.effective_from,
                    effective_to: item.effective_to,
                    body: item.body.to_string(),
                    legal_basis: item.legal_basis.clone(),
                    needs_legal_review: item.needs_legal_review,
                    source: source.to_owned(),
                    imported_at: at,
                })
                .on_conflict_do_nothing([
                    rule::Model::JURISDICTION.key(),
                    rule::Model::KEY.key(),
                    rule::Model::VERSION.key(),
                ])
                .exec()
                .await?;
        }
        if inserted > 0 {
            let platform = self.databases.default_tenant();
            let event =
                events::RulesImported { jurisdiction: pack.jurisdiction.clone(), rules: inserted };
            self.outbox.record(&transaction, &platform, actor, None, &event).await?;
        }
        transaction.commit().await?;
        Ok(inserted)
    }

    /// Nhập quy tắc qua REST: nhân sự nền tảng có `compliance.rules.manage`.
    pub(crate) async fn import_rules_manual(
        &self,
        principal: &Principal,
        text: &str,
    ) -> Result<u64, Error> {
        autoxide_kernel::unstable::tenancy::require_platform(principal)?;
        principal.require(&RULES_MANAGE)?;
        self.import_rules(Actor::from(principal), text, "import").await
    }

    /// Nhập gói đi kèm (job hằng giờ; bản đã có giữ nguyên).
    pub(crate) async fn import_bundled(&self) -> Result<u64, Error> {
        self.import_rules(Actor::system(), BUNDLED_VN, "bundled").await
    }

    /// Bản quy tắc `key` hiệu lực lúc `at` ở vùng `jurisdiction`: bản `effective_from` mới nhất ≤ `at`
    /// (và chưa hết hạn); cùng ngày thì phiên bản lớn nhất.
    pub(crate) async fn effective_rule(
        &self,
        jurisdiction: &str,
        key: &str,
        at: Timestamp,
    ) -> Result<Option<rule::Model>, Error> {
        let rows = self
            .control
            .read()
            .find::<rule::Model>()
            .filter(rule::Model::JURISDICTION.eq(jurisdiction.to_owned()))
            .filter(rule::Model::KEY.eq(key.to_owned()))
            .filter(rule::Model::EFFECTIVE_FROM.lte(at))
            .order_desc(rule::Model::EFFECTIVE_FROM)
            .order_desc(rule::Model::VERSION)
            .all()
            .await?;
        // Gói đi kèm có hiệu lực ngay khi máy chủ chạy bản mới, không chờ job nhập hằng giờ: bản nào
        // database chưa có thì lấy từ gói.
        let mut rows = rows;
        for bundled in bundled_rules(jurisdiction, key) {
            if bundled.effective_from <= at
                && !rows.iter().any(|row| row.version == bundled.version)
            {
                rows.push(bundled);
            }
        }
        rows.sort_by_key(|row| std::cmp::Reverse((row.effective_from, row.version)));
        Ok(rows.into_iter().find(|row| row.effective_to.is_none_or(|to| at < to)))
    }

    /// Vùng pháp lý của khách (chính sách `jurisdiction`, mặc định `vn`).
    pub(crate) async fn jurisdiction(&self, tenant: &TenantContext) -> Result<String, Error> {
        Ok(self
            .policy(tenant, "jurisdiction")
            .await?
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "vn".to_owned()))
    }

    pub(crate) async fn rule_for(
        &self,
        tenant: &TenantContext,
        key: &str,
        at: Timestamp,
    ) -> Result<Option<rule::Model>, Error> {
        let jurisdiction = self.jurisdiction(tenant).await?;
        self.effective_rule(&jurisdiction, key, at).await
    }

    /// Quy tắc theo bộ lọc. Có `as_of`: mỗi khoá (vùng pháp lý, tên) chỉ còn bản có hiệu lực lúc đó,
    /// chọn như [`Self::effective_rule`] (hiệu lực muộn nhất, rồi phiên bản lớn nhất); không có thì mọi
    /// phiên bản (lịch sử), mới trước.
    pub(crate) async fn list_rules(
        &self,
        principal: &Principal,
        filter: RuleFilter,
        page: &PageRequest,
    ) -> Result<Page<rule::Model>, Error> {
        principal.require(&crate::permissions::RULES_READ)?;
        let read = self.control.read();
        let mut select = read.find::<rule::Model>();
        if let Some(jurisdiction) = filter.jurisdiction {
            select = select.filter(rule::Model::JURISDICTION.eq(jurisdiction));
        }
        if let Some(key) = filter.key {
            select = select.filter(rule::Model::KEY.eq(key));
        }
        if let Some(at) = filter.as_of {
            select = select.filter(rule::Model::EFFECTIVE_FROM.lte(at));
        }
        let rows = select
            .order_asc(rule::Model::JURISDICTION)
            .order_asc(rule::Model::KEY)
            .order_desc(rule::Model::EFFECTIVE_FROM)
            .order_desc(rule::Model::VERSION)
            .all()
            .await?;
        let Some(at) = filter.as_of else {
            return page_of(rows, rule_key, page);
        };
        // Đã sắp theo khoá rồi theo hiệu lực / phiên bản giảm dần: bản đầu tiên còn hiệu lực của
        // mỗi khoá là bản cần.
        let mut effective: Vec<rule::Model> = Vec::new();
        for row in rows {
            let same_key = effective
                .last()
                .is_some_and(|last| last.jurisdiction == row.jurisdiction && last.key == row.key);
            if !same_key && row.effective_to.is_none_or(|to| at < to) {
                effective.push(row);
            }
        }
        page_of(effective, rule_key, page)
    }

    pub(crate) async fn tenant(&self, id: TenantId) -> Result<TenantContext, Error> {
        self.databases.tenant(id).await
    }

    // ---- Chính sách --------------------------------------------------------------------------

    pub(crate) async fn policy(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<Option<Value>, Error> {
        let found = tenant
            .db()
            .read()
            .find::<policy::Model>()
            .filter(policy::Model::KEY.eq(key.to_owned()))
            .one()
            .await?;
        Ok(found.and_then(|row| serde_json::from_str(&row.value).ok()))
    }

    pub(crate) async fn list_policies(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<policy::Model>, Error> {
        principal.require(&POLICIES_MANAGE)?;
        // Một trang (`page_of`): khoá chính sách là tập cố định trong code (`set_policy`), nên mỗi khách có tối đa
        // vài dòng — bị chặn theo cấu trúc. Theo khoá.
        let rows = tenant.db().read().find::<policy::Model>().all().await?;
        page_of(rows, |row| row.key.clone(), page)
    }

    pub(crate) async fn set_policy(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        value: Value,
    ) -> Result<policy::Model, Error> {
        principal.require(&POLICIES_MANAGE)?;
        let valid = match key {
            "jurisdiction" => value.as_str().is_some_and(|text| (1..=8).contains(&text.len())),
            "posting.comments" | "posting.reviews" | "posting.livestream" => {
                value.as_str().is_some_and(|text| ["none", "phone", "identity"].contains(&text))
            }
            "posting.max_accounts_per_phone" => {
                value.as_i64().is_some_and(|count| (1..=100).contains(&count))
            }
            "incident.alert_emails" => value.as_array().is_some_and(|items| {
                items.len() <= 20
                    && items.iter().all(|item| {
                        item.as_str().is_some_and(autoxide_kernel::unstable::email::is_valid)
                    })
            }),
            "complaints.contact" | "privacy.contact" => value.is_object(),
            "cases.auto_restrict" => value.is_boolean(),
            _ => {
                return Err(Error::not_found(
                    "compliance.policy_unknown",
                    "There is no compliance policy `{key}`.",
                )
                .with_param("key", key));
            }
        };
        if !valid {
            return Err(Error::validation(vec![FieldError::new(
                "value",
                "invalid",
                "is not a valid value for this policy",
            )]));
        }
        let transaction = tenant.db().begin_write().await?;
        let row = policy::Model {
            tenant_id: TenantKey::new(tenant.id()),
            key: key.to_owned(),
            value: value.to_string(),
            updated_by: Some(principal.user_id()),
            updated_at: now(),
        };
        transaction
            .insert(row)
            .on_conflict_update(
                [policy::Model::TENANT_ID.key(), policy::Model::KEY.key()],
                [
                    policy::Model::VALUE.updated(),
                    policy::Model::UPDATED_BY.updated(),
                    policy::Model::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        let event = events::PolicyUpdated { key: key.to_owned() };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("compliance.policy:{key}")),
                &event,
            )
            .await?;
        let saved = transaction
            .find::<policy::Model>()
            .filter(policy::Model::KEY.eq(key.to_owned()))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a policy vanished"))?;
        transaction.commit().await?;
        Ok(saved)
    }
}

/// Bộ lọc danh sách quy tắc.
#[derive(Debug, Clone, Default)]
pub(crate) struct RuleFilter {
    pub jurisdiction: Option<String>,
    pub key: Option<String>,
    pub as_of: Option<Timestamp>,
}

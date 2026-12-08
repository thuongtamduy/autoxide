//! Sổ mục đích xử lý dữ liệu cá nhân và căn cứ xử lý (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15, NĐ 356/2025/NĐ-CP):
//! mặc định của quy tắc `privacy.default_purposes` cộng phần khách thêm / ghi đè (`compliance_purposes`); công khai ở
//! `GET /public/purposes`. Tách khỏi `privacy.rs` cho file ngắn (chỉ di chuyển code).

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, count_distinct, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{consent, purpose};
use crate::events;
use crate::permissions::{PRIVACY_MANAGE, PRIVACY_READ};
use crate::service::{ComplianceService, now};

/// Hạng mục mục đích hợp lệ.
const CATEGORIES: [&str; 5] = ["service", "marketing", "analytics", "legal", "kyc"];
/// Căn cứ xử lý hợp lệ.
const LEGAL_BASES: [&str; 5] =
    ["consent", "contract", "legal_obligation", "vital_interest", "public_interest"];

pub(crate) fn purpose_not_found(key: &str) -> Error {
    Error::not_found("compliance.purpose_not_found", "There is no processing purpose `{key}`.")
        .with_param("key", key)
}

fn purpose_exists(key: &str) -> Error {
    Error::conflict(
        "compliance.purpose_exists",
        "The tenant already has its own purpose `{key}`; change it with `PATCH /purposes/{key}`.",
    )
    .with_param("key", key)
}

/// A party that receives personal data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = ComplianceDataRecipient)]
pub(crate) struct Recipient {
    /// Who, e.g. `Google Analytics 4`.
    pub name: String,
    /// Country that receives the data (ISO 3166-1 alpha-2); data sent abroad when not `VN`.
    pub country: Option<String>,
    /// Where it comes from: `purpose` (set on the purpose) or `tracking` (an active tag).
    #[serde(default = "purpose_source")]
    pub source: String,
}

fn purpose_source() -> String {
    "purpose".to_owned()
}

/// A processing purpose, with its legal basis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = CompliancePurpose)]
pub(crate) struct Purpose {
    /// e.g. `marketing`.
    pub key: String,
    /// `service`, `marketing`, `analytics`, `legal` or `kyc`.
    pub category: String,
    /// `consent`, `contract`, `legal_obligation`, `vital_interest` or `public_interest`.
    pub legal_basis: String,
    /// Kinds of personal data processed, e.g. `["email", "name"]`.
    pub data_categories: Vec<String>,
    /// Who receives the data.
    pub recipients: Vec<Recipient>,
    /// Description by language, e.g. `{"en": "…", "vi": "…"}`.
    #[schema(value_type = Object)]
    pub description: BTreeMap<String, String>,
    /// How long the data is kept, in words.
    pub retention: Option<String>,
    pub active: bool,
    /// `default` (from the legal rules) or `tenant` (added or changed by the tenant).
    pub source: String,
}

/// A processing purpose with how many people consented to it and how many withdrew.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = CompliancePurposeWithCounts)]
pub(crate) struct PurposeWithCounts {
    #[serde(flatten)]
    pub purpose: Purpose,
    /// People (distinct email, phone or account) with a consent to this purpose now given, on at
    /// least one channel.
    #[schema(example = 1520)]
    pub consented: i64,
    /// People with a consent to this purpose withdrawn, on at least one channel.
    #[schema(example = 34)]
    pub withdrawn: i64,
}

/// Mục đích mặc định trong quy tắc.
#[derive(Debug, Deserialize)]
struct DefaultPurpose {
    key: String,
    category: String,
    legal_basis: String,
    #[serde(default)]
    data_categories: Vec<String>,
    #[serde(default)]
    description: BTreeMap<String, String>,
}

fn describe_purpose(row: &purpose::Model) -> Purpose {
    Purpose {
        key: row.key.clone(),
        category: row.category.clone(),
        legal_basis: row.legal_basis.clone(),
        data_categories: serde_json::from_str(&row.data_categories).unwrap_or_default(),
        recipients: serde_json::from_str(&row.recipients).unwrap_or_default(),
        description: serde_json::from_str(&row.description).unwrap_or_default(),
        retention: row.retention.clone(),
        active: row.active,
        source: "tenant".to_owned(),
    }
}

/// Mục đích mới hay thay đổi (mọi trường tuỳ chọn khi sửa).
#[derive(Debug, Clone, Default)]
pub(crate) struct PurposeInput {
    pub key: Option<String>,
    pub category: Option<String>,
    pub legal_basis: Option<String>,
    pub data_categories: Option<Vec<String>>,
    pub recipients: Option<Vec<Recipient>>,
    pub description: Option<BTreeMap<String, String>>,
    pub retention: Option<Option<String>>,
    pub active: Option<bool>,
}

fn check_purpose(input: &PurposeInput, creating: bool, problems: &mut Vec<FieldError>) {
    if creating || input.key.is_some() {
        let key = input.key.as_deref().unwrap_or_default();
        let valid = (1..=64).contains(&key.len())
            && key
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if !valid {
            problems.push(FieldError::new(
                "key",
                "invalid",
                "must be 1 to 64 lower-case letters, digits or `_`",
            ));
        }
    }
    if creating && input.category.is_none() {
        problems.push(FieldError::new("category", "required", "is required"));
    }
    if input.category.as_deref().is_some_and(|value| !CATEGORIES.contains(&value)) {
        problems.push(FieldError::new(
            "category",
            "invalid",
            "must be `service`, `marketing`, `analytics`, `legal` or `kyc`",
        ));
    }
    if creating && input.legal_basis.is_none() {
        problems.push(FieldError::new("legal_basis", "required", "is required"));
    }
    if input.legal_basis.as_deref().is_some_and(|value| !LEGAL_BASES.contains(&value)) {
        problems.push(FieldError::new(
            "legal_basis",
            "invalid",
            "must be `consent`, `contract`, `legal_obligation`, `vital_interest` or `public_interest`",
        ));
    }
    if let Some(items) = &input.data_categories
        && (items.len() > 50 || items.iter().any(|item| item.trim().is_empty() || item.len() > 64))
    {
        problems.push(FieldError::new(
            "data_categories",
            "invalid",
            "must be at most 50 names of 1 to 64 characters",
        ));
    }
    if let Some(items) = &input.recipients
        && (items.len() > 50
            || items.iter().any(|item| {
                item.name.trim().is_empty()
                    || item.name.len() > 200
                    || item.country.as_deref().is_some_and(|country| {
                        autoxide_kernel::unstable::tenancy::parse_country(country, "country")
                            .is_err()
                    })
            }))
    {
        problems.push(FieldError::new(
            "recipients",
            "invalid",
            "must be at most 50 recipients with a name of 1 to 200 characters and a two-letter country code",
        ));
    }
    if let Some(description) = &input.description
        && (description.is_empty()
            || description.len() > 20
            || description.iter().any(|(language, text)| {
                language.is_empty()
                    || language.len() > 16
                    || text.trim().is_empty()
                    || text.len() > 2000
            }))
    {
        problems.push(FieldError::new(
            "description",
            "invalid",
            "must give a text of 1 to 2000 characters for at least one language",
        ));
    }
    if input
        .retention
        .as_ref()
        .is_some_and(|text| text.as_ref().is_some_and(|text| text.len() > 200))
    {
        problems.push(FieldError::new("retention", "length", "must be at most 200 characters"));
    }
}

impl ComplianceService {
    // ---- Mục đích ----------------------------------------------------------------------------

    /// Mục đích hiệu lực của khách: mặc định của quy tắc, phần khách thêm / ghi đè thắng theo `key`.
    pub(crate) async fn purposes(&self, tenant: &TenantContext) -> Result<Vec<Purpose>, Error> {
        let rule = self.rule_for(tenant, "privacy.default_purposes", Timestamp::now()).await?;
        let body: Value =
            rule.and_then(|row| serde_json::from_str(&row.body).ok()).unwrap_or_default();
        let defaults: Vec<DefaultPurpose> = body
            .get("purposes")
            .cloned()
            .and_then(|items| serde_json::from_value(items).ok())
            .unwrap_or_default();
        let own = tenant
            .db()
            .read()
            .find::<purpose::Model>()
            .order_asc(purpose::Model::KEY)
            .all()
            .await?;
        let mut all: BTreeMap<String, Purpose> = defaults
            .into_iter()
            .map(|item| {
                (
                    item.key.clone(),
                    Purpose {
                        key: item.key,
                        category: item.category,
                        legal_basis: item.legal_basis,
                        data_categories: item.data_categories,
                        recipients: Vec::new(),
                        description: item.description,
                        retention: None,
                        active: true,
                        source: "default".to_owned(),
                    },
                )
            })
            .collect();
        for row in &own {
            all.insert(row.key.clone(), describe_purpose(row));
        }
        Ok(all.into_values().collect())
    }

    pub(crate) async fn list_purposes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<PurposeWithCounts>, Error> {
        principal.require(&PRIVACY_READ)?;
        let purposes = self.purposes(tenant).await?;
        // Một câu đếm cho mọi mục đích: số người (khoá chủ thể khác nhau) theo mục đích và trạng thái.
        let rows: Vec<(String, String, i64)> = tenant
            .db()
            .read()
            .find::<consent::Model>()
            .select((
                consent::Model::PURPOSE,
                consent::Model::STATE,
                count_distinct(consent::Model::SUBJECT_KEY),
            ))
            .group_by(consent::Model::PURPOSE)
            .group_by(consent::Model::STATE)
            .all()
            .await?;
        let mut counts: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (purpose, state, people) in rows {
            let entry = counts.entry(purpose).or_default();
            match state.as_str() {
                "granted" => entry.0 = people,
                "withdrawn" => entry.1 = people,
                _ => {}
            }
        }
        let all = purposes
            .into_iter()
            .map(|purpose| {
                let (consented, withdrawn) = counts.get(&purpose.key).copied().unwrap_or_default();
                PurposeWithCounts { purpose, consented, withdrawn }
            })
            .collect();
        // Một trang (`page_of`): sổ mục đích là mục đích mặc định của quy tắc pháp lý gộp với mục đích khách thêm
        // hay sửa (dòng của khách thay mục đích mặc định cùng khoá) — gộp hai nguồn, không phải một keyset trong
        // database; sổ do người quản trị khai, vài chục mục. Theo khoá (duy nhất sau khi gộp).
        page_of(all, |item| item.purpose.key.clone(), page)
    }

    /// Mục đích công khai: một trang (`page_of`, cùng lý do với [`Self::list_purposes`]), theo khoá.
    pub(crate) async fn public_purposes_page(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<Purpose>, Error> {
        page_of(self.public_purposes(tenant).await?, |item| item.key.clone(), page)
    }

    /// Mục đích công khai (đang dùng), kèm nhà cung cấp mã theo dõi đang bật là bên nhận dữ liệu.
    pub(crate) async fn public_purposes(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<Purpose>, Error> {
        let mut purposes: Vec<Purpose> =
            self.purposes(tenant).await?.into_iter().filter(|item| item.active).collect();
        let recipients = self.tracking_recipients(tenant).await?;
        for item in &mut purposes {
            for (category, recipient) in &recipients {
                if item.key == *category && !item.recipients.contains(recipient) {
                    item.recipients.push(recipient.clone());
                }
            }
        }
        Ok(purposes)
    }

    async fn save_purpose(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        row: purpose::Model,
        insert: bool,
        cap: Option<u64>,
    ) -> Result<Purpose, Error> {
        let transaction = tenant.db().begin_write().await?;
        if let Some(max) = cap {
            // Đếm và chèn trong cùng một transaction ghi, sau khi khoá theo tên của khách (handle của khách tự thêm
            // khách vào tên khoá): hai request tạo cùng lúc xếp hàng (Postgres: advisory lock tới hết transaction;
            // SQLite: `BEGIN IMMEDIATE` đã giữ cả database), nên trần là chính xác — không vượt dù gọi đồng thời.
            transaction.lock_key("compliance.purposes").await?;
            let own = transaction.find::<purpose::Model>().count().await?;
            if u64::try_from(own).unwrap_or_default() >= max {
                return Err(Error::conflict(
                    "compliance.purpose_limit_reached",
                    "This tenant already has {max} processing purposes of its own.",
                )
                .with_param("max", max));
            }
        }
        let saved = if insert {
            transaction.insert(row.clone()).exec().await.map_err(|error| {
                if is_unique_violation(&error) { purpose_exists("") } else { error }
            })?;
            row
        } else {
            // Ghi lại mọi cột của dòng (trừ `id`, `tenant_id`), như `reset_all().update()` trước đây.
            transaction
                .update::<purpose::Model>()
                .set(purpose::Model::KEY, row.key.clone())
                .set(purpose::Model::CATEGORY, row.category.clone())
                .set(purpose::Model::LEGAL_BASIS, row.legal_basis.clone())
                .set(purpose::Model::DATA_CATEGORIES, row.data_categories.clone())
                .set(purpose::Model::RECIPIENTS, row.recipients.clone())
                .set(purpose::Model::DESCRIPTION, row.description.clone())
                .set(purpose::Model::RETENTION, row.retention.clone())
                .set(purpose::Model::ACTIVE, row.active)
                .set(purpose::Model::UPDATED_BY, row.updated_by)
                .set(purpose::Model::UPDATED_AT, row.updated_at)
                .filter(purpose::Model::ID.eq(row.id))
                .returning()
                .await?
                .into_iter()
                .next()
                // Như `update()` của SeaORM trước đây: dòng biến mất giữa lúc đọc và lúc ghi là lỗi nội bộ.
                .ok_or_else(|| Error::internal("a processing purpose vanished"))?
        };
        let event = events::PurposeUpdated {
            key: saved.key.clone(),
            legal_basis: saved.legal_basis.clone(),
            active: saved.active,
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                Some(format!("compliance.purpose:{}", saved.key)),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(describe_purpose(&saved))
    }

    pub(crate) async fn create_purpose(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: PurposeInput,
    ) -> Result<Purpose, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        let mut problems = Vec::new();
        check_purpose(&input, true, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let key = input.key.clone().unwrap_or_default();
        let exists = tenant
            .db()
            .read()
            .find::<purpose::Model>()
            .filter(purpose::Model::KEY.eq(key.clone()))
            .exists()
            .await?;
        if exists {
            return Err(purpose_exists(&key));
        }
        // Sổ mục đích đọc hết rồi chia trang trong bộ nhớ (gộp với mặc định của quy tắc), kể cả ở trang công khai:
        // trần ở chỗ ghi giữ nó nhỏ. Bản ghi đè mục đích mặc định cũng là dòng của khách nên được đếm; chúng có
        // trần tự nhiên là số mục đích mặc định, chỉ tạo mới bị chặn. `save_purpose` đếm trong transaction ghi.
        let row = purpose::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            key: key.clone(),
            category: input.category.unwrap_or_default(),
            legal_basis: input.legal_basis.unwrap_or_default(),
            data_categories: json!(input.data_categories.unwrap_or_default()).to_string(),
            recipients: json!(input.recipients.unwrap_or_default()).to_string(),
            description: json!(input.description.unwrap_or_default()).to_string(),
            retention: input.retention.flatten(),
            active: input.active.unwrap_or(true),
            updated_by: Some(principal.user_id()),
            updated_at: now(),
        };
        self.save_purpose(tenant, principal, row, true, Some(self.purposes_tenant_max))
            .await
            .map_err(|error| {
                if error.code() == "compliance.purpose_exists" {
                    purpose_exists(&key)
                } else {
                    error
                }
            })
    }

    /// Sửa mục đích `key`: của khách thì sửa; mặc định thì tạo bản ghi đè từ bản mặc định.
    pub(crate) async fn update_purpose(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        input: PurposeInput,
    ) -> Result<Purpose, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        let mut problems = Vec::new();
        check_purpose(&PurposeInput { key: None, ..input.clone() }, false, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let own = tenant
            .db()
            .read()
            .find::<purpose::Model>()
            .filter(purpose::Model::KEY.eq(key.to_owned()))
            .one()
            .await?;
        let (mut row, insert) = match own {
            Some(row) => (row, false),
            None => {
                let base = self
                    .purposes(tenant)
                    .await?
                    .into_iter()
                    .find(|item| item.key == key)
                    .ok_or_else(|| purpose_not_found(key))?;
                (
                    purpose::Model {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        key: base.key,
                        category: base.category,
                        legal_basis: base.legal_basis,
                        data_categories: json!(base.data_categories).to_string(),
                        recipients: json!(base.recipients).to_string(),
                        description: json!(base.description).to_string(),
                        retention: base.retention,
                        active: base.active,
                        updated_by: None,
                        updated_at: now(),
                    },
                    true,
                )
            }
        };
        if let Some(category) = input.category {
            row.category = category;
        }
        if let Some(basis) = input.legal_basis {
            row.legal_basis = basis;
        }
        if let Some(items) = input.data_categories {
            row.data_categories = json!(items).to_string();
        }
        if let Some(items) = input.recipients {
            row.recipients = json!(items).to_string();
        }
        if let Some(description) = input.description {
            row.description = json!(description).to_string();
        }
        if let Some(retention) = input.retention {
            row.retention = retention;
        }
        if let Some(active) = input.active {
            row.active = active;
        }
        row.updated_by = Some(principal.user_id());
        row.updated_at = now();
        self.save_purpose(tenant, principal, row, insert, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muc_dich_sai_bao_moi_loi_mot_lan() {
        let mut problems = Vec::new();
        let input = PurposeInput {
            key: Some("Bad Key".into()),
            category: Some("ads".into()),
            legal_basis: Some("legitimate".into()),
            ..PurposeInput::default()
        };
        check_purpose(&input, true, &mut problems);
        let fields: Vec<&str> = problems.iter().map(|problem| problem.field.as_str()).collect();
        assert_eq!(fields, vec!["key", "category", "legal_basis"]);
    }
}

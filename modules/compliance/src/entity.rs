//! Bảng của module `compliance`. `compliance_rules` là bảng mặt điều khiển (luật dùng chung mọi khách);
//! mọi bảng khác là cấp khách hàng (`tenant_id`).

pub(crate) mod rule {
    use autoxide_kernel::db::Record;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_rules", scope = global)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub jurisdiction: String,
        pub key: String,
        pub version: i64,
        pub effective_from: Timestamp,
        pub effective_to: Option<Timestamp>,
        /// JSON.
        pub body: String,
        pub legal_basis: String,
        pub needs_legal_review: bool,
        /// `bundled` hay `import`.
        pub source: String,
        pub imported_at: Timestamp,
    }
}

pub(crate) mod policy {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `key`): không cột nào mang `#[record(primary_key)]`.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_policies", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub key: String,
        /// JSON.
        pub value: String,
        pub updated_by: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod kyc_profile {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_kyc_profiles", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `user`, `org`, `email` hay `reference`.
        pub subject_kind: String,
        pub subject_id: String,
        pub party_type: String,
        pub status: String,
        pub method: Option<String>,
        pub provider: Option<String>,
        pub provider_reference: Option<String>,
        pub verified_name: Option<String>,
        pub document_kind: Option<String>,
        /// SHA-256 của số giấy tờ đã chuẩn hoá.
        pub document_hash: Option<String>,
        pub document_last4: Option<String>,
        pub assurance: Option<String>,
        /// JSON: ID file giấy tờ (module `files`) cho cách duyệt tay.
        pub document_files: String,
        /// JSON: trường cần bổ sung và lời nhắn (`needs_info`).
        pub info_request: Option<String>,
        pub verified_at: Option<Timestamp>,
        pub expires_at: Option<Timestamp>,
        pub reason_code: Option<String>,
        pub reviewed_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        /// Ghi chú của người duyệt khi từ chối / thu hồi (cho người được duyệt đọc).
        pub review_note: Option<String>,
        /// `document_hash` khi nhà cung cấp xác thực hồ sơ, trống ở trạng thái khác; unique theo
        /// khách — một giấy tờ chỉ xác thực tự động cho một hồ sơ (m0020).
        pub verified_document_hash: Option<String>,
        /// Mục NĐ 248/2026 Điều 18 (m0024): ngày sinh `YYYY-MM-DD` (cá nhân).
        pub birth_date: Option<String>,
        /// Trụ sở / địa chỉ.
        pub address: Option<String>,
        /// Người đại diện (tổ chức, hộ kinh doanh).
        pub representative_name: Option<String>,
        /// Nước cấp giấy tờ (ISO 3166-1 hai chữ hoa).
        pub document_country: Option<String>,
        /// Hạn của giấy tờ `YYYY-MM-DD`.
        pub document_expires_on: Option<String>,
    }
}

pub(crate) mod kyc_attempt {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_kyc_attempts", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub profile_id: Uuid,
        pub method: String,
        pub provider: String,
        /// Mã ở nhà cung cấp; chưa có thì là ID lượt thử.
        pub provider_reference: String,
        /// `pending`, `verified`, `rejected`, `failed`.
        pub status: String,
        pub result_code: Option<String>,
        pub created_at: Timestamp,
        pub completed_at: Option<Timestamp>,
    }
}

pub(crate) mod kyc_callback {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_kyc_callbacks", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub provider: String,
        pub provider_reference: String,
        /// Thân callback nguyên văn (đã kiểm chữ ký).
        pub body: String,
        pub received_at: Timestamp,
        pub processed_at: Option<Timestamp>,
    }
}

pub(crate) mod document {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_documents", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// ID nút, hay `''` cho văn bản cấp khách.
        pub org_key: String,
        pub kind: String,
        /// `user`, `buyer`, `seller`.
        pub audience: String,
        pub title: String,
        pub current_version: Option<i32>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod version {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_document_versions", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub document_id: Uuid,
        pub version: i32,
        pub locale: String,
        /// Nguồn soạn (vd `content.entry:<id>`), hay `''` khi gửi thẳng nội dung.
        pub source: String,
        pub title: String,
        pub body: String,
        pub sha256: String,
        pub effective_from: Timestamp,
        pub requires_reacceptance: bool,
        pub published_by: Option<Uuid>,
        pub published_at: Timestamp,
    }
}

pub(crate) mod acceptance {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_acceptances", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub document_id: Uuid,
        pub version: i32,
        pub version_id: Uuid,
        pub subject_kind: String,
        pub subject_id: String,
        pub accepted_by: Option<Uuid>,
        /// `web`, `mobile_app`, `api`, `mcp`, `in_store`.
        pub channel: String,
        /// `checkbox`, `click_wrap`, `signature`.
        pub method: String,
        pub ip_fingerprint: Option<String>,
        pub user_agent: Option<String>,
        /// SHA-256 của bản đã chấp nhận.
        pub sha256: String,
        pub accepted_at: Timestamp,
    }
}

pub(crate) mod consent {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_consents", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `user`, `email`, `phone`.
        pub subject_kind: String,
        /// ID người dùng, hay SHA-256 của email / số đã chuẩn hoá.
        pub subject_key: String,
        /// Email / số; `None` cho người dùng hay sau khi xoá theo yêu cầu.
        pub subject_value: Option<String>,
        pub user_id: Option<Uuid>,
        pub purpose: String,
        pub scope: String,
        pub channel: String,
        /// `granted` hay `withdrawn`.
        pub state: String,
        pub granted_at: Option<Timestamp>,
        pub withdrawn_at: Option<Timestamp>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod consent_record {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_consent_records", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub consent_id: Uuid,
        /// `grant` hay `withdraw`.
        pub action: String,
        /// JSON bằng chứng.
        pub evidence: String,
        pub source: String,
        pub source_ref: String,
        pub recorded_at: Timestamp,
    }
}

pub(crate) mod account_verification {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `user_id`): không cột nào mang `#[record(primary_key)]`.

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_account_verifications", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub user_id: Uuid,
        /// E.164; `None` khi chưa có hay đã gỡ.
        pub phone: Option<String>,
        /// SHA-256 của số; `''` khi chưa có.
        pub phone_key: String,
        pub phone_verified_at: Option<Timestamp>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod phone_challenge {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_phone_challenges", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub user_id: Uuid,
        /// E.164.
        pub phone: String,
        /// SHA-256 của (pepper của khách, ID, mã) — mã không bao giờ lưu nguyên văn.
        pub code_hash: String,
        pub attempts: i32,
        pub expires_at: Timestamp,
        pub consumed_at: Option<Timestamp>,
        pub created_at: Timestamp,
        /// Dấu client xin mã đăng nhập (`ip_hash::client_fingerprint`: một IPv4 hay một /64); trống khi không biết.
        pub requester_block: Option<String>,
    }
}

/// Client đã đăng nhập đúng bằng mã SMS của một số (PT-7).
pub(crate) mod phone_known_client {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_phone_known_clients", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `SecretKey::phone_key` của số (HMAC theo khách) — không lưu số.
        pub phone_key: String,
        /// Dấu client như `phone_challenge::requester_block`.
        pub requester_block: String,
        pub last_success_at: Timestamp,
    }
}

/// Số lần nhập sai liên tiếp mã đăng nhập SMS của một số, kể từ lần đúng gần nhất (PT-7).
pub(crate) mod phone_failure {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_phone_failures", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `SecretKey::phone_key` của số.
        pub phone_key: String,
        pub failures: i32,
        pub updated_at: Timestamp,
        /// Lúc quản trị viên mở khoá gần nhất: giới hạn mã sai mỗi ngày coi như một lần đúng.
        pub unlocked_at: Option<Timestamp>,
    }
}

pub(crate) mod legal_profile {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_legal_profiles", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Nút sở hữu; nút gốc = cả khách.
        pub org_id: Uuid,
        /// `individual`, `household_business`, `organization`.
        pub entity_type: String,
        pub legal_name: String,
        pub trade_name: Option<String>,
        pub tax_code: Option<String>,
        pub registration_number: Option<String>,
        /// `YYYY-MM-DD`.
        pub registration_issued_on: Option<String>,
        pub registration_issued_by: Option<String>,
        /// JSON `Address` của module `address`.
        pub address: Option<String>,
        pub representative_name: Option<String>,
        pub representative_title: Option<String>,
        pub phone: Option<String>,
        pub email: Option<String>,
        pub kyc_profile_id: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    /// Ghi mọi cột của hồ sơ `row` (trừ `id`, `tenant_id`), chỉ khi dòng còn khớp `guard` (vd phiên bản
    /// `updated_at` chưa đổi — kiểm trong chính câu `UPDATE`). Trả số dòng đã ghi (0: không dòng nào khớp).
    pub(crate) async fn save(
        transaction: &autoxide_kernel::db::TenantTx,
        row: &Model,
        guard: autoxide_kernel::db::Cond<Model>,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        transaction
            .update::<Model>()
            .set(Model::ORG_ID, row.org_id)
            .set(Model::ENTITY_TYPE, row.entity_type.clone())
            .set(Model::LEGAL_NAME, row.legal_name.clone())
            .set(Model::TRADE_NAME, row.trade_name.clone())
            .set(Model::TAX_CODE, row.tax_code.clone())
            .set(Model::REGISTRATION_NUMBER, row.registration_number.clone())
            .set(Model::REGISTRATION_ISSUED_ON, row.registration_issued_on.clone())
            .set(Model::REGISTRATION_ISSUED_BY, row.registration_issued_by.clone())
            .set(Model::ADDRESS, row.address.clone())
            .set(Model::REPRESENTATIVE_NAME, row.representative_name.clone())
            .set(Model::REPRESENTATIVE_TITLE, row.representative_title.clone())
            .set(Model::PHONE, row.phone.clone())
            .set(Model::EMAIL, row.email.clone())
            .set(Model::KYC_PROFILE_ID, row.kyc_profile_id)
            .set(Model::CREATED_AT, row.created_at)
            .set(Model::UPDATED_AT, row.updated_at)
            .filter(Model::ID.eq(row.id))
            .filter(guard)
            .exec()
            .await
    }
}

pub(crate) mod website {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_websites", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Nút của website; nút gốc = website của cả khách.
        pub org_id: Uuid,
        /// Chữ thường, tên quốc tế dạng punycode.
        pub domain: String,
        /// `website` hay `mobile_app`.
        pub channel: String,
        /// `sales` (thông báo, logo xanh) hay `platform` (đăng ký, logo đỏ).
        pub website_kind: String,
        /// `not_submitted`, `submitted`, `needs_supplement`, `notified`, `registered`, `rejected`,
        /// `revoked`.
        pub moit_status: String,
        pub moit_reference: Option<String>,
        pub submitted_at: Option<Timestamp>,
        pub decided_at: Option<Timestamp>,
        pub logo_link_url: Option<String>,
        pub logo_image_url: Option<String>,
        /// Phiên bản danh sách kiểm lúc nộp.
        pub checklist_version: Option<i32>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    /// Ghi mọi cột của website `row` (trừ `id`, `tenant_id`), chỉ khi dòng còn khớp `guard` (phiên bản
    /// `updated_at`). Trả số dòng đã ghi (0: không dòng nào khớp).
    pub(crate) async fn save(
        transaction: &autoxide_kernel::db::TenantTx,
        row: &Model,
        guard: autoxide_kernel::db::Cond<Model>,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        transaction
            .update::<Model>()
            .set(Model::ORG_ID, row.org_id)
            .set(Model::DOMAIN, row.domain.clone())
            .set(Model::CHANNEL, row.channel.clone())
            .set(Model::WEBSITE_KIND, row.website_kind.clone())
            .set(Model::MOIT_STATUS, row.moit_status.clone())
            .set(Model::MOIT_REFERENCE, row.moit_reference.clone())
            .set(Model::SUBMITTED_AT, row.submitted_at)
            .set(Model::DECIDED_AT, row.decided_at)
            .set(Model::LOGO_LINK_URL, row.logo_link_url.clone())
            .set(Model::LOGO_IMAGE_URL, row.logo_image_url.clone())
            .set(Model::CHECKLIST_VERSION, row.checklist_version)
            .set(Model::CREATED_AT, row.created_at)
            .set(Model::UPDATED_AT, row.updated_at)
            .filter(Model::ID.eq(row.id))
            .filter(guard)
            .exec()
            .await
    }
}

pub(crate) mod website_page {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `website_id`, `page_kind`): không cột nào mang `#[record(primary_key)]`.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_website_pages", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub website_id: Uuid,
        pub page_kind: String,
        /// `content.entry:<id>`.
        pub resource: String,
        pub linked_at: Timestamp,
    }
}

// ---- Dữ liệu cá nhân -------------------------------------------------------------------

pub(crate) mod purpose {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_purposes", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub key: String,
        /// `service`, `marketing`, `analytics`, `legal`, `kyc`.
        pub category: String,
        /// `consent`, `contract`, `legal_obligation`, `vital_interest`, `public_interest`.
        pub legal_basis: String,
        /// JSON: mảng tên loại dữ liệu (vd `["email", "name"]`).
        pub data_categories: String,
        /// JSON: mảng bên nhận (`{"name", "country"}`).
        pub recipients: String,
        /// JSON: `{"en": …, "vi": …}`.
        pub description: String,
        /// Thời hạn lưu viết bằng chữ (vd "until the account is deleted").
        pub retention: Option<String>,
        pub active: bool,
        pub updated_by: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod incident {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_incidents", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub title: String,
        pub description: String,
        /// `low`, `medium`, `high`, `critical`.
        pub severity: String,
        /// `open`, `contained`, `reported`, `closed`.
        pub status: String,
        pub detected_at: Timestamp,
        /// `detected_at` + giờ của quy tắc `privacy.incident`.
        pub report_due_at: Timestamp,
        /// Mốc nhắc (giờ sau khi phát hiện) đã gửi gần nhất; 0 khi chưa nhắc.
        pub reminded_hours: i32,
        pub authority_notified_at: Option<Timestamp>,
        pub authority_reference: Option<String>,
        pub subjects_notified_at: Option<Timestamp>,
        /// JSON: mảng loại dữ liệu bị ảnh hưởng.
        pub data_categories: String,
        pub affected_count: Option<i64>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    /// Ghi mọi cột của sự cố `row` (trừ `id`, `tenant_id`), chỉ khi dòng còn khớp `guard` (phiên bản
    /// `updated_at`). Trả số dòng đã ghi (0: không dòng nào khớp).
    pub(crate) async fn save(
        transaction: &autoxide_kernel::db::TenantTx,
        row: &Model,
        guard: autoxide_kernel::db::Cond<Model>,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        transaction
            .update::<Model>()
            .set(Model::TITLE, row.title.clone())
            .set(Model::DESCRIPTION, row.description.clone())
            .set(Model::SEVERITY, row.severity.clone())
            .set(Model::STATUS, row.status.clone())
            .set(Model::DETECTED_AT, row.detected_at)
            .set(Model::REPORT_DUE_AT, row.report_due_at)
            .set(Model::REMINDED_HOURS, row.reminded_hours)
            .set(Model::AUTHORITY_NOTIFIED_AT, row.authority_notified_at)
            .set(Model::AUTHORITY_REFERENCE, row.authority_reference.clone())
            .set(Model::SUBJECTS_NOTIFIED_AT, row.subjects_notified_at)
            .set(Model::DATA_CATEGORIES, row.data_categories.clone())
            .set(Model::AFFECTED_COUNT, row.affected_count)
            .set(Model::CREATED_BY, row.created_by)
            .set(Model::CREATED_AT, row.created_at)
            .set(Model::UPDATED_AT, row.updated_at)
            .filter(Model::ID.eq(row.id))
            .filter(guard)
            .exec()
            .await
    }
}

pub(crate) mod incident_entry {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_incident_entries", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub incident_id: Uuid,
        pub body: String,
        pub author_user_id: Option<Uuid>,
        pub created_at: Timestamp,
    }
}

pub(crate) mod subject_request {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_subject_requests", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `access`, `erasure`, `rectification`, `objection`, `restriction`, `withdrawal`.
        pub kind: String,
        /// `email`, `post`, `phone`, `authority`, `other`.
        pub channel: String,
        /// `email`, `phone` hay `user`.
        pub subject_kind: String,
        /// Email / số đã chuẩn hoá / ID người dùng.
        pub subject: String,
        pub received_at: Timestamp,
        pub due_at: Timestamp,
        /// `received`, `in_progress`, `fulfilled`, `rejected`.
        pub status: String,
        pub reason: Option<String>,
        pub notes: Option<String>,
        pub handled_by: Option<Uuid>,
        pub closed_at: Option<Timestamp>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        /// Hạn thực hiện (m0025, LG-4b); trống: yêu cầu cũ hay quy tắc không đặt hạn cho loại này.
        pub fulfil_due_at: Option<Timestamp>,
    }

    /// Ghi mọi cột của yêu cầu `row` (trừ `id`, `tenant_id`), chỉ khi dòng còn khớp `guard` (phiên bản
    /// `updated_at`). Trả số dòng đã ghi (0: không dòng nào khớp).
    pub(crate) async fn save(
        transaction: &autoxide_kernel::db::TenantTx,
        row: &Model,
        guard: autoxide_kernel::db::Cond<Model>,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        transaction
            .update::<Model>()
            .set(Model::KIND, row.kind.clone())
            .set(Model::CHANNEL, row.channel.clone())
            .set(Model::SUBJECT_KIND, row.subject_kind.clone())
            .set(Model::SUBJECT, row.subject.clone())
            .set(Model::RECEIVED_AT, row.received_at)
            .set(Model::DUE_AT, row.due_at)
            .set(Model::STATUS, row.status.clone())
            .set(Model::REASON, row.reason.clone())
            .set(Model::NOTES, row.notes.clone())
            .set(Model::HANDLED_BY, row.handled_by)
            .set(Model::CLOSED_AT, row.closed_at)
            .set(Model::CREATED_BY, row.created_by)
            .set(Model::CREATED_AT, row.created_at)
            .set(Model::UPDATED_AT, row.updated_at)
            .set(Model::FULFIL_DUE_AT, row.fulfil_due_at)
            .filter(Model::ID.eq(row.id))
            .filter(guard)
            .exec()
            .await
    }
}

// ---- Mã theo dõi quảng cáo và đồng ý cookie --------------------------------------

pub(crate) mod tracking_tag {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_tracking_tags", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// Nút của website (gốc = cả khách).
        pub org_id: Uuid,
        /// Khoá nhà cung cấp cho sẵn (`ga4`, `gtm`, `google_ads`, `meta`, `tiktok`, `zalo`).
        pub provider: String,
        pub tracking_id: String,
        /// `active` hay `paused`.
        pub status: String,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod cookie_setting {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `org_id`): không cột nào mang `#[record(primary_key)]`.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_cookie_settings", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub org_id: Uuid,
        pub enabled: bool,
        /// JSON: nhóm tuỳ chọn khách bật (`preferences`, `analytics`, `marketing`).
        pub categories: String,
        pub policy_version: i32,
        /// SHA-256 của (nhóm hiệu lực, nhà cung cấp đang bật): đổi thì tăng `policy_version`.
        pub signature: String,
        /// `bottom`, `top` hay `center`.
        pub position: String,
        pub updated_by: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod cookie_consent {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_cookie_consents", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub org_id: Uuid,
        /// Mã ngẫu nhiên do giao diện tạo, giữ trong cookie cần thiết.
        pub consent_id: String,
        /// JSON: nhóm người xem đã chọn.
        pub categories: String,
        pub policy_version: i32,
        /// Băm khối IP (`ip_hash::fingerprint`), không giữ IP thô.
        pub ip_hash: Option<String>,
        pub user_id: Option<Uuid>,
        pub created_at: Timestamp,
    }
}

// ---- Vụ việc: báo vi phạm, khiếu nại, cung cấp thông tin cho cơ quan --------------------

pub(crate) mod case {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_cases", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `ip_infringement`, `counterfeit`, `prohibited_goods`, `consumer_complaint`, `other`.
        pub kind: String,
        /// Đích `<module>.<loại>:<id>` hay `''`.
        pub target: String,
        /// Nút bị phản ánh (người bán trên sàn); `None`: không nêu.
        pub respondent_org_id: Option<Uuid>,
        /// `guest`, `user`, `rights_holder`, `authority`.
        pub reporter_kind: String,
        pub reporter_user_id: Option<Uuid>,
        pub reporter_name: Option<String>,
        pub reporter_email: Option<String>,
        pub reporter_phone: Option<String>,
        /// Kênh tiếp nhận: `public`, `staff`.
        pub channel: String,
        pub claim: String,
        /// JSON: văn bằng, link chứng cứ.
        pub rights: String,
        /// `received`, `under_review`, `awaiting_response`, `decided`, `closed`, `withdrawn`.
        pub status: String,
        pub restricted: bool,
        /// `upheld`, `rejected`, `partially_upheld` hay `''`.
        pub decision: String,
        pub decision_reason: Option<String>,
        pub ack_due_at: Timestamp,
        pub acknowledged_at: Option<Timestamp>,
        pub respond_by: Timestamp,
        pub decide_by: Timestamp,
        pub decided_at: Option<Timestamp>,
        pub decided_by: Option<Uuid>,
        /// SHA-256 của mã tra cứu trả cho người báo (chỉ lưu băm).
        pub tracking_hash: String,
        /// Lớp chống spam giữ lại (lý do); `None`: bình thường.
        pub spam_reason: Option<String>,
        /// Mốc quá hạn đã nhắc: `''`, `ack`, `decide`.
        pub overdue_notified: String,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    /// Ghi mọi cột của vụ `row` (trừ `id`, `tenant_id`), chỉ khi dòng còn khớp `guard` (phiên bản
    /// `updated_at`). Trả số dòng đã ghi (0: không dòng nào khớp).
    pub(crate) async fn save(
        transaction: &autoxide_kernel::db::TenantTx,
        row: &Model,
        guard: autoxide_kernel::db::Cond<Model>,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        transaction
            .update::<Model>()
            .set(Model::KIND, row.kind.clone())
            .set(Model::TARGET, row.target.clone())
            .set(Model::RESPONDENT_ORG_ID, row.respondent_org_id)
            .set(Model::REPORTER_KIND, row.reporter_kind.clone())
            .set(Model::REPORTER_USER_ID, row.reporter_user_id)
            .set(Model::REPORTER_NAME, row.reporter_name.clone())
            .set(Model::REPORTER_EMAIL, row.reporter_email.clone())
            .set(Model::REPORTER_PHONE, row.reporter_phone.clone())
            .set(Model::CHANNEL, row.channel.clone())
            .set(Model::CLAIM, row.claim.clone())
            .set(Model::RIGHTS, row.rights.clone())
            .set(Model::STATUS, row.status.clone())
            .set(Model::RESTRICTED, row.restricted)
            .set(Model::DECISION, row.decision.clone())
            .set(Model::DECISION_REASON, row.decision_reason.clone())
            .set(Model::ACK_DUE_AT, row.ack_due_at)
            .set(Model::ACKNOWLEDGED_AT, row.acknowledged_at)
            .set(Model::RESPOND_BY, row.respond_by)
            .set(Model::DECIDE_BY, row.decide_by)
            .set(Model::DECIDED_AT, row.decided_at)
            .set(Model::DECIDED_BY, row.decided_by)
            .set(Model::TRACKING_HASH, row.tracking_hash.clone())
            .set(Model::SPAM_REASON, row.spam_reason.clone())
            .set(Model::OVERDUE_NOTIFIED, row.overdue_notified.clone())
            .set(Model::CREATED_BY, row.created_by)
            .set(Model::CREATED_AT, row.created_at)
            .set(Model::UPDATED_AT, row.updated_at)
            .filter(Model::ID.eq(row.id))
            .filter(guard)
            .exec()
            .await
    }
}

pub(crate) mod case_respondent {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `case_id`, `user_id`): không cột nào mang `#[record(primary_key)]`.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_case_respondents", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub case_id: Uuid,
        pub user_id: Uuid,
    }
}

pub(crate) mod case_entry {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_case_entries", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub case_id: Uuid,
        /// `note`, `status`, `response`, `evidence`, `restriction`, `decision`, `disclosure`.
        pub kind: String,
        /// `staff`, `reporter`, `respondent`, `system`.
        pub author_kind: String,
        pub author_user_id: Option<Uuid>,
        pub body: String,
        /// JSON: ID file (module `files`).
        pub files: String,
        pub created_at: Timestamp,
    }
}

pub(crate) mod disclosure {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_disclosures", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub case_id: Option<Uuid>,
        pub authority: String,
        pub request_reference: String,
        pub legal_basis: String,
        pub requested_at: Timestamp,
        /// `org:<id>` hay `user:<id>`.
        pub subject: String,
        /// JSON: TÊN trường đã cung cấp, không giá trị.
        pub fields: String,
        pub disclosed_by: Uuid,
        pub disclosed_at: Timestamp,
    }
}

/// Bản ghi lớp `db` của module (`#[derive(Record)]`), cho bước đối chiếu lúc khởi động.
pub(crate) fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    use autoxide_kernel::db::RecordInfo;
    vec![
        RecordInfo::of::<rule::Model>(),
        RecordInfo::of::<policy::Model>(),
        RecordInfo::of::<document::Model>(),
        RecordInfo::of::<version::Model>(),
        RecordInfo::of::<acceptance::Model>(),
        RecordInfo::of::<consent::Model>(),
        RecordInfo::of::<consent_record::Model>(),
        RecordInfo::of::<purpose::Model>(),
        RecordInfo::of::<legal_profile::Model>(),
        RecordInfo::of::<website::Model>(),
        RecordInfo::of::<website_page::Model>(),
        RecordInfo::of::<incident::Model>(),
        RecordInfo::of::<incident_entry::Model>(),
        RecordInfo::of::<subject_request::Model>(),
        RecordInfo::of::<tracking_tag::Model>(),
        RecordInfo::of::<cookie_setting::Model>(),
        RecordInfo::of::<cookie_consent::Model>(),
        RecordInfo::of::<case::Model>(),
        RecordInfo::of::<case_respondent::Model>(),
        RecordInfo::of::<case_entry::Model>(),
        RecordInfo::of::<disclosure::Model>(),
        RecordInfo::of::<kyc_profile::Model>(),
        RecordInfo::of::<kyc_attempt::Model>(),
        RecordInfo::of::<kyc_callback::Model>(),
        RecordInfo::of::<account_verification::Model>(),
        RecordInfo::of::<phone_challenge::Model>(),
        RecordInfo::of::<phone_known_client::Model>(),
        RecordInfo::of::<phone_failure::Model>(),
    ]
}

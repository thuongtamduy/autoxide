//! Migration của module `compliance`. Đã commit thì không sửa — thêm migration mới vào cuối [`all`].
//!
//! `compliance_rules` là bảng **mặt điều khiển** (luật dùng chung mọi khách, như `tax_rates`); mọi bảng
//! khác là cấp khách hàng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, ForeignKey, Index, Plan, Table};

mod case_takedown;
mod cross_border;
mod kyc_document_key;
mod kyc_pending_index;
mod kyc_seller_details;
mod list_indexes;
mod marketing_sends;
mod phone_challenge_block;
mod phone_otp_state;
mod subject_request_fulfil;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(KycAndRules),
        Box::new(LegalDocuments),
        Box::new(Consents),
        autoxide_kernel::event::outbox_migration("m0004_create_events", "compliance"),
        autoxide_kernel::event::outbox_actor_migration("m0005_add_event_actor", "compliance"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("compliance")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "compliance"),
        autoxide_kernel::job::jobs_migration("m0007_create_jobs", "compliance"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0008_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("compliance")],
        ),
        Box::new(AccountVerification),
        // Bảng `compliance_throttle`: giới hạn số mã một lần theo số, người dùng, IP băm.
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0010_create_throttle",
            "compliance",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0011_tenancy_throttle",
            vec![autoxide_kernel::unstable::throttle::tenant_table("compliance")],
        ),
        Box::new(MoitWebsites),
        Box::new(Privacy),
        Box::new(Tracking),
        Box::new(Cases),
        // Bảng `compliance_antispam_nonces`: nonce của token form của hai kênh báo công khai.
        autoxide_kernel::unstable::antispam::antispam_migration(
            "m0016_create_antispam_nonces",
            "compliance",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0017_tenancy_antispam_nonces",
            vec![autoxide_kernel::unstable::antispam::tenant_table("compliance")],
        ),
        Box::new(ConsentStatsIndex),
        Box::new(KycReviewNote),
        Box::new(kyc_document_key::KycVerifiedDocument),
        Box::new(phone_challenge_block::PhoneChallengeBlock),
        Box::new(list_indexes::ListIndexes),
        Box::new(phone_otp_state::PhoneOtpState),
        Box::new(kyc_seller_details::KycSellerDetails),
        Box::new(subject_request_fulfil::SubjectRequestFulfil),
        Box::new(marketing_sends::MarketingSends),
        Box::new(case_takedown::CaseTakedown),
        Box::new(kyc_pending_index::KycPendingIndex),
        Box::new(cross_border::CrossBorder),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "compliance",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
    ]
}

fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

fn drop_all(plan: &mut Plan, tables: &[&str]) {
    for table in tables {
        plan.drop_table(*table);
    }
}

struct KycAndRules;

impl autoxide_kernel::migration::Migration for KycAndRules {
    fn name(&self) -> &'static str {
        "m0001_kyc_and_verification"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("jurisdiction", 8))
                .column(schema::string_len("key", 64))
                .column(schema::big_integer("version"))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::timestamp_with_time_zone_null("effective_to"))
                .column(schema::text("body"))
                .column(schema::text("legal_basis"))
                .column(schema::boolean("needs_legal_review"))
                .column(schema::string_len("source", 16))
                .column(schema::timestamp_with_time_zone("imported_at")),
        );
        index(
            plan,
            "compliance_rules",
            "compliance_rules_version_idx",
            &["jurisdiction", "key", "version"],
            true,
        );
        plan.create_table(
            Table::new("compliance_policies")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 64))
                .column(schema::text("value"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "key"]),
        );
        plan.create_table(
            Table::new("compliance_kyc_profiles")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("subject_kind", 16))
                .column(schema::string_len("subject_id", 200))
                .column(schema::string_len("party_type", 32))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("method", 32))
                .column(schema::string_len_null("provider", 32))
                .column(schema::string_len_null("provider_reference", 100))
                .column(schema::string_len_null("verified_name", 200))
                .column(schema::string_len_null("document_kind", 32))
                .column(schema::string_len_null("document_hash", 64))
                .column(schema::string_len_null("document_last4", 4))
                .column(schema::string_len_null("assurance", 32))
                .column(schema::text("document_files"))
                .column(schema::text_null("info_request"))
                .column(schema::timestamp_with_time_zone_null("verified_at"))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::string_len_null("reason_code", 64))
                .column(schema::uuid_null("reviewed_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_kyc_profiles",
            "compliance_kyc_profiles_subject_idx",
            &["tenant_id", "subject_kind", "subject_id"],
            true,
        );
        index(
            plan,
            "compliance_kyc_profiles",
            "compliance_kyc_profiles_status_idx",
            &["tenant_id", "status", "id"],
            false,
        );
        index(
            plan,
            "compliance_kyc_profiles",
            "compliance_kyc_profiles_document_idx",
            &["tenant_id", "document_hash"],
            false,
        );
        index(
            plan,
            "compliance_kyc_profiles",
            "compliance_kyc_profiles_expiry_sweep_idx",
            &["status", "expires_at"],
            false,
        );
        plan.create_table(
            Table::new("compliance_kyc_attempts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("profile_id"))
                .column(schema::string_len("method", 32))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("provider_reference", 100))
                .column(schema::string_len("status", 16))
                .column(schema::string_len_null("result_code", 64))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("completed_at"))
                .foreign_key(
                    ForeignKey::new("compliance_kyc_attempts_profile_fk")
                        .from("compliance_kyc_attempts", ["profile_id"])
                        .to("compliance_kyc_profiles", ["id"]),
                ),
        );
        index(
            plan,
            "compliance_kyc_attempts",
            "compliance_kyc_attempts_reference_idx",
            &["tenant_id", "provider", "provider_reference"],
            true,
        );
        index(
            plan,
            "compliance_kyc_attempts",
            "compliance_kyc_attempts_profile_idx",
            &["tenant_id", "profile_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("compliance_kyc_callbacks")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("provider_reference", 100))
                .column(schema::text("body"))
                .column(schema::timestamp_with_time_zone("received_at"))
                .column(schema::timestamp_with_time_zone_null("processed_at")),
        );
        index(
            plan,
            "compliance_kyc_callbacks",
            "compliance_kyc_callbacks_received_idx",
            &["tenant_id", "received_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(
            plan,
            &[
                "compliance_kyc_callbacks",
                "compliance_kyc_attempts",
                "compliance_kyc_profiles",
                "compliance_policies",
                "compliance_rules",
            ],
        );
    }
}

struct LegalDocuments;

impl autoxide_kernel::migration::Migration for LegalDocuments {
    fn name(&self) -> &'static str {
        "m0002_legal_and_documents"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_documents")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("org_key", 36))
                .column(schema::string_len("kind", 32))
                .column(schema::string_len("audience", 16))
                .column(schema::string_len("title", 200))
                .column(schema::integer_null("current_version"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_documents",
            "compliance_documents_kind_idx",
            &["tenant_id", "org_key", "kind"],
            true,
        );
        plan.create_table(
            Table::new("compliance_document_versions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("document_id"))
                .column(schema::integer("version"))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("source", 100))
                .column(schema::string_len("title", 200))
                .column(schema::text("body"))
                .column(schema::string_len("sha256", 64))
                .column(schema::timestamp_with_time_zone("effective_from"))
                .column(schema::boolean("requires_reacceptance"))
                .column(schema::uuid_null("published_by"))
                .column(schema::timestamp_with_time_zone("published_at"))
                .foreign_key(
                    ForeignKey::new("compliance_document_versions_document_fk")
                        .from("compliance_document_versions", ["document_id"])
                        .to("compliance_documents", ["id"]),
                ),
        );
        index(
            plan,
            "compliance_document_versions",
            "compliance_document_versions_number_idx",
            &["tenant_id", "document_id", "version", "locale"],
            true,
        );
        plan.create_table(
            Table::new("compliance_acceptances")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("document_id"))
                .column(schema::integer("version"))
                .column(schema::uuid("version_id"))
                .column(schema::string_len("subject_kind", 16))
                .column(schema::string_len("subject_id", 200))
                .column(schema::uuid_null("accepted_by"))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("method", 16))
                .column(schema::string_len_null("ip_fingerprint", 64))
                .column(schema::string_len_null("user_agent", 300))
                .column(schema::string_len("sha256", 64))
                .column(schema::timestamp_with_time_zone("accepted_at"))
                .foreign_key(
                    ForeignKey::new("compliance_acceptances_version_fk")
                        .from("compliance_acceptances", ["version_id"])
                        .to("compliance_document_versions", ["id"]),
                ),
        );
        index(
            plan,
            "compliance_acceptances",
            "compliance_acceptances_once_idx",
            &["tenant_id", "version_id", "subject_kind", "subject_id"],
            true,
        );
        index(
            plan,
            "compliance_acceptances",
            "compliance_acceptances_subject_idx",
            &["tenant_id", "subject_kind", "subject_id", "document_id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(
            plan,
            &["compliance_acceptances", "compliance_document_versions", "compliance_documents"],
        );
    }
}

struct Consents;

impl autoxide_kernel::migration::Migration for Consents {
    fn name(&self) -> &'static str {
        "m0003_privacy_and_cases"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_consents")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("subject_kind", 16))
                .column(schema::string_len("subject_key", 64))
                .column(schema::string_len_null("subject_value", 320))
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len("purpose", 64))
                .column(schema::string_len("scope", 100))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("state", 16))
                .column(schema::timestamp_with_time_zone_null("granted_at"))
                .column(schema::timestamp_with_time_zone_null("withdrawn_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_consents",
            "compliance_consents_key_idx",
            &["tenant_id", "subject_kind", "subject_key", "purpose", "scope", "channel"],
            true,
        );
        plan.create_table(
            Table::new("compliance_consent_records")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("consent_id"))
                .column(schema::string_len("action", 16))
                .column(schema::text("evidence"))
                .column(schema::string_len("source", 64))
                .column(schema::string_len("source_ref", 200))
                .column(schema::timestamp_with_time_zone("recorded_at"))
                .foreign_key(
                    ForeignKey::new("compliance_consent_records_consent_fk")
                        .from("compliance_consent_records", ["consent_id"])
                        .to("compliance_consents", ["id"]),
                ),
        );
        index(
            plan,
            "compliance_consent_records",
            "compliance_consent_records_ref_idx",
            &["tenant_id", "source_ref", "action"],
            true,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &["compliance_consent_records", "compliance_consents"]);
    }
}

/// Xác thực tài khoản đăng nội dung (NĐ 147/2024): số điện thoại đã xác thực của từng người
/// dùng và mã một lần đang chờ nhập. Mức "định danh" đọc thẳng từ hồ sơ KYC, không chép sang đây.
struct AccountVerification;

impl autoxide_kernel::migration::Migration for AccountVerification {
    fn name(&self) -> &'static str {
        "m0009_account_verification"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_account_verifications")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len_null("phone", 16))
                // SHA-256 của số E.164; `''` khi chưa có số (cột tham gia index không để NULL).
                .column(schema::string_len("phone_key", 64))
                .column(schema::timestamp_with_time_zone_null("phone_verified_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "user_id"]),
        );
        index(
            plan,
            "compliance_account_verifications",
            "compliance_account_verifications_phone_idx",
            &["tenant_id", "phone_key"],
            false,
        );
        plan.create_table(
            Table::new("compliance_phone_challenges")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("phone", 16))
                .column(schema::string_len("code_hash", 64))
                .column(schema::integer("attempts"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("consumed_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "compliance_phone_challenges",
            "compliance_phone_challenges_user_idx",
            &["tenant_id", "user_id", "created_at"],
            false,
        );
        // Xác nhận khoá mọi mã đang chờ của cùng một số (theo thứ tự ID) để hai người không cùng nhận
        // một số khi chỉ được một tài khoản.
        index(
            plan,
            "compliance_phone_challenges",
            "compliance_phone_challenges_phone_idx",
            &["tenant_id", "phone", "id"],
            false,
        );
        index(
            plan,
            "compliance_phone_challenges",
            "compliance_phone_challenges_sweep_idx",
            &["created_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(plan, &["compliance_phone_challenges", "compliance_account_verifications"]);
    }
}

/// Hồ sơ pháp lý, website và trang gắn website cho thông báo / đăng ký với Bộ Công Thương.
/// `org_id` luôn có giá trị: nút gốc (`root_of(tenant)`) là cả khách — không dùng NULL, nên unique
/// và lọc theo phạm vi giống mọi bảng theo nút.
struct MoitWebsites;

impl autoxide_kernel::migration::Migration for MoitWebsites {
    fn name(&self) -> &'static str {
        "m0012_moit_websites"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_legal_profiles")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("entity_type", 32))
                .column(schema::string_len("legal_name", 200))
                .column(schema::string_len_null("trade_name", 200))
                .column(schema::string_len_null("tax_code", 14))
                .column(schema::string_len_null("registration_number", 50))
                .column(schema::string_len_null("registration_issued_on", 10))
                .column(schema::string_len_null("registration_issued_by", 200))
                // `Address` của module `address` (JSON, kèm tên lúc ghi).
                .column(schema::text_null("address"))
                .column(schema::string_len_null("representative_name", 200))
                .column(schema::string_len_null("representative_title", 100))
                .column(schema::string_len_null("phone", 20))
                .column(schema::string_len_null("email", 254))
                .column(schema::uuid_null("kyc_profile_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_legal_profiles",
            "compliance_legal_profiles_org_key",
            &["tenant_id", "org_id"],
            true,
        );
        plan.create_table(
            Table::new("compliance_websites")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("domain", 253))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("website_kind", 16))
                .column(schema::string_len("moit_status", 24))
                .column(schema::string_len_null("moit_reference", 100))
                .column(schema::timestamp_with_time_zone_null("submitted_at"))
                .column(schema::timestamp_with_time_zone_null("decided_at"))
                .column(schema::string_len_null("logo_link_url", 500))
                .column(schema::string_len_null("logo_image_url", 500))
                .column(schema::integer_null("checklist_version"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_websites",
            "compliance_websites_domain_key",
            &["tenant_id", "domain"],
            true,
        );
        index(
            plan,
            "compliance_websites",
            "compliance_websites_org_idx",
            &["tenant_id", "org_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("compliance_website_pages")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("website_id"))
                .column(schema::string_len("page_kind", 32))
                // Đối tượng của sổ đối tượng, vd `content.entry:<id>`.
                .column(schema::string_len("resource", 200))
                .column(schema::timestamp_with_time_zone("linked_at"))
                .primary_key(["tenant_id", "website_id", "page_kind"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(
            plan,
            &["compliance_website_pages", "compliance_websites", "compliance_legal_profiles"],
        );
    }
}

/// Sổ mục đích xử lý, sự cố dữ liệu cá nhân (mốc 72 giờ) và sổ yêu cầu của chủ thể qua kênh khác.
struct Privacy;

impl autoxide_kernel::migration::Migration for Privacy {
    fn name(&self) -> &'static str {
        "m0013_privacy"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_purposes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("category", 16))
                .column(schema::string_len("legal_basis", 24))
                .column(schema::text("data_categories"))
                .column(schema::text("recipients"))
                .column(schema::text("description"))
                .column(schema::string_len_null("retention", 200))
                .column(schema::boolean("active"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(plan, "compliance_purposes", "compliance_purposes_key", &["tenant_id", "key"], true);
        plan.create_table(
            Table::new("compliance_incidents")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("title", 200))
                .column(schema::text("description"))
                .column(schema::string_len("severity", 16))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("detected_at"))
                .column(schema::timestamp_with_time_zone("report_due_at"))
                .column(schema::integer("reminded_hours"))
                .column(schema::timestamp_with_time_zone_null("authority_notified_at"))
                .column(schema::string_len_null("authority_reference", 100))
                .column(schema::timestamp_with_time_zone_null("subjects_notified_at"))
                .column(schema::text("data_categories"))
                .column(schema::big_integer_null("affected_count"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_incidents",
            "compliance_incidents_due_idx",
            &["tenant_id", "status", "report_due_at"],
            false,
        );
        // Job nhắc hạn quét mọi khách của một database.
        index(
            plan,
            "compliance_incidents",
            "compliance_incidents_sweep_idx",
            &["status", "report_due_at"],
            false,
        );
        plan.create_table(
            Table::new("compliance_incident_entries")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("incident_id"))
                .column(schema::text("body"))
                .column(schema::uuid_null("author_user_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "compliance_incident_entries",
            "compliance_incident_entries_incident_idx",
            &["tenant_id", "incident_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("compliance_subject_requests")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("channel", 16))
                .column(schema::string_len("subject_kind", 8))
                .column(schema::string_len("subject", 254))
                .column(schema::timestamp_with_time_zone("received_at"))
                .column(schema::timestamp_with_time_zone("due_at"))
                .column(schema::string_len("status", 16))
                .column(schema::text_null("reason"))
                .column(schema::text_null("notes"))
                .column(schema::uuid_null("handled_by"))
                .column(schema::timestamp_with_time_zone_null("closed_at"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_subject_requests",
            "compliance_subject_requests_due_idx",
            &["tenant_id", "status", "due_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(
            plan,
            &[
                "compliance_subject_requests",
                "compliance_incident_entries",
                "compliance_incidents",
                "compliance_purposes",
            ],
        );
    }
}

/// Mã theo dõi quảng cáo của website, banner đồng ý cookie và bằng chứng đồng ý ẩn danh.
struct Tracking;

impl autoxide_kernel::migration::Migration for Tracking {
    fn name(&self) -> &'static str {
        "m0014_tracking_and_cookies"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_tracking_tags")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("provider", 32))
                .column(schema::string_len("tracking_id", 64))
                .column(schema::string_len("status", 16))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        index(
            plan,
            "compliance_tracking_tags",
            "compliance_tracking_tags_key",
            &["tenant_id", "org_id", "provider", "tracking_id"],
            true,
        );
        plan.create_table(
            Table::new("compliance_cookie_settings")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::boolean("enabled"))
                .column(schema::text("categories"))
                .column(schema::integer("policy_version"))
                .column(schema::string_len("signature", 64))
                .column(schema::string_len("position", 16))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "org_id"]),
        );
        plan.create_table(
            Table::new("compliance_cookie_consents")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("consent_id", 64))
                .column(schema::text("categories"))
                .column(schema::integer("policy_version"))
                .column(schema::string_len_null("ip_hash", 32))
                .column(schema::uuid_null("user_id"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "compliance_cookie_consents",
            "compliance_cookie_consents_consent_idx",
            &["tenant_id", "consent_id"],
            false,
        );
        index(
            plan,
            "compliance_cookie_consents",
            "compliance_cookie_consents_org_idx",
            &["tenant_id", "org_id", "created_at"],
            false,
        );
        index(
            plan,
            "compliance_cookie_consents",
            "compliance_cookie_consents_sweep_idx",
            &["created_at"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(
            plan,
            &[
                "compliance_cookie_consents",
                "compliance_cookie_settings",
                "compliance_tracking_tags",
            ],
        );
    }
}

/// Vụ việc (bước 37): báo vi phạm sở hữu trí tuệ / hàng giả / hàng cấm, khiếu nại của người
/// tiêu dùng, người bị phản ánh, lưu vết (chỉ thêm) và sổ cung cấp thông tin cho cơ quan có thẩm quyền.
struct Cases;

impl autoxide_kernel::migration::Migration for Cases {
    fn name(&self) -> &'static str {
        "m0015_cases"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("compliance_cases")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 24))
                .column(schema::string_len("target", 200))
                .column(schema::uuid_null("respondent_org_id"))
                .column(schema::string_len("reporter_kind", 16))
                .column(schema::uuid_null("reporter_user_id"))
                .column(schema::string_len_null("reporter_name", 200))
                .column(schema::string_len_null("reporter_email", 320))
                .column(schema::string_len_null("reporter_phone", 32))
                .column(schema::string_len("channel", 16))
                .column(schema::text("claim"))
                .column(schema::text("rights"))
                .column(schema::string_len("status", 24))
                .column(schema::boolean("restricted"))
                .column(schema::string_len("decision", 24))
                .column(schema::text_null("decision_reason"))
                .column(schema::timestamp_with_time_zone("ack_due_at"))
                .column(schema::timestamp_with_time_zone_null("acknowledged_at"))
                .column(schema::timestamp_with_time_zone("respond_by"))
                .column(schema::timestamp_with_time_zone("decide_by"))
                .column(schema::timestamp_with_time_zone_null("decided_at"))
                .column(schema::uuid_null("decided_by"))
                .column(schema::string_len("tracking_hash", 64))
                .column(schema::string_len_null("spam_reason", 100))
                .column(schema::string_len("overdue_notified", 16))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        for (name, columns) in [
            ("compliance_cases_due_idx", &["tenant_id", "status", "decide_by"][..]),
            ("compliance_cases_target_idx", &["tenant_id", "target"][..]),
            ("compliance_cases_respondent_idx", &["tenant_id", "respondent_org_id", "id"][..]),
            ("compliance_cases_list_idx", &["tenant_id", "id"][..]),
            // Job nhắc hạn quét mọi khách của một database.
            ("compliance_cases_sweep_idx", &["status", "decide_by"][..]),
        ] {
            index(plan, "compliance_cases", name, columns, false);
        }
        plan.create_table(
            Table::new("compliance_case_respondents")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("case_id"))
                .column(schema::uuid("user_id"))
                .primary_key(["tenant_id", "case_id", "user_id"]),
        );
        index(
            plan,
            "compliance_case_respondents",
            "compliance_case_respondents_user_idx",
            &["tenant_id", "user_id", "case_id"],
            false,
        );
        plan.create_table(
            Table::new("compliance_case_entries")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("case_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("author_kind", 16))
                .column(schema::uuid_null("author_user_id"))
                .column(schema::text("body"))
                .column(schema::text("files"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        index(
            plan,
            "compliance_case_entries",
            "compliance_case_entries_case_idx",
            &["tenant_id", "case_id", "id"],
            false,
        );
        plan.create_table(
            Table::new("compliance_disclosures")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("case_id"))
                .column(schema::string_len("authority", 200))
                .column(schema::string_len("request_reference", 100))
                .column(schema::text("legal_basis"))
                .column(schema::timestamp_with_time_zone("requested_at"))
                .column(schema::string_len("subject", 64))
                .column(schema::text("fields"))
                .column(schema::uuid("disclosed_by"))
                .column(schema::timestamp_with_time_zone("disclosed_at")),
        );
        index(
            plan,
            "compliance_disclosures",
            "compliance_disclosures_at_idx",
            &["tenant_id", "disclosed_at"],
            false,
        );
        index(
            plan,
            "compliance_disclosures",
            "compliance_disclosures_list_idx",
            &["tenant_id", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        drop_all(
            plan,
            &[
                "compliance_disclosures",
                "compliance_case_entries",
                "compliance_case_respondents",
                "compliance_cases",
            ],
        );
    }
}

/// Index đếm người đồng ý / đã rút theo mục đích (`GET /purposes`): đọc thẳng từ index, không
/// quét bảng đồng ý.
struct ConsentStatsIndex;

impl autoxide_kernel::migration::Migration for ConsentStatsIndex {
    fn name(&self) -> &'static str {
        "m0018_consent_stats_index"
    }

    fn up(&self, plan: &mut Plan) {
        index(
            plan,
            "compliance_consents",
            "compliance_consents_stats_idx",
            &["tenant_id", "purpose", "state", "subject_key"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("compliance_consents_stats_idx", "compliance_consents");
    }
}

/// Ghi chú của người duyệt khi từ chối / thu hồi hồ sơ định danh.
struct KycReviewNote;

impl autoxide_kernel::migration::Migration for KycReviewNote {
    fn name(&self) -> &'static str {
        "m0019_kyc_review_note"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("compliance_kyc_profiles").add_column(schema::text_null("review_note")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("compliance_kyc_profiles").drop_column("review_note"));
    }
}

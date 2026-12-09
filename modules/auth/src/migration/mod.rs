//! Migration của module `auth`, theo thứ tự áp dụng. Đã commit thì không sửa —
//! thêm file mới và một dòng vào cuối [`all`].

mod m0001_create_user;
mod m0002_create_refresh_token;
mod m0003_create_roles;
mod m0004_create_login_throttle;
mod m0005_create_api_keys;
mod m0006_create_totp;
mod m0007_create_recovery_codes;
mod m0008_create_mfa_challenge;
mod m0011_create_password_reset;
mod m0012_add_email_verified;
mod m0013_create_email_verification;
mod m0014_create_passkeys;
mod m0015_add_session_details;
mod m0016_add_user_search;
mod m0017_fold_user_search;
mod m0018_move_login_throttle;
mod m0019_move_tokens;
mod m0021_add_cleanup_indexes;
mod m0023_add_last_sign_in;
mod m0024_session_sign_in;
mod m0025_passkey_aaguid;
mod m0026_tenancy;
mod m0027_widen_totp_secret;
mod m0029_org_scopes;
mod m0030_account;
mod m0031_realm;
mod m0032_delegations;
mod m0033_invitations;
mod m0034_support_grants;
mod m0035_api_key_kind;
mod m0036_oidc;
mod m0037_role_denies;
mod m0038_api_key_networks;
mod m0039_api_key_rotation;
mod m0040_api_key_approval;
mod m0041_tenant_guardrails;
mod m0042_session_authenticated_at;
mod m0043_phone_accounts;
mod m0044_scim;
mod m0045_scim_groups;
mod m0046_oidc_configured_by;
pub(crate) mod m0047_list_page_indexes;
pub(crate) mod m0048_oauth;
mod m0049_scim_owners;
mod m0050_oauth_exchange;
mod m0051_step_up_conditions;
mod m0052_api_key_records;
mod m0053_role_activation;
mod m0054_support_requests;
mod m0055_view_as;
mod m0056_live_session_index;
mod m0057_drop_phone_key;
mod m0058_end_user_realm;
pub(crate) mod u0001_seal_totp;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_user::Migration),
        Box::new(m0002_create_refresh_token::Migration),
        Box::new(m0003_create_roles::Migration),
        Box::new(m0004_create_login_throttle::Migration),
        Box::new(m0005_create_api_keys::Migration),
        Box::new(m0006_create_totp::Migration),
        Box::new(m0007_create_recovery_codes::Migration),
        Box::new(m0008_create_mfa_challenge::Migration),
        // Bảng `auth_events` (transactional outbox), định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0009_create_events", "auth"),
        // Bảng `auth_jobs` (job queue), định nghĩa ở kernel.
        autoxide_kernel::job::jobs_migration("m0010_create_jobs", "auth"),
        Box::new(m0011_create_password_reset::Migration),
        Box::new(m0012_add_email_verified::Migration),
        Box::new(m0013_create_email_verification::Migration),
        Box::new(m0014_create_passkeys::Migration),
        Box::new(m0015_add_session_details::Migration),
        Box::new(m0016_add_user_search::Migration),
        Box::new(m0017_fold_user_search::Migration),
        Box::new(m0018_move_login_throttle::Migration),
        Box::new(m0019_move_tokens::Migration),
        // Cột `actor_kind` của bảng `auth_events` (người lạ khác hệ thống).
        autoxide_kernel::event::outbox_actor_migration("m0020_add_event_actor", "auth"),
        Box::new(m0021_add_cleanup_indexes::Migration),
        // Bảng phụ trợ của kernel (event, job, throttle, token, nonce) mang `tenant_id`.
        autoxide_kernel::tenancy::migration::adopt(
            "m0022_tenancy_helpers",
            vec![
                autoxide_kernel::event::tenant_table("auth"),
                autoxide_kernel::job::tenant_table("auth"),
                autoxide_kernel::unstable::throttle::tenant_table("auth"),
                autoxide_kernel::unstable::tokens::tenant_table("auth"),
            ],
        ),
        Box::new(m0023_add_last_sign_in::Migration),
        // Cách đăng nhập và quốc gia gần đúng của phiên.
        Box::new(m0024_session_sign_in::Migration),
        // Loại authenticator của passkey.
        Box::new(m0025_passkey_aaguid::Migration),
        // Mọi bảng của `auth` thuộc một khách (bước 33 B12).
        Box::new(m0026_tenancy::Migration::new()),
        // Secret TOTP đã mã hoá dài hơn cột cũ (Postgres). Ngay sau đó upgrade `u0001_seal_totp`
        // mã hoá secret đã có.
        Box::new(m0027_widen_totp_secret::Migration),
        // Danh sách theo khách sắp theo `id` cần index `(tenant_id, id)` (đo ở bước 33 C).
        autoxide_kernel::tenancy::migration::list_index(
            "m0028_tenant_list_index",
            vec!["auth_user", "auth_role"],
        ),
        // Quyền theo nút: độ sâu của permission, membership và API key gắn nút (bước 34).
        Box::new(m0029_org_scopes::Migration),
        // Ngôn ngữ, múi giờ ưa thích; role bắt buộc MFA (bước 34 mục 9).
        Box::new(m0030_account::Migration),
        // Danh tính hai lớp: nhân sự và người dùng cuối (bước 34 mục 8).
        Box::new(m0031_realm::Migration),
        // Uỷ quyền theo cây khách hàng (bước 34 mục 10).
        Box::new(m0032_delegations::Migration),
        // Lời mời người dùng qua email (bước 34 mục 12).
        Box::new(m0033_invitations::Migration),
        // Quyền vào hỗ trợ của nhân sự nền tảng (bước 34 mục 13).
        Box::new(m0034_support_grants::Migration),
        // Loại API key (bước 51 P12).
        Box::new(m0035_api_key_kind::Migration),
        // Đường người làm vào khách (bước 34).
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "auth"),
        // Đăng nhập qua nhà cung cấp danh tính (bước 40 P3).
        Box::new(m0036_oidc::Migration),
        // Deny thắng allow trên role (bước 54).
        Box::new(m0037_role_denies::Migration),
        // API key: dải IP được gọi, hạn bắt buộc (bước 54).
        Box::new(m0038_api_key_networks::Migration),
        // Xoay vòng API key (bước 54).
        Box::new(m0039_api_key_rotation::Migration),
        // Quản trị duyệt API key (bước 54).
        Box::new(m0040_api_key_approval::Migration),
        // Rào quyền tối đa cho khách con (bước 54).
        Box::new(m0041_tenant_guardrails::Migration),
        // Xác nhận lại cho việc nhạy cảm (bước 54).
        Box::new(m0042_session_authenticated_at::Migration),
        // Tài khoản người dùng cuối chỉ có số điện thoại (bước 47).
        Box::new(m0043_phone_accounts::Migration),
        // Đồng bộ nhân viên qua SCIM 2.0: token SCIM, liên kết tài khoản (bước 66).
        Box::new(m0044_scim::Migration),
        // Nhóm SCIM, luật ánh xạ nhóm → role ở nút (bước 66).
        Box::new(m0045_scim_groups::Migration),
        // Người cấu hình nhà cung cấp OIDC: giới hạn việc tự liên kết theo email.
        Box::new(m0046_oidc_configured_by::Migration),
        // Index cho danh sách có phân trang keyset (bước 70 P9).
        Box::new(m0047_list_page_indexes::Migration),
        // Máy chủ uỷ quyền OAuth 2.1 cho MCP (bước 71 G4).
        Box::new(m0048_oauth::Migration),
        // Người chịu trách nhiệm cho thành viên nhóm SCIM và liên kết SCIM (bước 70 P16).
        Box::new(m0049_scim_owners::Migration),
        // Đổi token cho agent (RFC 8693).
        Box::new(m0050_oauth_exchange::Migration),
        // Xác thực lại mạnh (acr) và điều kiện IP / khung giờ trên membership (bước 54 P5).
        Box::new(m0051_step_up_conditions::Migration),
        // API key chỉ bản ghi đã chọn (bước 54 P4).
        Box::new(m0052_api_key_records::Migration),
        // Nâng quyền đúng lúc, tài khoản khẩn cấp (bước 54 P6).
        Box::new(m0053_role_activation::Migration),
        // Khách duyệt từng lần khi nhân sự nền tảng xin vào (bước 54 P12).
        Box::new(m0054_support_requests::Migration),
        // Xem như người dùng, chỉ đọc (bước 54 P13).
        Box::new(m0055_view_as::Migration),
        // Index một phần cho câu kiểm "phiên còn sống" của mỗi request.
        Box::new(m0056_live_session_index::Migration),
        // Gỡ đăng nhập bằng số điện thoại: bỏ cột `phone_key` và index unique của nó.
        Box::new(m0057_drop_phone_key::Migration),
        // Realm `customer` → `end_user`, permission `auth.customers.*` → `auth.end_users.*`.
        Box::new(m0058_end_user_realm::Migration),
        // Nonce của token form chống spam ở endpoint công khai (`AUTOXIDE_AUTH_ANTISPAM`), theo khách.
        autoxide_kernel::unstable::antispam::antispam_migration("m0059_antispam_nonces", "auth"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0060_tenancy_antispam_nonces",
            vec![autoxide_kernel::unstable::antispam::tenant_table("auth")],
        ),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "auth",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
    ]
}

/// Upgrade dữ liệu của module, theo thứ tự.
pub(crate) fn upgrades() -> Vec<Box<dyn autoxide_kernel::migration::DataUpgrade>> {
    vec![Box::new(u0001_seal_totp::SealTotp)]
}

//! Chính sách tách / gộp khách của các bảng của `auth`.
//!
//! - Membership (`auth_user_role`), API key, lời mời gắn nút đi theo nút.
//! - Tài khoản có membership ở nút trong nhánh được CHÉP sang khách mới (cùng ID, cùng mật khẩu,
//!   TOTP, passkey) — khách nguồn vẫn giữ tài khoản đó; phiên đăng nhập không chép: người đó đăng
//!   nhập lại ở khách mới.
//! - Role là cấu hình của khách: khách mới bắt đầu bằng bản sao; gộp thì role cùng ID bỏ qua.
//! - Gộp không mở rộng quyền hay cách đăng nhập của khách nhận: dòng nào không sang, sang mà thu hẹp thì ở
//!   `merge_access.rs`.
//! - Tài khoản dịch vụ (`auth_user.kind = service`) đi như mọi tài khoản. Gộp làm khách nhận có hơn
//!   `service_account::MAX_PER_TENANT` tài khoản dịch vụ thì bị từ chối trước khi chép (`service_account::merge_cap`).

use autoxide_kernel::tenancy::Relocation;

pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .referenced("auth_user", "auth_user_role", "user_id")
        // Dấu "đã xoá tài khoản" (`deleted_accounts.rs`): khách mới nhận đúng dữ liệu mà lần xoá trước lúc tách đã nói tới. Gộp thì
        // `deleted_accounts::after_merge` bỏ hết và ghi khách nào vừa sang (`auth_merge_received`); dòng đó đi theo dữ liệu qua mọi lượt sau.
        .copy_on_split(&[
            "auth_role",
            "auth_oidc_provider",
            "auth_deleted_account",
            "auth_merge_received",
        ])
        .follow("auth_role_permission", "role_id", "auth_role")
        // Luật kích hoạt là cấu hình của role: đi theo role.
        .follow("auth_role_activation_rules", "role_id", "auth_role")
        .by_org(&["auth_api_key", "auth_user_role", "auth_invitation"])
        // Nút của các bảng này quyết định ai được làm gì: lệnh gắn lại bản ghi ngoài cây không bao giờ đụng tới chúng.
        .access_scoped(&[
            "auth_api_key",
            "auth_user_role",
            "auth_invitation",
            "auth_delegation",
            "auth_scim_group_mappings",
            "auth_scim_grants",
            "auth_role_activations",
        ])
        .follow("auth_api_key_permission", "api_key_id", "auth_api_key")
        .follow("auth_totp", "user_id", "auth_user")
        .follow("auth_recovery_code", "user_id", "auth_user")
        .follow("auth_passkey", "user_id", "auth_user")
        .follow("auth_identity", "user_id", "auth_user")
        // Dấu "tự đăng ký, chưa xác minh" đi theo tài khoản.
        .follow("auth_pending_registration", "user_id", "auth_user")
        // Số điện thoại đi theo tài khoản. Mã đang chờ băm bằng khoá của khách nguồn nên hết dùng được ở khách mới: người
        // dùng xin mã mới; số đã xác minh giữ nguyên.
        .follow("auth_user_phone", "user_id", "auth_user")
        // Xác thực danh tính đi theo tài khoản (Luật 91/2025/QH15 Điều 17 khoản 1 điểm c cho chuyển giao dữ liệu khi chia,
        // tách, sáp nhập). Mã tham chiếu băm bằng khoá của khách nguồn nên không đối soát được ở khách mới.
        .follow("auth_identity_verification", "user_id", "auth_user")
        // Uỷ quyền cấp cho khách con là của khách nguồn: tách thì ở lại, gộp thì không sang (`merge_access.rs`).
        .ephemeral(&["auth_delegation"])
        // Tài khoản khẩn cấp do admin của từng khách chỉ định: khách mới và khách nhận không thừa hưởng, tự chỉ định.
        .ephemeral(&["auth_emergency_accounts"])
        // Chế độ vào hỗ trợ do chủ khách nguồn chọn: khách mới bắt đầu ở mặc định chặt `per_request` và tự chọn lại;
        // gộp giữ chế độ của khách nhận — kể cả khi khách nhận chưa chọn: chế độ nới của khách bị gộp không mở cửa vào
        // khách nhận.
        .ephemeral(&["auth_support_policy"])
        // Kết nối SCIM (token, liên kết tài khoản, luật nhóm → role) là của khách nguồn: token mang ID khách đó. Gộp
        // không đưa luật nhóm sang, thư mục của khách nhận không được cấp role theo luật của khách bị gộp.
        .ephemeral(&[
            "auth_scim_tokens",
            "auth_scim_users",
            "auth_scim_groups",
            "auth_scim_group_members",
            "auth_scim_group_mappings",
            "auth_scim_grants",
        ])
        .ephemeral(&[
            "auth_throttle",
            // Nonce của token form chống spam: chỉ chặn gửi lại trong vài giờ.
            "auth_antispam_nonces",
            "auth_tokens",
            "auth_refresh_token",
            "auth_mfa_challenge",
            "auth_passkey_ceremony",
            "auth_support_grant",
            // Yêu cầu vào nằm ở database nền tảng, gắn yêu cầu duyệt ở khách nguồn: xin lại ở khách mới.
            "auth_support_requests",
            // Phiên "xem như" và mã đồng ý của người dùng cuối sống ngắn, gắn khách nguồn: mở lại ở khách mới.
            "auth_view_as_sessions",
            "auth_view_as_consents",
            // Lần kích hoạt role có hạn ngắn và gắn yêu cầu duyệt của khách nguồn: người dùng kích hoạt lại ở khách mới.
            "auth_role_activations",
            // Grant OAuth và token của nó gắn với khách lúc duyệt (token mang ID khách): người dùng duyệt lại ở khách
            // mới. Client đăng ký động thuộc issuer của nền tảng.
            "auth_oauth_grants",
            "auth_oauth_tokens",
            // Dấu vết refresh token của grant đã thu hồi: token mang ID khách nguồn, ở khách mới không khớp gì.
            "auth_oauth_revoked_tokens",
            "auth_oauth_clients",
            // Rào nằm ở database nền tảng, theo ID khách: không theo dữ liệu khi tách / gộp.
            "auth_tenant_guardrails",
        ])
        .follow_jobs(crate::invitation::SEND_INVITATION, "invitation_id", "auth_invitation")
        .follow_jobs(crate::email_report::SEND_EMAIL_CHANGED, "user_id", "auth_user")
        // Thư đăng nhập, đặt lại mật khẩu, yêu cầu vào hỗ trợ: token và yêu cầu của chúng không sang khách nào.
        .ephemeral_jobs(&[
            crate::reset::SEND_RESET,
            crate::login_link::SEND_LOGIN_LINK,
            crate::support::requests::OPEN_APPROVAL,
        ])
        .sealed("auth_totp", "secret", "auth.totp_secret", "id")
        .sealed("auth_oidc_provider", "client_secret", "auth.oidc_client_secret", "id")
}

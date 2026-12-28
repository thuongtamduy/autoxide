//! Mọi lý do `auth` chạm dữ liệu của khách khác khách nó được trao, khai một chỗ trong `Manifest::cross_tenant`
//! để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Job dọn định kỳ (một job mỗi database) xoá dữ liệu đăng nhập hết hạn của mọi khách.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "auth.cleanup",
    "The cleanup schedule (one job per database) deletes expired sign-in data of every tenant: refresh tokens, \
     sign-in challenges, one-time tokens of password resets and email checks, invitations, passkey ceremonies, \
     OAuth tokens, clients and exchanged grants, view-as consents and sessions. The expiry notice schedule finds the \
     service keys and SCIM tokens of every tenant that stop working soon, and records each in its own tenant.",
);

/// Job quét lần kích hoạt role hết hạn của mọi khách trên một database, rồi ghi ở khách của từng lần.
pub(crate) const ROLE_ACTIVATIONS: CrossTenant = CrossTenant::new(
    "auth.role_activations",
    "The role activation schedule (one job per database) finds the activations of every tenant that ended or \
     waited too long for approval, then expires each one in the tenant it belongs to; rows of a tenant missing from \
     the registry are marked expired through the sweep.",
);

/// Rào quyền nằm ở database điều khiển, mỗi dòng mang khách BỊ rào (không phải khách đọc).
pub(crate) const GUARDRAILS: CrossTenant = CrossTenant::new(
    "auth.guardrails",
    "Guardrails live on the control database under the tenant they limit: applying the guardrails of a tenant's \
     ancestors, checking the ones a parent set for its children and carrying them to a split tenant read rows of \
     several tenants.",
);

/// Credential mang khách của nó: request chưa nêu khách (tên miền chính, không header) thì mở khách ghi trong credential.
pub(crate) const CREDENTIAL_TENANT: CrossTenant = CrossTenant::new(
    "auth.credential_tenant",
    "A sign-in credential names its tenant (access token, API key, refresh token, two-step sign-in token, token in \
     an email link, OAuth code or token, SCIM token): when the request does not name the tenant, the tenant is opened from \
     the credential, which is then checked in that tenant only.",
);

/// Khách nền tảng (của người vận hành): client OAuth của issuer, yêu cầu / lần cấp hỗ trợ, kiểm quản trị viên.
pub(crate) const PLATFORM: CrossTenant = CrossTenant::new(
    "auth.platform",
    "Records kept in the operator's platform tenant: the OAuth issuer's dynamically registered clients and pending \
     authorizations, support requests and grants, the `doctor` check that the platform has an administrator, and the \
     server-wide count of verification codes sent by SMS to one phone number.",
);

/// Người đang làm việc ở khách khác (uỷ quyền, hỗ trợ): tài khoản của họ nằm ở khách nhà.
pub(crate) const HOME_TENANT: CrossTenant = CrossTenant::new(
    "auth.home_tenant",
    "A person working in another tenant through a delegation or a support grant keeps their account in their home \
     tenant: their own account, sessions and the tenants they can enter are read there. A module that keeps data about \
     such a person asks whether they still have an account in any tenant: only the id is looked up, with the records \
     that an account was deleted in the home tenants and the platform. A record found to be out of date (the account is there again) \
     stops counting there.",
);

/// Uỷ quyền theo cây khách: khách cha trao role ở khách con.
pub(crate) const DELEGATION: CrossTenant = CrossTenant::new(
    "auth.delegation",
    "A parent tenant delegates roles in its child tenants: creating a delegation checks the unit in the child \
     tenant, entering a child reads the delegations its ancestors gave, and the list of tenants a person can enter \
     names the children.",
);

/// Nhân sự nền tảng vào khách bằng lần cấp có thời hạn.
pub(crate) const SUPPORT: CrossTenant = CrossTenant::new(
    "auth.support",
    "Platform staff enter a tenant only through a time-limited support grant kept in the platform tenant: granting, \
     using, revoking and expiring it read the target tenant's policy and record the audit event in the target \
     tenant.",
);

/// Sandbox gửi mail thật chỉ cho nhân sự của khách gốc.
pub(crate) const SANDBOX: CrossTenant = CrossTenant::new(
    "auth.sandbox",
    "A sandbox sends real mail only to staff of the tenant it was copied from: the delegations of the source tenant \
     are read to know who they are.",
);

/// Lệnh người vận hành gieo dữ liệu đo hiệu năng vào khách nêu theo tên.
pub(crate) const BENCH_SEED: CrossTenant = CrossTenant::new(
    "auth.bench_seed",
    "The operator's benchmark seed command fills the tenant it names by short name with test users.",
);

/// Mọi lý do, cho `Manifest::cross_tenant`.
pub(crate) fn all() -> [CrossTenant; 10] {
    [
        CLEANUP,
        ROLE_ACTIVATIONS,
        GUARDRAILS,
        CREDENTIAL_TENANT,
        PLATFORM,
        HOME_TENANT,
        DELEGATION,
        SUPPORT,
        SANDBOX,
        BENCH_SEED,
    ]
}

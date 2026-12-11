//! Permission của module `privacy`. Đều cho CẢ KHÁCH (bên kiểm soát dữ liệu là khách): service đòi grant ở nút gốc
//! (`require_at_root`), grant ở một nhánh không đủ — người phụ trách một chi nhánh không xem được yêu cầu hay sổ đồng
//! ý của mọi người. Chính chủ xem / rút đồng ý và gửi yêu cầu của mình không cần permission nào (chỉ cần đăng nhập).

use autoxide_kernel::access::{Permission, Risk};

pub(crate) const PURPOSES_MANAGE: Permission = Permission::new(
    "privacy.purposes.manage",
    "Declare the purposes personal data is processed for, and publish new versions of their notices.",
);

pub(crate) const CONSENTS_READ: Permission = Permission::new(
    "privacy.consents.read",
    "See whether each person consents to each purpose, and the history of their consents.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const CONSENTS_RECORD: Permission = Permission::new(
    "privacy.consents.record",
    "Record a consent or a withdrawal given on paper, by phone or another channel, on behalf of the person.",
);

pub(crate) const REQUESTS_READ: Permission = Permission::new(
    "privacy.requests.read",
    "See the requests data subjects made (see, correct, delete, restrict, object…) and their deadlines.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const REQUESTS_MANAGE: Permission = Permission::new(
    "privacy.requests.manage",
    "Record, handle, extend and close data subject requests.",
);

// Xuất TOÀN BỘ dữ liệu cá nhân của một người (mọi module) để trả lời yêu cầu "xem" / "cung cấp": tách khỏi
// `requests.manage`, mức `SensitiveData` (khách đánh dấu cần xác nhận lại thì đòi step-up; hỗ trợ chỉ-đọc không có).
pub(crate) const REQUESTS_EXPORT: Permission = Permission::new(
    "privacy.requests.export",
    "Export all the personal data the server keeps about the subject of an open `access` or `provide` request.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const BREACHES_READ: Permission =
    Permission::new("privacy.breaches.read", "See the register of personal data breaches.");

pub(crate) const BREACHES_MANAGE: Permission = Permission::new(
    "privacy.breaches.manage",
    "Record personal data breaches, update them and record the notifications sent.",
);

// Hồ sơ của bên kiểm soát nêu mục đích, loại dữ liệu, bên nhận, nước nhận, biện pháp bảo vệ — không có dữ liệu của
// từng người, nên không phải `SensitiveData`.
pub(crate) const DOSSIERS_READ: Permission = Permission::new(
    "privacy.dossiers.read",
    "See and export the processing register and the impact assessment dossiers of the tenant.",
);

pub(crate) const DOSSIERS_MANAGE: Permission = Permission::new(
    "privacy.dossiers.manage",
    "Draft, complete, revise the processing register and impact assessment dossiers, and record their filing.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        PURPOSES_MANAGE,
        CONSENTS_READ,
        CONSENTS_RECORD,
        REQUESTS_READ,
        REQUESTS_MANAGE,
        REQUESTS_EXPORT,
        BREACHES_READ,
        BREACHES_MANAGE,
        DOSSIERS_READ,
        DOSSIERS_MANAGE,
    ]
}

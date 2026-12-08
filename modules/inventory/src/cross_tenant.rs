//! Mọi lý do `inventory` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant`. Kernel từ chối lý do không có ở đây; mỗi khoá cũng nằm trong
//! `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch chạy một lần cho cả database: tìm lô quá hạn dùng của mọi khách, trừ từng lô trong khách sở hữu nó.
pub(crate) const EXPIRE_LOTS: CrossTenant = CrossTenant::new(
    "inventory.expire_lots",
    "Find the stock lots of every tenant past their expiry date, then write each one off in the tenant it \
     belongs to.",
);

/// Lịch chạy một lần cho cả database: tìm chỗ giữ hàng quá hạn của mọi khách, trả từng chỗ trong khách sở hữu nó.
pub(crate) const EXPIRE_RESERVATIONS: CrossTenant = CrossTenant::new(
    "inventory.expire_reservations",
    "Find the stock reservations of every tenant whose hold has run out, then release each one in the tenant it \
     belongs to.",
);

/// Link xác nhận / dừng báo có hàng lại trong thư mang khách của nó: request chưa nêu khách thì mở khách trong token.
pub(crate) const RESTOCK_LINK: CrossTenant = CrossTenant::new(
    "inventory.restock_link",
    "A link to confirm or stop a restock alert names its tenant: when the request does not name the tenant, the \
     tenant is opened from the link, which is then checked in that tenant only.",
);

/// Lệnh vận hành `autoxide task inventory.verify_levels`: kiểm khách người vận hành nêu tên (mặc định khách nền tảng).
pub(crate) const VERIFY_TASK: CrossTenant = CrossTenant::new(
    "inventory.verify_task",
    "The operator command `inventory.verify_levels` checks the stock levels of the tenant it names (by short \
     name), or of the platform tenant when it names none. It only reports.",
);

/// `autoxide doctor`: kiểm mẫu mức tồn của mọi khách.
pub(crate) const DOCTOR_LEVELS: CrossTenant = CrossTenant::new(
    "inventory.doctor_levels",
    "The `doctor` check compares a sample of the stock levels of every tenant with their movement ledger and \
     reservations. It only reports.",
);

/// Mọi lý do của module (khai trong `Manifest::cross_tenant`).
pub(crate) const ALL: [CrossTenant; 5] =
    [EXPIRE_LOTS, EXPIRE_RESERVATIONS, RESTOCK_LINK, VERIFY_TASK, DOCTOR_LEVELS];

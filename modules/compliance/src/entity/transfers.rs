//! Bản ghi của sổ bên xử lý và hồ sơ chuyển dữ liệu ra nước ngoài (G22 mục 5; tách khỏi `entity.rs` cho file ngắn).

pub(crate) mod processor {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Một bên xử lý đã thấy nhận dữ liệu của khách (bản chụp hằng ngày).
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_processors", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `<module>.<tên>`.
        pub key: String,
        pub name: String,
        pub service: String,
        /// JSON: loại dữ liệu.
        pub data: String,
        /// JSON: nhóm chủ thể.
        pub subjects: String,
        /// Nước module khai (không gồm khai báo của khách).
        pub country: Option<String>,
        /// Lần đầu thấy (mốc hạn nộp hồ sơ khi khách không khai lần chuyển đầu).
        pub first_seen_at: Timestamp,
        /// Lần đổi tên / nước / loại dữ liệu gần nhất (mốc cập nhật hồ sơ); bằng `first_seen_at` khi chưa đổi lần nào.
        pub changed_at: Timestamp,
        pub last_seen_at: Timestamp,
        /// Thôi thấy từ lúc này; thấy lại thì về `None`.
        pub removed_at: Option<Timestamp>,
        /// Module khai bên này chưa có trong lần chụp nào trước của khách (lần chụp đầu, hay module mới khai sau nâng
        /// cấp): lần chuyển đầu thật không biết.
        pub baseline: bool,
        /// Lần đầu bản chụp thấy bên này ra nước ngoài (theo nước và khai báo lúc đó); đặt một lần, không lùi.
        pub abroad_since: Option<Timestamp>,
        /// Bên đã thôi mà một khoá mới (cùng module, tên, nước) kế thừa: khoá đó.
        pub replaced_by: Option<String>,
    }
}

pub(crate) mod source {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;

    // Khoá chính ghép (`tenant_id`, `module`).
    /// Một module đã khai bên xử lý (kể cả khai rỗng) ở một lần chụp của khách.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_processor_sources", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub module: String,
        pub first_seen_at: Timestamp,
    }
}

pub(crate) mod declaration {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `key`): không cột nào mang `#[record(primary_key)]`.
    /// Khai báo của khách cho một bên xử lý.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_processor_declarations", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub key: String,
        /// Tên bên nhận module khai lúc khách khai: khác bây giờ thì khai báo hết hiệu lực.
        pub processor_name: String,
        /// Nước module khai lúc khách khai: khác bây giờ thì khai báo hết hiệu lực.
        pub module_country: Option<String>,
        /// Nước khách khai; thay nước module khai.
        pub country: Option<String>,
        /// Ngoại lệ của quy tắc `privacy.cross_border` khách nêu.
        pub exemption: Option<String>,
        /// Lần chuyển đầu khách khai: hạn nộp hồ sơ tính từ đây.
        pub first_transfer_at: Option<Timestamp>,
        pub note: Option<String>,
        pub updated_by: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod filing {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    /// Một lần khách ghi đã nộp hồ sơ (chỉ thêm).
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_transfer_filings", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `initial` (Mẫu 01a / 01b) hay `update` (Mẫu 03a / 03b).
        pub kind: String,
        pub submitted_at: Timestamp,
        /// Số tiếp nhận / mã hồ sơ của cơ quan, nếu có.
        pub reference: Option<String>,
        /// JSON: khoá các bên xử lý hồ sơ này nêu.
        pub processor_keys: String,
        pub note: Option<String>,
        pub recorded_by: Option<Uuid>,
        pub created_at: Timestamp,
    }
}

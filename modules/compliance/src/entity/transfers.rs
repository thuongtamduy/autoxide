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
        /// Lần đầu thấy (mốc hạn nộp hồ sơ).
        pub first_seen_at: Timestamp,
        /// Lần đổi tên / nước / loại dữ liệu gần nhất (mốc cập nhật hồ sơ).
        pub changed_at: Timestamp,
        pub last_seen_at: Timestamp,
        /// Thôi thấy từ lúc này; thấy lại thì về `None`.
        pub removed_at: Option<Timestamp>,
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
        /// Nước khách khai; thay nước module khai.
        pub country: Option<String>,
        /// Ngoại lệ của quy tắc `privacy.cross_border` khách nêu.
        pub exemption: Option<String>,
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

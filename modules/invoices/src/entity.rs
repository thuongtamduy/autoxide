//! Bảng của module `invoices` — mọi bảng là cấp khách hàng (`tenant_id`).

/// `impl TenantScoped` cho entity có cột `tenant_id`.
macro_rules! tenant_scoped {
    () => {
        impl autoxide_kernel::tenancy::TenantScoped for Entity {
            fn tenant_column() -> Self::Column {
                Column::TenantId
            }
        }
    };
}

pub(crate) mod series {
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_series")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub org_id: Uuid,
        pub kind: String,
        /// Ký hiệu, vd `1C26TAA`.
        pub symbol: String,
        pub year: i32,
        /// Nhà cung cấp hoá đơn điện tử; `None`: chứng từ nội bộ.
        pub einvoice_provider: Option<String>,
        /// `active` hay `inactive`.
        pub status: String,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

pub(crate) mod document {
    use autoxide_kernel::time::Date;
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_documents")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub org_id: Uuid,
        pub on_behalf_of_org_id: Option<Uuid>,
        pub kind: String,
        /// `adjustment` hay `replacement`.
        pub relation: Option<String>,
        pub related_document_id: Option<Uuid>,
        /// `increase` hay `decrease` (chứng từ điều chỉnh).
        pub direction: String,
        pub series_id: Option<Uuid>,
        pub number: Option<i64>,
        pub status: String,
        pub issue_date: Option<Date>,
        pub prices_include_tax: bool,
        pub currency: String,
        pub subtotal_minor: i64,
        pub tax_minor: i64,
        pub total_minor: i64,
        /// JSON `Buyer`.
        pub buyer: String,
        /// JSON ảnh chụp người bán.
        pub seller: String,
        /// JSON ảnh chụp thuế (`TaxQuote::snapshot`).
        pub tax_snapshot: String,
        pub provider_ref: Option<String>,
        pub provider_number: Option<i64>,
        pub authority_code: Option<String>,
        pub lookup_code: Option<String>,
        pub rejection_reason: Option<String>,
        pub retention_until: Option<Date>,
        pub source_module: String,
        pub source_id: Option<String>,
        pub reference: String,
        pub reference_fingerprint: String,
        pub issued_by: Option<Uuid>,
        pub issued_at: Option<Timestamp>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        /// Chứng từ ngoại tệ: ảnh chụp tỉ giá (1 `currency` = `exchange_rate` `base_currency`), chữ
        /// thập phân; không tính lại khi tỉ giá đổi.
        pub exchange_rate: Option<String>,
        /// Dòng tỉ giá của `ledger` đã dùng (chỉ giữ ID — không foreign key xuyên module).
        pub exchange_rate_id: Option<Uuid>,
        pub base_currency: Option<String>,
        pub base_total_minor: Option<i64>,
        /// Lúc ảnh chụp người mua cá nhân được ẩn danh (hết hạn lưu).
        pub buyer_purged_at: Option<Timestamp>,
        /// Bên lập (module nguồn) tự ghi sổ doanh thu: phát hành không ghi bút toán.
        pub booked_by_source: bool,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

pub(crate) mod line {
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_lines")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub document_id: Uuid,
        pub line_no: i32,
        pub kind: String,
        pub item_ref: Option<String>,
        pub description: String,
        pub unit: Option<String>,
        /// Chữ thập phân chuẩn hoá.
        pub quantity: String,
        pub unit_price_minor: i64,
        pub discount_minor: i64,
        pub net_minor: i64,
        pub tax_category: Option<String>,
        pub rate_percent: Option<String>,
        pub tax_minor: i64,
        pub total_minor: i64,
        /// Chế độ giá riêng của dòng; `None`: theo chứng từ (D-20261130-invoice-line-price-mode).
        pub tax_inclusive: Option<bool>,
        /// Thuế module nguồn đưa cho dòng (`fixed_tax`), cùng loại tiền với chứng từ.
        pub fixed_tax_minor: Option<i64>,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

pub(crate) mod mandate {
    use autoxide_kernel::time::Date;
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_mandates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        /// Bên uỷ nhiệm (người bán).
        pub principal_org_id: Uuid,
        /// Bên nhận uỷ nhiệm (vd sàn).
        pub agent_org_id: Uuid,
        /// JSON: loại chứng từ được lập thay.
        pub kinds: String,
        pub valid_from: Date,
        pub valid_to: Option<Date>,
        /// File văn bản uỷ nhiệm (module `files`).
        pub document_file_id: Option<Uuid>,
        /// `active` hay `revoked`.
        pub status: String,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub revoked_at: Option<Timestamp>,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

pub(crate) mod template {
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_templates")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        /// UUID nil: mẫu của cả khách.
        pub org_id: Uuid,
        pub kind: String,
        pub locale: String,
        /// Tăng mỗi lần sửa.
        pub version: i32,
        pub body: String,
        pub updated_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

pub(crate) mod export {
    use autoxide_kernel::time::Date;
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_exports")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub org_id: Uuid,
        /// `generic_journal`, `vn_double_entry` hay `generic_documents`.
        pub profile: String,
        /// `csv` hay `xlsx`.
        pub format: String,
        pub period_from: Date,
        pub period_to: Date,
        /// `pending`, `running`, `ready` hay `failed`.
        pub status: String,
        pub file_key: Option<String>,
        pub size: Option<i64>,
        pub row_count: Option<i64>,
        pub error: Option<String>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

pub(crate) mod archive {
    use autoxide_kernel::time::Date;
    use autoxide_kernel::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "invoices_archives")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        /// `ready` hay `failed`.
        pub status: String,
        /// `manual` hay `tenant_deleted`.
        pub reason: String,
        /// Tiền tố của các file ở nơi lưu chung (`archives/<khách>/<id>/`).
        pub storage_prefix: String,
        /// SHA-256 của `manifest.json`.
        pub manifest_sha256: Option<String>,
        /// JSON `[{"path", "sha256", "size"}]`.
        pub files: Option<String>,
        pub retain_until: Option<Date>,
        pub error: Option<String>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    impl ActiveModelBehavior for ActiveModel {}
    tenant_scoped!();
}

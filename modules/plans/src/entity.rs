//! Bản ghi (lớp `db` của kernel) của các bảng `plans_*` — mọi bảng ở mặt điều khiển (`control_plane_tables`). Bảng
//! không có `tenant_id` là record `scope = global` (handle `ControlPlane`); bảng có `tenant_id` là record
//! `scope = tenant`: việc của một khách qua `ControlPlane::tenant` (tự lọc khách); transaction có ghi event hay quét
//! nhiều khách qua `ControlPlane::sweep_all_tenants` với lý do khai trong `cross_tenant.rs` (không tự lọc khách — câu của một khách lọc `tenant_id = service::key(..)`). Câu trên
//! handle của một khách vẫn có thể lọc thêm `tenant_id` bằng `key`: thừa nhưng cố ý, để hàm dùng chung chạy đúng trên
//! cả hai loại handle.

/// Mọi bản ghi của module, khai cho kernel kiểm với schema thật lúc khởi động.
pub(crate) fn records() -> Vec<autoxide_kernel::db::RecordInfo> {
    use autoxide_kernel::db::RecordInfo;
    vec![
        RecordInfo::of::<plan::Model>(),
        RecordInfo::of::<plan_module::Model>(),
        RecordInfo::of::<plan_feature::Model>(),
        RecordInfo::of::<plan_limit::Model>(),
        RecordInfo::of::<price::Model>(),
        RecordInfo::of::<subscription::Model>(),
        RecordInfo::of::<addon::Model>(),
        RecordInfo::of::<grant::Model>(),
        RecordInfo::of::<settings::Model>(),
        RecordInfo::of::<usage::Model>(),
        RecordInfo::of::<reservation::Model>(),
        RecordInfo::of::<usage_record::Model>(),
        RecordInfo::of::<billing_period::Model>(),
        RecordInfo::of::<crate::billing_profile::entity::Model>(),
        RecordInfo::of::<crate::store::entity::product::Model>(),
        RecordInfo::of::<crate::store::entity::purchase::Model>(),
        RecordInfo::of::<crate::store::entity::notification::Model>(),
        RecordInfo::of::<crate::signup::entity::Model>(),
        RecordInfo::of::<crate::provisioning::entity::Model>(),
    ]
}

pub(crate) mod plan {
    use autoxide_kernel::db::Record;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_plan", scope = global)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub code: String,
        pub name: String,
        pub description: String,
        /// `base` hay `addon`.
        pub kind: String,
        /// `draft`, `active` hay `retired`.
        pub status: String,
        pub is_default: bool,
        pub trial_days: i32,
        pub grace_days: i32,
        pub suspend_days: i32,
        pub retention_days: i32,
        pub renewal_lead_days: i32,
        /// `shared` hay `dedicated` (vị trí dữ liệu khi cấp phát).
        pub placement: String,
        pub requires_kyc: bool,
        pub sample_data: bool,
        /// Khách tự đăng ký được gói này (`POST /plans/signups`).
        pub self_signup: bool,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod plan_module {
    use autoxide_kernel::db::Record;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_plan_module", scope = global)]
    pub struct Model {
        pub plan_id: Uuid,
        pub module: String,
    }
}

pub(crate) mod plan_feature {
    use autoxide_kernel::db::Record;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_plan_feature", scope = global)]
    pub struct Model {
        pub plan_id: Uuid,
        pub feature: String,
    }
}

pub(crate) mod plan_limit {
    use autoxide_kernel::db::Record;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_plan_limit", scope = global)]
    pub struct Model {
        pub plan_id: Uuid,
        pub limit_key: String,
        /// `None` = không giới hạn.
        pub max_value: Option<i64>,
    }
}

pub(crate) mod price {
    use autoxide_kernel::db::Record;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_price", scope = global)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub plan_id: Uuid,
        /// `recurring` hay `metered`.
        pub kind: String,
        /// `month` hay `year`.
        pub interval: String,
        pub interval_count: i32,
        pub amount_minor: i64,
        pub amount_currency: String,
        pub limit_key: Option<String>,
        pub included: i64,
        pub tax_category: Option<String>,
        pub active: bool,
        pub created_at: Timestamp,
    }
}

pub(crate) mod subscription {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_subscription", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub plan_id: Uuid,
        pub price_id: Option<Uuid>,
        /// `trialing`, `active`, `past_due`, `suspended`, `canceled`, `deleted`.
        pub status: String,
        pub current_period_start: Timestamp,
        pub current_period_end: Timestamp,
        pub trial_ends_at: Option<Timestamp>,
        pub grace_ends_at: Option<Timestamp>,
        pub suspended_at: Option<Timestamp>,
        pub canceled_at: Option<Timestamp>,
        pub delete_after: Option<Timestamp>,
        pub cancel_at_period_end: bool,
        pub scheduled_plan_id: Option<Uuid>,
        pub scheduled_price_id: Option<Uuid>,
        pub trial_used: bool,
        pub billing_email: Option<String>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod addon {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_subscription_addon", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub plan_id: Uuid,
        pub quantity: i32,
        pub created_at: Timestamp,
    }
}

pub(crate) mod grant {
    //! Bảng `plans_override`: ghi đè riêng một khách (`override` là từ khoá của Rust).
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_override", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `module`, `feature` hay `limit`.
        pub kind: String,
        pub key: String,
        pub enabled: Option<bool>,
        pub max_value: Option<i64>,
        pub reason: String,
        pub expires_at: Option<Timestamp>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
    }
}

pub(crate) mod settings {
    use autoxide_kernel::db::Record;
    use autoxide_kernel::time::Timestamp;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_settings", scope = global)]
    pub struct Model {
        /// Một dòng duy nhất, `id = 1` (khoá để nối đuôi các lượt đặt gói mặc định). Cột NOT NULL kiểu số nguyên;
        /// trường là `Option` vì derive `Record` coi trường `id` không `Option` là UUID (khoá phân trang).
        pub id: Option<i32>,
        pub updated_at: Option<Timestamp>,
    }
}

pub(crate) mod usage {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_usage", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub limit_key: String,
        pub period_start: String,
        pub used: i64,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod reservation {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_reservation", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub limit_key: String,
        pub reference: String,
        pub amount: i64,
        /// `held`, `confirmed` hay `released`.
        pub status: String,
        pub expires_at: Timestamp,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod usage_record {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_usage_record", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub limit_key: String,
        pub period_start: String,
        pub quantity: i64,
        pub reference: String,
        pub recorded_at: Timestamp,
    }
}

pub(crate) mod billing_period {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "plans_billing_period", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub subscription_id: Uuid,
        pub kind: String,
        pub plan_id: Uuid,
        pub price_id: Option<Uuid>,
        pub period_start: Timestamp,
        pub period_end: Timestamp,
        pub amount_minor: i64,
        pub amount_currency: String,
        pub reference: String,
        pub invoice_id: Option<Uuid>,
        pub invoice_number: Option<String>,
        pub status: String,
        pub due_at: Timestamp,
        pub paid_at: Option<Timestamp>,
        pub provider_reference: Option<String>,
        /// Lượt thu của `ledger` đã trả kỳ; `None`: trả tay hay trả trước khi có cột này.
        pub payment_id: Option<Uuid>,
        pub reminders: String,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

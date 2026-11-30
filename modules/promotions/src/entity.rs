//! Bảng `promotions_…` (lớp `db` của kernel, D-20261126-kernel-data-layer). Chỉ dùng trong module này. Bảng có
//! `tenant_id` là record `scope = tenant`: handle `tenant.db()` tự lọc theo khách; ba bảng dữ liệu luật là mặt điều
//! khiển (`scope = global`, đọc qua `ControlPlane`).

pub(crate) mod promotion {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_promotions", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub org_id: Uuid,
        pub kind: String,
        pub scope: String,
        pub trigger: String,
        pub status: String,
        pub currency: String,
        pub value_bp: Option<i32>,
        pub value_minor: Option<i64>,
        pub min_order_minor: Option<i64>,
        pub min_quantity: Option<i32>,
        pub max_discount_minor: Option<i64>,
        pub buy_quantity: Option<i32>,
        pub get_quantity: Option<i32>,
        pub reward_selection: Option<String>,
        pub reward_value_bp: Option<i32>,
        pub max_applications: Option<i32>,
        pub bundle_quantity: Option<i32>,
        pub bundle_price_minor: Option<i64>,
        pub max_add_on_quantity: Option<i32>,
        pub gift_quantity: Option<i32>,
        pub first_order_only: bool,
        pub starts_at: Timestamp,
        pub ends_at: Timestamp,
        pub priority: i32,
        pub exclusivity: String,
        pub combines_with: String,
        pub stop_after: bool,
        pub usage_limit: Option<i64>,
        pub usage_count: i64,
        pub per_customer_limit: Option<i64>,
        pub per_customer_period: String,
        pub daily_usage_limit: Option<i64>,
        pub budget_minor: Option<i64>,
        pub budget_used_minor: i64,
        pub return_usage_on_cancel: bool,
        pub gift_return_policy: String,
        pub program_kind: String,
        pub voucher_quota: Option<i64>,
        pub issued_count: i64,
        pub per_user_claim_limit: Option<i32>,
        pub voucher_valid_days: Option<i32>,
        pub claimable: bool,
        pub claim_requires_verified_phone: bool,
        pub public: bool,
        pub version: i32,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        pub activated_at: Option<Timestamp>,
    }
}

pub(crate) mod translation {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_translations", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub locale: String,
        pub title: String,
        pub terms: String,
    }
}

pub(crate) mod target {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_targets", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub target_type: String,
        pub target_id: Uuid,
        pub role: String,
    }
}

pub(crate) mod customer_group {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_customer_groups", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub group_id: Uuid,
    }
}

pub(crate) mod channel {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_channels", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub channel: String,
    }
}

pub(crate) mod condition {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_conditions", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub kind: String,
        pub operator: String,
        pub values: String,
    }
}

pub(crate) mod schedule {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_schedules", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub weekdays: i32,
        pub start_minute: i32,
        pub end_minute: i32,
    }
}

pub(crate) mod tier {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_tiers", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub threshold_kind: String,
        pub threshold: i64,
        pub value_bp: Option<i32>,
        pub value_minor: Option<i64>,
    }
}

pub(crate) mod gift_option {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_gift_options", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub variant_id: Uuid,
        pub stock_limit: Option<i64>,
        pub quantity_used: i64,
    }
}

pub(crate) mod code {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_codes", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub code: String,
        pub code_key: String,
        pub purpose: String,
        pub usage_limit: Option<i64>,
        pub usage_count: i64,
        pub created_at: Timestamp,
    }
}

pub(crate) mod voucher {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_vouchers", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub holder_user_id: Option<Uuid>,
        pub status: String,
        pub source: String,
        pub source_ref: String,
        pub valid_from: Timestamp,
        pub expires_at: Timestamp,
        pub issued_at: Timestamp,
        pub used_order_id: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod flash_item {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_flash_items", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub variant_id: Uuid,
        pub sale_price_minor: Option<i64>,
        pub value_bp: Option<i32>,
        pub quantity_limit: Option<i64>,
        pub quantity_used: i64,
        pub per_customer_quantity_limit: Option<i64>,
    }
}

pub(crate) mod funding {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_funding", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub payer_kind: String,
        pub payer_org_id: Option<Uuid>,
        pub share_bp: i32,
    }
}

pub(crate) mod participation {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_participations", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub seller_org_id: Uuid,
        pub status: String,
        /// JSON: danh sách `ParticipationItem`.
        pub items: String,
        pub reviewed_by: Option<Uuid>,
        pub reviewed_at: Option<Timestamp>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod customer_usage {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_customer_usage", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub subject: String,
        pub buyer_key: String,
        pub period_key: String,
        pub used: i64,
    }
}

pub(crate) mod daily_usage {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_daily_usage", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub day: String,
        pub used: i64,
    }
}

pub(crate) mod redemption {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_redemptions", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub order_id: Uuid,
        pub org_id: Uuid,
        pub buyer_id: Option<Uuid>,
        pub status: String,
        pub fingerprint: String,
        pub request_fingerprint: String,
        pub evaluation: String,
        pub total_discount_minor: i64,
        pub order_value_minor: i64,
        pub currency: String,
        pub day: String,
        pub expires_at: Option<Timestamp>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod hold {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_redemption_holds", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub redemption_id: Uuid,
        pub counter: String,
        pub counter_id: String,
        pub quantity: i64,
    }
}

pub(crate) mod stats {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_stats_daily", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub day: String,
        pub redemptions: i64,
        pub discount_minor: i64,
        pub order_value_minor: i64,
        pub platform_funded_minor: i64,
        pub seller_funded_minor: i64,
    }
}

pub(crate) mod version {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_versions", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub version: i32,
        pub action: String,
        pub snapshot: String,
        pub changed_by: Option<Uuid>,
        pub changed_at: Timestamp,
    }
}

pub(crate) mod notice {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_notices", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub authority_code: String,
        pub status: String,
        pub reference: Option<String>,
        pub submitted_at: Option<Timestamp>,
        pub submitted_by: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

pub(crate) mod reminder {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_reminders", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub promotion_id: Uuid,
        pub user_id: Uuid,
        pub channel: String,
        pub consent_id: Option<Uuid>,
        pub remind_at: Timestamp,
        pub sent_at: Option<Timestamp>,
        pub created_at: Timestamp,
    }
}

pub(crate) mod legal_pack {
    use autoxide_kernel::db::Record;
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_legal_packs", scope = global)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub code: String,
        pub version: i64,
        pub checked_on: String,
        pub source_note: String,
        pub content_sha256: String,
        pub imported_at: Timestamp,
    }
}

pub(crate) mod legal_limit {
    use autoxide_kernel::db::Record;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_legal_limits", scope = global)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub jurisdiction: String,
        pub promotion_kind: String,
        pub program_kind: String,
        pub max_bp: i32,
        pub max_days_per_program: Option<i32>,
        pub max_days_per_year: Option<i32>,
        pub effective_from: String,
        pub effective_to: Option<String>,
        pub legal_basis: String,
        pub source_url: String,
        pub note: String,
        pub pack_version: i64,
    }
}

pub(crate) mod notice_rule {
    use autoxide_kernel::db::Record;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_notice_rules", scope = global)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub jurisdiction: String,
        pub promotion_kind: String,
        pub notice_required: bool,
        pub days_before: i32,
        pub authority: String,
        pub effective_from: String,
        pub effective_to: Option<String>,
        pub legal_basis: String,
        pub note: String,
        pub pack_version: i64,
    }
}

pub(crate) mod revision {
    use autoxide_kernel::db::{Record, TenantKey};

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "promotions_revisions", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub revision: i64,
    }
}

//! The experimental tier of the kernel: parts whose shape is not settled yet. They are
//! compiled into every build, but only reachable from outside the kernel with the cargo feature `unstable`
//! (off by default):
//!
//! ```toml
//! autoxide-kernel = { version = "…", features = ["unstable"] }
//! ```
//!
//! What lives here may change in a minor release (recorded in the changelog); it is not covered by
//! `cargo semver-checks`, which runs with the default features. Moving an item to the stable tier is a new decision:
//! the stable path is added and the `unstable::` path stays as a deprecated alias for one minor release.
//!
//! A module that uses these parts turns the `unstable` feature on (`cargo xtask check`, rule `unstable-feature`).

// Mô-đun gốc vẫn nằm ở nhóm riêng của nó (`contracts/`, `data/`, `ops/`); ở đây chỉ mở đường công khai. Trong kernel
// vẫn viết `crate::blocks::…` như cũ (lib.rs giữ `pub(crate) use`), nên bật hay tắt feature không đổi code bên trong.

// Hợp đồng của bộ nối nhà cung cấp.
pub use crate::contracts::{einvoice, payment, provider, push, sms, voice, zns};
// Hợp đồng giữa module với module và dịch vụ dùng chung chưa chốt hình dạng (cụm F của G18).
pub use crate::contracts::{accounts, identity, mail, resource, storage};
pub use crate::data::{numbering, reference, search, upload};
pub use crate::ops::{doctor, task};
pub use crate::security::{antispam, entitlement, idempotency, ip_hash, net, throttle, tokens};
pub use crate::values::{csv, decimal, email, phone, public_url, slug, template};
// Tính năng chưa chín.
pub use crate::contracts::{analytics, blocks, moderation, report, store};
pub use crate::data::sync;
pub use crate::ops::{
    automation, bulk, connections, custom_fields, find, list_exports, reasons, resolve, suggest,
    summary, tags, texts, usages, work,
};

/// Approval requests a module raises itself (step 54): activating an eligible role, a command that needs two people.
/// The module records one with [`approvals::raise`] in its write transaction and acts on the event
/// `kernel.approval_decided` ([`approvals::ApprovalDecided`]) of its own `kind`.
pub mod approvals {
    pub use crate::ops::approvals::{
        ApprovalDecided, NamedApprovals, NewApproval, SecondPerson, SecondPersonCheck, decider,
        raise, second_person, waiting, withdraw,
    };
}

/// The experimental part of the database layer: hand-written SQL ([`db::SqlQueries::sql`]) for the few queries the
/// builder cannot express, the rows it reads, and the error code of a read stopped at its time limit. The query
/// builder itself stays in [`crate::db`].
pub mod db {
    pub use crate::data::db::bounded::{QUERY_TIMEOUT, is_query_timeout};
    pub use crate::data::db::sql::{Sql, SqlQueries};
    pub use crate::data::db::value::FromRow;
}

/// The experimental part of migrations: running every module's migrations ([`migration::Migrator`], used by module
/// tests to migrate a test database) and its errors. Declaring migrations stays in [`crate::migration`].
pub mod migration {
    pub use crate::data::migration::migrator::{
        DatabaseNewer, MigrationError, MigrationState, Migrator,
    };
}

/// The experimental part of events: the catalog of every kind of event in the program, the dispatcher that delivers
/// them, and the live stream hub (SSE) — the binary runs the last two.
pub mod event {
    pub use crate::event::catalog::EventCatalog;
    pub use crate::event::dispatcher::{Dispatcher, MAX_ATTEMPTS};
    pub use crate::event::signals::SignalTopics;
    pub use crate::event::stream::StreamHub;
}

/// The experimental part of the job queue: the worker that runs jobs (module tests drive it), the jobs it lists, the
/// record of a long run (`runs::track`) and the queue backlog the binary reports.
pub mod job {
    /// How many jobs wait, per module, and how busy the database pools are.
    pub mod backlog {
        pub use crate::job::backlog::*;
    }

    pub use crate::job::queue::JobRecord;

    /// Recording a long run of a job (an export, a rebuild) so a caller can follow it.
    pub mod runs {
        pub use crate::job::runs::*;
    }
    pub use crate::job::worker::Worker;
}

/// The experimental part of configuration: the kernel's own configuration ([`config::Config`]), the source of raw
/// values, the errors of a whole pass, and the value types of some kernel variables. The stable part (declaring and
/// reading a module's own variables) stays in [`crate::config`]. Reading the kernel configuration and the database
/// variables, loading the process environment and looking a variable up by any name (`Config::read`,
/// `DatabaseConfig::read`, `DatabaseUrl::expose`, `ConfigSource::load` / `get`) also need the feature `host`: only the
/// binary and the test kit do that.
pub mod config {
    pub use crate::config::database::{DatabaseConfig, DatabaseUrl};
    pub use crate::config::http::ip_range::IpRange;
    pub use crate::config::http::{CorsOrigins, HttpConfig, RateLimitStore};
    pub use crate::config::kernel::Config;
    pub use crate::config::reader::{ConfigError, ConfigErrors, Origin, SettingValue};
    pub use crate::config::source::ConfigSource;
}

/// The experimental part of the module contract: the registry of modules (to start a set of modules in a test or a
/// tool), the sections a module adds to the client configuration, and the UI navigation a module declares.
pub mod module {
    pub use crate::module::registry::Modules;
    pub use crate::ops::client_config::{ClientSection, TenantClientSection};

    /// Sub-area groups and menu items a module declares for the UI ([`Manifest::navigation`](crate::module::Manifest)).
    pub mod navigation {
        pub use crate::module::navigation::{
            MobileHint, MobilePlacement, NavGroup, NavItem, Navigation, Space,
        };
    }
}

/// The experimental part of the HTTP layer: assembling the whole app (the test kit and the binary use it), answers
/// whose shape another standard fixes, cache and download headers, uploads, raw bodies, webhooks a module documents.
/// The stable part (declaring routes, input and output types) stays in [`crate::http`].
pub mod http {
    pub use crate::http::app::{API_PREFIX, Api, AppRouter, build};
    pub use crate::http::body_limit::BodyLimit;
    pub use crate::http::detached::DetachedTasks;
    pub use crate::http::disposition::content_disposition;
    pub use crate::http::extras::Extras;
    pub use crate::http::json_schema::JsonSchema;
    pub use crate::http::llms::LLMS_PATH;
    pub use crate::http::mcp::MCP_PATH;
    pub use crate::http::openapi::lint;
    pub use crate::http::output::{NoStore, PublicCache, Replayed};
    pub use crate::http::raw_body::RawBody;
    pub use crate::http::reply::Reply;
    pub use crate::http::security_headers::{API_CSP, DOCS_CSP};
    pub use crate::http::upload::{StreamedDownload, Upload, UploadFailure};
    pub use crate::http::webhook::Webhook;
}

/// The experimental part of access control: the permission catalog and dual control, the authenticator a sign-in
/// module publishes, OAuth access, step-up, sharing records, verifying who may post content. Checking permissions
/// ([`crate::access::Principal`], [`crate::access::Permission`]) stays in [`crate::access`].
pub mod access {
    pub use crate::ops::shares::{KeyShares, Shares};
    pub use crate::security::access::authenticator::Authenticator;
    pub use crate::security::access::catalog::{
        DualControl, PermissionCatalog, PermissionConflict,
    };
    pub use crate::security::access::oauth::{
        AuthorizationServer, Credential, OAuthAccess, canonical_resource, scope_allows,
    };
    pub use crate::security::access::posting::{PostingVerification, PostingVerifier};
    pub use crate::security::access::share::{ShareKind, ShareRelation, ShareSubject, ShareTarget};
    pub use crate::security::access::step_up::{ACR_MULTI_FACTOR, ACR_SINGLE_FACTOR, StepUp};
}

/// The experimental part of MCP: tools that run in the background (MCP tasks), deprecated tools, the media type of
/// schema resources. Declaring tools, prompts and resources stays in [`crate::mcp`].
pub mod mcp {
    pub use crate::mcp::background::Background;
    pub use crate::mcp::deprecation::ToolDeprecation;
    pub use crate::mcp::resources::SCHEMA_MIME;
}

/// The experimental part of multi-tenancy: tenant administration, statuses and placements, the database registry,
/// moving / splitting / merging tenants, sandboxes, distribution to child tenants, custom domains, sites, link
/// tokens, organization-tree settings, and checking a return address against the tenant's domains. The stable part
/// stays in [`crate::tenancy`].
pub mod tenancy {
    pub use crate::data::tenancy::admin::view::{
        NewTenant, Placement, Tenant, TenantChanges, TenantFilter,
    };
    pub use crate::data::tenancy::admin::{TenantAdmin, require_platform};
    pub use crate::data::tenancy::config::TenancyConfig;
    pub use crate::data::tenancy::directory::{DatabaseSweep, TenantDirectory};
    pub use crate::data::tenancy::domains::{
        CHALLENGE_PREFIX, CHALLENGE_VALUE_PREFIX, DOMAINS_MANAGE, DnsTxtLookup, DomainRecord,
        TenantDomain, TenantDomains, normalize_domain,
    };
    pub use crate::data::tenancy::erasure::BeforeTenantErased;
    pub use crate::data::tenancy::exports::TenantExports;
    pub use crate::data::tenancy::link_token::{
        OptionalTenant, link_token, resolve_link_token, split_link_token,
    };
    pub use crate::data::tenancy::moves::{
        TENANTS_MOVE, TenantMove, TenantMoveBlocker, TenantMovePlan, TenantMoves,
    };
    pub use crate::data::tenancy::org_settings::{OrgSetting, OrgSettingCatalog};
    pub use crate::data::tenancy::org_tree::{OrgNodes, nearest, root_immutable};
    pub use crate::data::tenancy::registry::{
        ChildTenant, DatabaseRegistry, FileStore, PLACEMENT_URL,
    };
    pub use crate::data::tenancy::relocate::{
        Merge, RelocateTable, Relocation, RelocationBlocker, RelocationConflict, RelocationContext,
        RelocationInput, RelocationKind, RelocationPlan, RelocationSwitch, RelocationTable,
        RelocationWarning, SealedColumn, Split, StrayUnit, SwitchHook, TablePolicy, TableReport,
        TenantRelocation, TenantRelocations,
    };
    pub use crate::data::tenancy::request::{SignedInTenant, TenantHint};
    pub use crate::data::tenancy::residency::{Residency, parse_country};
    pub use crate::data::tenancy::return_url::{
        ReturnUrlProblem, check_return_url, invalid_return_origins,
    };
    pub use crate::data::tenancy::sample::SampleData;
    pub use crate::data::tenancy::sandbox::{
        NewSandbox, SANDBOXES_LIMIT, SANDBOXES_MANAGE, SANDBOXES_READ, Sandbox, TenantKind,
        TenantSandboxes,
    };
    pub use crate::data::tenancy::settings::links::SiteLinks;
    pub use crate::data::tenancy::settings::system::{
        OrgSettingStore, SettingRule, SettingSystem, SettingsView, StoredOrgSetting,
    };
    pub use crate::data::tenancy::settings::{
        BUSINESS_MODEL, CONNECTION_GROUP, StaleReport, StaleSetting, StaleTenantSettings,
    };
    pub use crate::data::tenancy::site::{SITE_PARAM, Site, SiteQuery, site_not_found};
    pub use crate::data::tenancy::status::{
        DEFAULT_TENANT, MAIN_PLACEMENT, NO_TENANT, PlacementId, PlacementKind, TenancyMode,
        TenantStatus, ensure_serving,
    };

    /// Errors of multi-tenancy that a module or a test raises or compares with.
    pub mod errors {
        pub use crate::data::tenancy::errors::{tenant_domain_dns_failed, tenant_slug_taken};
    }

    /// Copying a tenant's data into a sandbox and promoting it back.
    pub mod sandbox {
        pub use crate::data::tenancy::sandbox::*;
    }

    /// Distributing shared records from a parent tenant to its child tenants.
    pub mod distribution {
        pub use crate::data::tenancy::distribution::*;
    }
}

/// Keys for data at rest: the key provider contract (KMS / Vault connectors) and the data keys of each tenant.
pub mod security {
    pub use crate::security::keys::{
        ACTIVE_TTL, AuditAnchor, Checkpoint, DataKey, DataKeys, DataKeysOn, KeyCheck, KeyCount,
        KeyKind, KeyProvider, LocalKeyProvider, TenantKeyState, WrapKey,
    };
}

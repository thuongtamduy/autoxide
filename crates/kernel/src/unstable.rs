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
//! the stable path is added and, from `1.x` on, the `unstable::` path stays as a deprecated alias for one minor release.
//!
//! A module that uses these parts turns the `unstable` feature on (`cargo xtask check`, rule `unstable-feature`).

// Mô-đun gốc vẫn nằm ở nhóm riêng của nó (`contracts/`, `data/`, `ops/`); ở đây chỉ mở đường công khai. Trong kernel
// vẫn viết `crate::blocks::…` như cũ (lib.rs giữ `pub(crate) use`), nên bật hay tắt feature không đổi code bên trong.

// Hợp đồng của bộ nối nhà cung cấp.
pub use crate::contracts::{provider, push, sms};
// Hợp đồng giữa module với module và dịch vụ dùng chung chưa chốt hình dạng.
pub use crate::contracts::{accounts, content, resource, storage};
pub use crate::ops::{doctor, task};
pub use crate::security::{entitlement, idempotency, ip_hash, net, tls, tokens};
pub use crate::values::{email, phone, template};
// Tính năng chưa chín.
pub use crate::data::sync;
pub use crate::ops::{connections, work};

/// The registries of personal data the kernel fills at start: every module's export part
/// ([`privacy::PersonalDataExport`], gathered by the account-management module; its part about people without an
/// account, [`privacy::SubjectDataRegistry`], by the privacy module) and every module's retention periods
/// ([`privacy::RetentionCatalog`], read by the privacy module). Modules declare their part through the stable
/// `crate::privacy` (`PersonalData`, `SubjectData`, `RetentionPolicy`).
pub mod privacy {
    pub use crate::contracts::privacy::registries::{
        PeopleFound, PersonalDataExport, RetentionCatalog, SubjectDataRegistry,
    };
}

/// The experimental part of the spam protection: building a [`SpamGuard`](crate::antispam::SpamGuard) by hand (its
/// configuration, `SpamGuard::issue`), replacing its challenge or adding a content classifier, and a hash to detect
/// duplicate content. Protecting a public form stays in [`crate::antispam`].
pub mod antispam {
    pub use crate::security::antispam::config::{AntispamConfig, ChallengeKind, FailMode};
    pub use crate::security::antispam::verifier::{
        ChallengeOutcome, ChallengeVerifier, Classification, ContentClassifier, IssuedToken,
        content_hash,
    };
}

/// For checks of a database schema (the test kit's): which tables and indexes are the text index of
/// [`crate::search::create_text_index`]. Searching stays in [`crate::search`].
pub mod search {
    /// Whether the table `name` belongs to the text index of `table.column` (SQLite: the FTS5 table
    /// `<table>_<column>_text` and its shadow tables, exact names; Postgres builds an index, no table). Such a table is
    /// derived data, not tenant data: it has no `tenant_id` and no rows of its own, is kept in step with the source
    /// table by triggers, and every search reads it only joined back to the source table by `rowid`, under the caller's
    /// tenant condition. Schema checks skip it, provided `table` really has `column`.
    pub fn is_text_index_table(name: &str, table: &str, column: &str) -> bool {
        crate::search::is_text_index_table(name, table, column)
    }

    /// Whether `index` on `table`, over `columns`, is a text index (Postgres: the GIN trigram index
    /// `<table>_<column>_text` over exactly that one column of its source table). It indexes a text column, not the
    /// tenant: every search through it keeps the caller's tenant condition on the same table. Schema checks skip it for
    /// that reason.
    pub fn is_text_index(table: &str, index: &str, columns: &[String]) -> bool {
        crate::search::is_text_index(table, index, columns)
    }
}

/// The experimental part of [`crate::throttle`]: the result of `Throttle::take` (several hits at once). With the
/// feature on, `Throttle` also has `check`, `record` and `purge`.
pub mod throttle {
    pub use crate::security::throttle::take::Taken;
}

/// Trace context on outgoing calls: [`telemetry::propagate`] adds the current span's `traceparent` to a `reqwest`
/// request (a connector calling another service).
pub mod telemetry {
    pub use crate::ops::telemetry::propagate;
}

/// What the GraphQL endpoint is built from ([`graphql::GraphqlSetup`]): the binary passes it from the module registry
/// to the HTTP app. Declaring relations stays in [`crate::graphql`].
pub mod graphql {
    pub use crate::graphql::setup::GraphqlSetup;
}

/// Answers whose status is chosen at run time ([`response::WithStatus`]), and the `type` URI of an error code
/// ([`response::problem_type`]). The fixed-status answers stay in [`crate::response`].
pub mod response {
    pub use crate::response::with_status::WithStatus;

    /// The `type` URI of a problem with `code`: the row of the code in the error catalog
    /// (`…/docs/error-codes.md#<code>`).
    pub fn problem_type(code: &str) -> String {
        crate::response::problem_type(code)
    }
}

/// Feature flags: a module declares a [`flags::Flag`] in `Manifest::flags` and asks [`flags::FeatureFlags`] (from
/// `context.kernel()` in `start`) whether it is on for a caller — a tenant override, then a percentage rollout by user,
/// then the default. An experiment, not a plan feature ([`entitlement`]).
pub mod flags {
    pub use crate::ops::flags::{FeatureFlags, Flag, FlagSubject};
}

/// Where a bulk import reads a file a user already uploaded (`file_id`): the contract between the kernel and the one
/// module that keeps uploads (`files`). Offering an importer is stable, in [`crate::imports`].
pub mod imports {
    pub use crate::ops::imports::{UploadedFile, UploadedFiles};
}

/// CSV lines safe to open in a spreadsheet ([`csv::line`]), for a file [`crate::exports`] cannot make: one built in the
/// answer to a request, e.g. the audit log's. A module with rows to export declares an exporter instead.
pub mod csv {
    pub use crate::ops::imports::csv::line;
}

/// The experimental part of time: a clock moved by hand, which [`crate::time::Timestamp::now`] reads in work run
/// under it. Module tests use `autoxide_testkit::TestDatabase::clock`.
pub mod time {
    pub use crate::values::time::clock::Clock;
}

/// Approval requests a module raises itself, e.g. activating an eligible role.
/// The module records one with [`approvals::raise`] in its write transaction and acts on the event
/// `kernel.approval_decided` ([`approvals::ApprovalDecided`]) of its own `kind`.
pub mod pagination {
    /// The `next_cursor` of a page of a list sorted by ID, going `order`: a module that builds a page by hand
    /// (merging several reads) gives the client a cursor that remembers its order.
    pub fn id_cursor(id: uuid::Uuid, order: crate::pagination::Order) -> String {
        crate::pagination::id_cursor(id, order)
    }

    /// Cursor of a list ordered by something that is not one column (an aggregate of a `GROUP BY`): the module builds
    /// a text `key` from the last item, ordered like the list; the next page starts after it
    /// (`PageRequest::text_key_after`, also experimental). `column` names the ordering: a cursor of another name is
    /// refused.
    pub fn text_key_cursor(column: &str, key: &str, order: crate::pagination::Order) -> String {
        crate::pagination::text_key_cursor(column, key, order)
    }
}

pub mod approvals {
    pub use crate::ops::approvals::{ApprovalDecided, NewApproval, decider, raise, withdraw};
}

/// The experimental part of the database layer: hand-written SQL ([`db::SqlQueries::sql`]) for the few queries the
/// builder cannot express, the rows it reads, the error code of a read stopped at its time limit, and whether an
/// error is a transient conflict. The query builder itself stays in [`crate::db`].
pub mod db {
    pub use crate::data::db::bounded::{QUERY_TIMEOUT, is_query_timeout};

    pub use crate::data::db::sql::{Sql, SqlQueries};
    pub use crate::data::db::value::FromRow;

    /// Whether `error` is a transient conflict where rerunning the transaction may succeed (Postgres serialization
    /// failure or deadlock, SQLite busy). Walks the cause chain looking for the database's error.
    pub fn is_transient(error: &(dyn std::error::Error + 'static)) -> bool {
        crate::database::is_transient(error)
    }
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
    pub use crate::event::catalog::{EventCatalog, PayloadReaders};
    pub use crate::event::deliveries::{finished_everywhere, unfinished_about};
    pub use crate::event::dispatcher::{Dispatcher, MAX_ATTEMPTS};
    pub use crate::event::stream::StreamHub;
}

/// The experimental part of the job queue: the worker that runs jobs (module tests drive it), the jobs it lists, the
/// record of a long run (`runs::track`), the queue backlog the binary reports, and [`job::Deferred`] for a runner
/// that waits for a limit.
pub mod job {
    /// A runner puts its job off without counting the run (a rate limit it must wait for).
    pub use crate::job::defer::{Deferred, MAX_DEFER};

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
    pub use crate::module::dormant::installed;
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
/// whose shape another standard fixes, download headers, uploads, raw bodies, webhooks a module documents.
/// The stable part (declaring routes, input and output types, cache headers) stays in [`crate::http`].
pub mod http {
    pub use crate::http::app::{API_PREFIX, Api, AppRouter, build};
    pub use crate::http::detached::DetachedTasks;
    pub use crate::http::disposition::content_disposition;
    pub use crate::http::extras::Extras;
    pub use crate::http::json_schema::JsonSchema;
    pub use crate::http::llms::LLMS_PATH;
    pub use crate::http::mcp::MCP_PATH;
    pub use crate::http::openapi::lint;
    pub use crate::http::output::Replayed;
    pub use crate::http::raw_body::RawBody;
    pub use crate::http::reply::Reply;
    pub use crate::http::security_headers::{API_CSP, DOCS_CSP};
    pub use crate::http::upload::{Upload, UploadFailure};
    pub use crate::http::webhook::Webhook;
}

/// The experimental part of access control: the permission catalog, the authenticator a sign-in
/// module publishes, who holds a permission at a unit, OAuth access, step-up, sharing records. Checking permissions
/// ([`crate::access::Principal`], [`crate::access::Permission`]) stays in [`crate::access`].
pub mod access {
    pub use crate::ops::shares::{KeyShares, Shares};
    pub use crate::security::access::authenticator::Authenticator;
    pub use crate::security::access::behind::BEYOND_CALLER;
    pub use crate::security::access::catalog::{PermissionCatalog, PermissionConflict};
    pub use crate::security::access::holders::{
        Holder, HolderKind, HolderQuery, MemberQuery, PermissionHolders, Reach, ReachQuery,
    };
    pub use crate::security::access::oauth::{
        AuthorizationServer, Credential, OAuthAccess, canonical_resource, scope_allows,
    };
    pub use crate::security::access::share::{
        RecordAccess, ShareKind, ShareRelation, ShareSubject, ShareTarget,
    };
    pub use crate::security::access::step_up::{
        ACR_MULTI_FACTOR, ACR_SINGLE_FACTOR, CommandApproval, StepUp,
    };
}

/// The experimental part of MCP: tools that run in the background (MCP tasks), deprecated tools, the media type of
/// schema resources. Declaring tools, prompts and resources stays in [`crate::mcp`].
pub mod mcp {
    pub use crate::mcp::background::Background;
    pub use crate::mcp::deprecation::ToolDeprecation;
    pub use crate::mcp::resources::SCHEMA_MIME;
}

/// The experimental part of multi-tenancy: tenant administration, statuses and placements, the database registry,
/// moving / splitting / merging tenants, sandboxes, custom domains and organization-tree
/// settings. The stable part stays in [`crate::tenancy`].
pub mod tenancy {
    pub use crate::data::tenancy::admin::view::{
        NewTenant, Placement, Tenant, TenantChanges, TenantFilter,
    };
    pub use crate::data::tenancy::admin::{TenantAdmin, require_platform};
    pub use crate::data::tenancy::config::{TenancyConfig, WorkerPlacements};
    pub use crate::data::tenancy::country::parse_country;
    pub use crate::data::tenancy::directory::DatabaseSweep;
    pub use crate::data::tenancy::domains::{
        CHALLENGE_PREFIX, CHALLENGE_VALUE_PREFIX, DOMAINS_MANAGE, DnsTxtLookup, DomainRecord,
        TenantDomain, TenantDomains, normalize_domain,
    };
    pub use crate::data::tenancy::erasure::BeforeTenantErased;
    pub use crate::data::tenancy::exports::TenantExports;
    pub use crate::data::tenancy::moves::{
        TENANTS_MOVE, TenantMove, TenantMoveBlocker, TenantMovePlan, TenantMoves,
    };
    pub use crate::data::tenancy::org_settings::{
        OrgSetting, OrgSettingCatalog, OrgSettingConvert,
    };
    pub use crate::data::tenancy::org_tree::{OrgNodes, nearest, root_immutable};
    pub use crate::data::tenancy::registry::homes::TenantHomes;
    pub use crate::data::tenancy::registry::{
        ChildTenant, DatabaseRegistry, FileStore, PLACEMENT_URL,
    };
    pub use crate::data::tenancy::relocate::TenantSources;
    pub use crate::data::tenancy::relocate::{
        MergeRemap, Narrowed, NarrowedValue, OnMerge, RelocateTable, RelocationBlocker,
        RelocationCheck, RelocationConflict, RelocationContext, RelocationInput, RelocationKind,
        RelocationPlan, RelocationSwitch, RelocationTable, RelocationTx, RelocationWarning,
        SealedColumn, StrayUnit, SwitchHook, TablePolicy, TableReport, TenantRelocation,
        TenantRelocations,
    };
    pub use crate::data::tenancy::request::{SignedInTenant, TenantHint};
    pub use crate::data::tenancy::sandbox::{
        NewSandbox, SANDBOXES_LIMIT, SANDBOXES_MANAGE, SANDBOXES_READ, Sandbox, TenantKind,
        TenantSandboxes,
    };
    pub use crate::data::tenancy::settings::system::{
        OrgSettingStore, SettingRule, SettingSystem, SettingsView, StoredOrgSetting,
    };
    pub use crate::data::tenancy::settings::{
        CONNECTION_GROUP, StaleReport, StaleSetting, StaleTenantSettings,
    };
    pub use crate::data::tenancy::status::{
        DEFAULT_TENANT, MAIN_PLACEMENT, NO_TENANT, PlacementId, PlacementKind, TenancyMode,
        TenantStatus, ensure_serving,
    };

    /// Errors of multi-tenancy that a module or a test raises or compares with.
    pub mod errors {
        pub use crate::data::tenancy::errors::{tenant_domain_dns_failed, tenant_slug_taken};
    }

    /// Copying a tenant's configuration into a sandbox.
    pub mod sandbox {
        pub use crate::data::tenancy::sandbox::*;
    }
}

/// The precondition of a command that creates a record the first time and replaces it afterwards (`If-Match` or
/// `If-None-Match: *`; commands that only change an existing record use [`crate::version::IfMatch`]).
pub mod version {
    pub use crate::data::precondition::Precondition;
}

/// Keys for data at rest: the key provider contract (KMS / Vault connectors) and the data keys of each tenant.
pub mod security {
    pub use crate::security::keys::{
        ACTIVE_TTL, AuditAnchor, Checkpoint, DataKey, DataKeys, DataKeysOn, KeyCheck, KeyCount,
        KeyKind, KeyProvider, KeyVersion, LocalKeyProvider, TenantKeyState, WrapKey,
    };
    pub use crate::security::secret::reseal::{KeyUses, ResealReport};
}

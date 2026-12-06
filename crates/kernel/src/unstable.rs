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
pub use crate::contracts::{accounts, ai, identity, mail, resource, storage};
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

/// The experimental part of the HTTP layer: answers whose shape another standard fixes.
pub mod http {
    pub use crate::http::reply::Reply;
}

/// The experimental part of multi-tenancy: sandboxes, distribution to child tenants, moving a tenant, custom domains,
/// sites, link tokens, and checking a return address against the tenant's domains. The stable part stays in
/// [`crate::tenancy`] (including `TenantKind` and `TenantTableRows`, which stable items use).
pub mod tenancy {
    pub use crate::data::tenancy::domains::{
        CHALLENGE_PREFIX, CHALLENGE_VALUE_PREFIX, DOMAINS_MANAGE, DnsTxtLookup, DomainRecord,
        TenantDomain, TenantDomains, normalize_domain,
    };
    pub use crate::data::tenancy::link_token::{
        OptionalTenant, link_token, resolve_link_token, split_link_token,
    };
    pub use crate::data::tenancy::moves::{
        TENANTS_MOVE, TenantMove, TenantMoveBlocker, TenantMovePlan, TenantMoves,
    };
    pub use crate::data::tenancy::return_url::check_return_url;
    pub use crate::data::tenancy::sandbox::{
        NewSandbox, SANDBOXES_LIMIT, SANDBOXES_MANAGE, SANDBOXES_READ, Sandbox, TenantSandboxes,
    };
    pub use crate::data::tenancy::site::{SITE_PARAM, Site, SiteQuery, site_not_found};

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

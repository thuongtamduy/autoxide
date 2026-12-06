//! Bảng đổi đường dẫn từ hợp đồng 0.21 sang 1.0: mỗi luật là (tiền tố cũ, tiền tố mới), so theo từng đoạn `::`.
//! Luật dài nhất khớp thì thắng (`autoxide_kernel::sms::PhoneNumber` đi `phone`, phần còn lại của `sms` đi
//! `unstable`). Chỉ những đổi tên có một đáp án đúng nằm ở đây; việc cần người quyết định là phát hiện
//! (`findings.rs`), không phải luật.

/// Gốc đường dẫn mà công cụ đọc khi gặp trong code (ngoài câu `use`).
pub(crate) const ROOTS: [&str; 7] =
    ["autoxide_kernel", "utoipa", "utoipa_axum", "axum", "validator", "async_trait", "jiff"];

/// Mô-đun của kernel chuyển sang hạng thử nghiệm `autoxide_kernel::unstable::…` (feature `unstable`).
pub(crate) const UNSTABLE_MODULES: [&str; 26] = [
    "einvoice",
    "zns",
    "voice",
    "sms",
    "push",
    "payment",
    "blocks",
    "analytics",
    "report",
    "automation",
    "custom_fields",
    "sync",
    "moderation",
    "store",
    "find",
    "suggest",
    "summary",
    "work",
    "usages",
    "texts",
    "reasons",
    "tags",
    "bulk",
    "list_exports",
    "connections",
    "resolve",
];

/// Phần của `autoxide_kernel::{tenancy, module, config}` chuyển sang `autoxide_kernel::unstable::<mô-đun>` (mục
/// của `tenancy::relocate` lên thẳng `unstable::tenancy`).
const UNSTABLE_ITEMS: &[(&str, &[&str])] = &[
    (
        "tenancy",
        &[
            "sandbox",
            "distribution",
            "errors",
            "CHALLENGE_PREFIX",
            "CHALLENGE_VALUE_PREFIX",
            "DOMAINS_MANAGE",
            "DnsTxtLookup",
            "DomainRecord",
            "TenantDomain",
            "TenantDomains",
            "normalize_domain",
            "OptionalTenant",
            "link_token",
            "resolve_link_token",
            "split_link_token",
            "TENANTS_MOVE",
            "TenantMove",
            "TenantMoveBlocker",
            "TenantMovePlan",
            "TenantMoves",
            "check_return_url",
            "NewSandbox",
            "SANDBOXES_LIMIT",
            "SANDBOXES_MANAGE",
            "SANDBOXES_READ",
            "Sandbox",
            "TenantSandboxes",
            "SITE_PARAM",
            "Site",
            "SiteQuery",
            "site_not_found",
            "NewTenant",
            "Placement",
            "Tenant",
            "TenantAdmin",
            "TenantChanges",
            "TenantFilter",
            "require_platform",
            "TenancyConfig",
            "BeforeTenantErased",
            "TenantExports",
            "OrgSetting",
            "OrgSettingCatalog",
            "OrgNodes",
            "nearest",
            "root_immutable",
            "DatabaseRegistry",
            "FileStore",
            "PLACEMENT_URL",
            "Merge",
            "RelocateTable",
            "Relocation",
            "RelocationBlocker",
            "RelocationConflict",
            "RelocationContext",
            "RelocationInput",
            "RelocationKind",
            "RelocationPlan",
            "RelocationSwitch",
            "RelocationTable",
            "RelocationWarning",
            "SealedColumn",
            "Split",
            "StrayUnit",
            "SwitchHook",
            "TablePolicy",
            "TableReport",
            "TenantRelocation",
            "TenantRelocations",
            "SignedInTenant",
            "TenantHint",
            "Residency",
            "parse_country",
            "ReturnUrlProblem",
            "invalid_return_origins",
            "SampleData",
            "TenantKind",
            "BUSINESS_MODEL",
            "CONNECTION_GROUP",
            "OrgSettingStore",
            "SettingRule",
            "SettingSystem",
            "SettingsView",
            "SiteLinks",
            "StoredOrgSetting",
            "DEFAULT_TENANT",
            "MAIN_PLACEMENT",
            "NO_TENANT",
            "PlacementId",
            "PlacementKind",
            "TenancyMode",
            "TenantStatus",
            "ensure_serving",
        ],
    ),
    ("module", &["Modules", "ClientSection", "TenantClientSection", "navigation"]),
    (
        "config",
        &[
            "Config",
            "ConfigSource",
            "ConfigError",
            "ConfigErrors",
            "Origin",
            "SettingValue",
            "IpRange",
            "DatabaseConfig",
            "DatabaseUrl",
            "HttpConfig",
            "CorsOrigins",
            "RateLimitStore",
        ],
    ),
];

/// Đổi tên cố định (không phụ thuộc file).
const FIXED: &[(&[&str], &[&str])] = &[
    (&["async_trait", "async_trait"], &["autoxide_kernel", "async_trait"]),
    (&["utoipa", "ToSchema"], &["autoxide_kernel", "http", "Schema"]),
    (&["utoipa", "IntoParams"], &["autoxide_kernel", "http", "Params"]),
    (&["validator", "Validate"], &["autoxide_kernel", "http", "Validate"]),
    (&["axum", "extract", "Path"], &["autoxide_kernel", "http", "Path"]),
    (&["axum", "extract", "Query"], &["autoxide_kernel", "http", "Query"]),
    (&["axum", "extract", "State"], &["autoxide_kernel", "http", "State"]),
    (&["axum", "http", "HeaderMap"], &["autoxide_kernel", "http", "Headers"]),
    (&["utoipa_axum", "router", "OpenApiRouter"], &["autoxide_kernel", "http", "Routes"]),
    (&["utoipa_axum", "routes"], &["autoxide_kernel", "routes"]),
    (&["jiff", "SignedDuration"], &["autoxide_kernel", "time", "Duration"]),
    (&["autoxide_kernel", "time", "SignedDuration"], &["autoxide_kernel", "time", "Duration"]),
    (&["autoxide_kernel", "sms", "PhoneNumber"], &["autoxide_kernel", "phone", "PhoneNumber"]),
    (&["autoxide_kernel", "bench_seed"], &["autoxide_testkit", "bench_seed"]),
    // Danh sách migration (`Vec<Box<dyn MigrationTrait>>`); thân từng migration vẫn phải viết lại theo `Plan`.
    (
        &["autoxide_kernel", "migration", "prelude", "MigrationTrait"],
        &["autoxide_kernel", "migration", "Migration"],
    ),
];

/// Một luật đổi tiền tố.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    pub(crate) old: Vec<String>,
    pub(crate) new: Vec<String>,
}

impl Rule {
    pub(crate) fn new(old: &[&str], new: &[&str]) -> Self {
        Rule {
            old: old.iter().map(|segment| (*segment).to_owned()).collect(),
            new: new.iter().map(|segment| (*segment).to_owned()).collect(),
        }
    }
}

/// Mọi luật cố định; `extra` là luật riêng của một file (ví dụ `StatusCode` của test).
pub(crate) fn rules(extra: &[Rule]) -> Vec<Rule> {
    let mut rules: Vec<Rule> = FIXED.iter().map(|(old, new)| Rule::new(old, new)).collect();
    for module in UNSTABLE_MODULES {
        rules.push(Rule::new(
            &["autoxide_kernel", module],
            &["autoxide_kernel", "unstable", module],
        ));
    }
    for (module, items) in UNSTABLE_ITEMS {
        for item in *items {
            rules.push(Rule::new(
                &["autoxide_kernel", module, item],
                &["autoxide_kernel", "unstable", module, item],
            ));
        }
    }
    rules.push(Rule::new(
        &["autoxide_kernel", "tenancy", "relocate"],
        &["autoxide_kernel", "unstable", "tenancy"],
    ));
    rules.extend(extra.iter().cloned());
    rules
}

/// Kết quả đổi một đường dẫn.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Mapped {
    /// Đường dẫn mới, đủ mọi đoạn.
    pub(crate) path: Vec<String>,
    /// Số đoạn đầu của đường dẫn cũ mà luật đã thay.
    pub(crate) matched: usize,
}

/// Đổi `path` theo luật dài nhất khớp; `None`: không luật nào khớp.
pub(crate) fn map(rules: &[Rule], path: &[String]) -> Option<Mapped> {
    let rule = rules
        .iter()
        .filter(|rule| path.len() >= rule.old.len() && path[..rule.old.len()] == rule.old[..])
        .max_by_key(|rule| rule.old.len())?;
    let mut new = rule.new.clone();
    new.extend(path[rule.old.len()..].iter().cloned());
    Some(Mapped { path: new, matched: rule.old.len() })
}

/// Đường dẫn từ chuỗi `a::b::c` (cho test và bảng).
#[cfg(test)]
pub(crate) fn parse(text: &str) -> Vec<String> {
    text.split("::").map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(text: &str) -> Option<String> {
        map(&rules(&[]), &parse(text)).map(|mapped| mapped.path.join("::"))
    }

    #[test]
    fn luat_dai_nhat_thang() {
        assert_eq!(
            mapped("autoxide_kernel::sms::PhoneNumber").as_deref(),
            Some("autoxide_kernel::phone::PhoneNumber")
        );
        assert_eq!(
            mapped("autoxide_kernel::sms::SmsSender").as_deref(),
            Some("autoxide_kernel::unstable::sms::SmsSender")
        );
        assert_eq!(
            mapped("autoxide_kernel::tenancy::sandbox::SandboxCopy").as_deref(),
            Some("autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy")
        );
        assert_eq!(
            mapped("autoxide_kernel::tenancy::relocate::TablePolicy").as_deref(),
            Some("autoxide_kernel::unstable::tenancy::TablePolicy")
        );
        assert_eq!(
            mapped("autoxide_kernel::module::navigation::NavItem").as_deref(),
            Some("autoxide_kernel::unstable::module::navigation::NavItem")
        );
        assert_eq!(mapped("autoxide_kernel::config::Setting"), None);
    }

    #[test]
    fn duong_dan_on_dinh_giu_nguyen() {
        assert_eq!(mapped("autoxide_kernel::tenancy::TenantContext"), None);
        assert_eq!(mapped("autoxide_kernel::synced::X"), None);
        assert_eq!(mapped("serde::Serialize"), None);
    }
}

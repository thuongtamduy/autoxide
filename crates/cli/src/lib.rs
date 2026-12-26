//! Library behind the `cargo autoxide` command (`cargo install autoxide-cli`).
//!
//! The product is the binary: `cargo autoxide new` creates the repository of an Autoxide module from the template
//! embedded in it, and `cargo autoxide check` checks a module against the rules of the core. This library is the
//! code the binary shares with the developer tooling of the Autoxide repository (`cargo xtask check` runs the same
//! rules on the core); its API is not stable and may change in any release.

// Luật của `cargo xtask check` (chuyển từ `xtask` sang đây để binary `cargo-autoxide` dùng chung mà không cần mã
// nguồn core). Chú thích bên trong viết tiếng Việt như phần còn lại của xtask.

// Ba thư viện chỉ khai để bật feature (lý do ở `Cargo.toml`); nhắc tên để cargo không báo là thừa.
use memchr as _;
use proc_macro2 as _;
use serde_core as _;

pub mod address_keys;
pub mod boundaries;
pub mod check;
pub mod file_length;
pub mod hints;
pub mod host_tier;
pub mod i18n;
pub mod library_layer;
pub mod mcp_parity;
pub mod mcp_principal;
pub mod metric_labels;
pub mod migration_legacy;
pub mod permission_first;
pub mod permission_prefix;
pub mod program_name;
pub mod scaffold;
pub mod scoped_check;
pub mod server_documents;
pub mod source;
pub mod template;
pub mod tenancy;
pub mod tenant_scope;
pub mod unstable_feature;
pub mod workspace;

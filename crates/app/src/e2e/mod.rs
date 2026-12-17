//! Test đầu-cuối của chương trình thật: dựng mọi module như `autoxide serve`, gọi qua HTTP, kiểm
//! cả database, nơi lưu file và audit log. Nằm trong `src/` (không ở `crates/app/tests/`) vì cần
//! phần bên trong của binary, như danh sách module ở `modules.rs`.

pub(crate) mod access;
pub(crate) mod agent_eval;
pub(crate) mod agents;
pub(crate) mod bearer_only;
pub(crate) mod branch_disclosure;
pub(crate) mod child_context;
pub(crate) mod connections;
pub(crate) mod faults;
pub(crate) mod file_upload;
pub(crate) mod files_detach;
pub(crate) mod guides;
pub(crate) mod guides_endpoints;
pub(crate) mod idle_polling;
pub(crate) mod invitation_limit;
pub(crate) mod mail_attachments;
pub(crate) mod mcp_trial;
pub(crate) mod migration_schema;
pub(crate) mod migrations;
pub(crate) mod module_dependency;
pub(crate) mod module_selection;
pub(crate) mod notification_email;
mod notification_permissions;
pub(crate) mod notifications;
pub(crate) mod plans;
pub(crate) mod privacy;
mod privacy_contacts;
mod privacy_links;
pub(crate) mod records;
pub(crate) mod relocation;
pub(crate) mod restore_drill;
pub(crate) mod restore_drill_tenants;
pub(crate) mod revoked_key;
pub(crate) mod runtime_close;
pub(crate) mod sandbox;
pub(crate) mod sandbox_copy;
pub(crate) mod sandbox_isolation;
pub(crate) mod sandbox_webhooks;
pub(crate) mod schema_resource;
pub(crate) mod serve;
mod session_idle_rename;
pub(crate) mod startup;
pub(crate) mod tenant_move;
pub(crate) mod tenant_read_only;
pub(crate) mod usable;
pub(crate) mod x_permissions;

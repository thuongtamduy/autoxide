//! Process plumbing of the Autoxide binary: where logs go, the Prometheus metrics exporter and its `/metrics`
//! route, trace export to an OpenTelemetry collector, and the parts of the kernel only the binary drives (backup and
//! restore, copying data between databases, migrations, managing placements).
//!
//! **Internal, not a contract**: only the `autoxide` crate
//! depends on it, and it may change in any release. Modules never depend on it (`cargo xtask check` refuses
//! that); they log with `tracing`, record with `metrics` and receive everything else through the kernel.

pub mod logging;
pub mod metrics;
pub mod telemetry;

// Phần chỉ binary dùng mà chính kernel còn chạy (backup theo lịch, dời / tách khách, quản lý placement và migration
// của chúng, khoá migration) nên code nằm ở kernel, sau
// feature `host` (`autoxide_kernel::host`). Binary viết `autoxide_host::backup::…`: chuyển code sang crate này về sau
// không đổi đường dẫn nào của binary.
pub use autoxide_kernel::host::{
    backup, config, database, http, migration, module, program, tenancy, transfer,
};

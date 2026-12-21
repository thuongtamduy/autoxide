// Chỗ DUY NHẤT của testkit chạm hạng nội bộ của kernel (`autoxide_kernel::host`, có nhờ feature `testing` kéo theo
// `host`): dựng registry và placement cho `TestApp`. Mô-đun riêng tư, mọi thứ `pub(crate)`; hàm công khai của testkit
// không được trả hay nhận kiểu ở đây (module dùng testkit thì không bao giờ thấy hạng nội bộ). Gate `host-tier` chặn
// testkit nhắc `autoxide_kernel::host` ở file khác, và chặn `pub` không kèm `(crate)` ở file này.

pub(crate) use autoxide_kernel::host::module::Selection;
pub(crate) use autoxide_kernel::host::tenancy::{NewPlacement, placements, registry};
// Kiểu chỉ hàm sau feature `unstable` của testkit (`TestApp::set_placement_storage`) dùng: cùng cfg, không thừa khi tắt.
#[cfg(feature = "unstable")]
pub(crate) use autoxide_kernel::host::tenancy::Placements;
// Đường health (`/health`, `/ready`) của app thật, để `TestApp` trả lời như binary.
pub(crate) use autoxide_kernel::host::http::{Draining, health_routes};
// Handle bỏ lọc khách và đăng ký bảng không cần dựng module: chỉ cho test (`crate::all_tenants`, `crate::control_plane`…).
pub(crate) use autoxide_kernel::host::testing::{all_tenants, control_plane};
// Cửa sang khách khác của một module, dựng từ manifest của nó (`crate::tenant_directory`, `TestApp::tenant_directory`).
#[cfg(feature = "unstable")]
pub(crate) use autoxide_kernel::host::testing::tenant_directory;
// Lùi migration như `autoxide rollback --to` (`TestDatabase::run_upgrade`).
pub(crate) use autoxide_kernel::host::migration::rollback;
// Đếm câu SQL theo phạm vi của một việc (`crate::statements`).
pub(crate) use autoxide_kernel::host::database::{in_statement_scope, statement_scope};
// Đóng băng bản đọc của một `Database` (mô phỏng bản sao đọc trễ, `TestDatabase::freeze_reads`).
pub(crate) use autoxide_kernel::host::testing::{break_read_replica, serve_reads_from};
#[cfg(feature = "unstable")]
pub(crate) use autoxide_kernel::host::testing::{register_control_plane, register_tenant_tables};

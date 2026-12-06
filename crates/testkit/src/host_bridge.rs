// Chỗ DUY NHẤT của testkit chạm hạng nội bộ của kernel (`autoxide_kernel::host`, có nhờ feature `testing` kéo theo
// `host`): dựng registry và placement cho `TestApp`. Mô-đun riêng tư, mọi thứ `pub(crate)`; hàm công khai của testkit
// không được trả hay nhận kiểu ở đây (module dùng testkit thì không bao giờ thấy hạng nội bộ). Gate `host-tier` chặn
// testkit nhắc `autoxide_kernel::host` ở file khác, và chặn `pub` không kèm `(crate)` ở file này.

pub(crate) use autoxide_kernel::host::module::Selection;
pub(crate) use autoxide_kernel::host::tenancy::{NewPlacement, Placements, placements, registry};
// Đường health (`/health`, `/ready`) của app thật, để `TestApp` trả lời như binary.
pub(crate) use autoxide_kernel::host::http::{Draining, health_routes};

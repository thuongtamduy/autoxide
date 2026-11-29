## D-20261129-upgrade-all-tenants · `UpgradeContext::all_tenants` là nguồn thứ ba của handle quét mọi khách — 2026-11-29 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: ngoài `ControlPlane::all_tenants` (từ `StartContext`) và `JobContext::all_tenants` (job của cả một database,
D-20261128-job-all-tenants), data upgrade lấy handle quét mọi khách của **database đang nâng cấp** bằng
`UpgradeContext::all_tenants("lý do")`. Chỉ `Migrator` dựng ngữ cảnh đó cho upgrade, và trước mỗi upgrade gắn tên
module của nó (`of_module`), nên số đo `kernel_all_tenant_queries{module}` luôn mang tên module; `UpgradeContext::new`
(chỉ test dùng) để nhãn rỗng. Cùng hàm dựng nội bộ `AllTenants::counted` với hai đường kia.

Lý do: data upgrade viết lại dòng của mọi khách và chạy một lần trên từng database (khách có database riêng, bước 33),
nên không dùng được handle của một khách hay `ControlPlane` (chỉ database điều khiển). Trước đây upgrade nhận
`UpgradeContext::database()` thô rồi chạy SeaORM — module phải khai thư viện bọc; handle của lớp `db` không mở rộng
quyền (upgrade vốn đã có database thô) mà có số đo và lý do.

Đã cân nhắc: để upgrade tiếp tục dùng `database()` thô (module không bỏ được `sea-orm`); cho upgrade gọi
`ControlPlane::all_tenants` (sai database khi khách có database riêng); gắn module vào `UpgradeContext::new` (đổi chữ ký
công khai mà test của module đang gọi).

Bổ sung: D-20261128-job-all-tenants (thêm nguồn thứ ba bên cạnh hai nguồn ở đó).

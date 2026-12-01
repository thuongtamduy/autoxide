## D-20261201-switch-hook-handle · `SwitchHook::switch` nhận handle mọi khách của lớp `db`, không nhận transaction SeaORM — 2026-12-01 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: Chữ ký hook của bước chuyển khi tách / gộp khách (D-20261119-relocation-switch-hook) đổi từ
`switch(&self, control: &sea_orm::DatabaseTransaction, …)` thành `switch(&self, control: &autoxide_kernel::db::AllTenantsTx,
…)`. Kernel bọc đúng transaction của bước chuyển (database điều khiển) trong handle mọi khách; hook đọc, ghi bằng lớp `db`
(`find`, `insert`, `sql`…) và không commit, không mở transaction khác. Thứ hook ghi commit hay huỷ cùng bước chuyển. Đổi
phá vỡ trước 1.0 nên chỉ cần mảnh changelog `upgrade` (D-20261129-faster-pre-1-0). Module `auth`, module duy nhất có
hook, chuyển hook sang `contribute::<dyn SwitchHook>`. Theo điểm (2) của D-20261128-contributed-switch-hooks, đã kiểm lại:
hook cũ chỉ gắn sau `start` (khi có trạng thái), nên module nghỉ vốn đã không có hook; `auth` là module `essential`, không
nghỉ được. Thứ tự hook cũng không đổi vì không module nào khác khai `on_switch`.

Lý do: hook là chỗ cuối cùng buộc module (và module viết ngoài repo) cầm kiểu của SeaORM — thư viện kernel bọc lại để
nâng cấp không kéo theo module (D-20261126-library-isolation). Với hook nhận handle, `auth` bỏ được `sea-orm` khỏi
`Cargo.toml` và bỏ bản sao SQL viết tay của phần chép rào quyền (`guardrail/legacy.rs`): hook và lưới an toàn sau event
dùng chung một hàm trên handle.

Đã cân nhắc: handle control-plane (`GlobalTx`) — chỉ nhận bản ghi `scope = global`, mà bảng hook ghi (rào quyền theo khách)
là bảng có `tenant_id`; handle của một khách (`TenantTx`) — hook làm việc trên hai khách (nguồn và đích) nên không có một
khách để gắn; giữ chữ ký cũ và thêm hàm thứ hai — hai cách cho một việc, trái luật "một cách làm cho mỗi việc".

## D-20261129-relocate-table-handles · `RelocateTable` nhận handle của lớp `db`; snapshot, ghi chạy lại và đơn vị thời gian của kernel cho `audit` — 2026-11-29 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: phần kernel mà `audit` (module cuối của cụm 1, D-20261128-library-layer-plan mục 7) cần để bỏ SeaORM và
`jiff`. Mọi thứ là thêm mới; hợp đồng cũ chạy như trước (D-20261127-transition-paths).

- **`RelocateTable`** có thêm `copy_into(context, &AllTenantsTx)` và `clean_from(context, &AllTenantsTx)`: transaction ở
  database đích / nguồn, dạng handle quét mọi khách của `db` (dòng ghi với ID khách nhận; tra theo khoá chính trên mọi
  khách như trước). Kernel gọi hai hàm mới. Mặc định của chúng gọi hàm cũ `copy` / `clean` (nhận
  `sea_orm::DatabaseTransaction`), nên bảng viết ngoài repo chỉ cài hàm cũ chạy y như trước. Hàm cũ nay có mặc định trả
  lỗi nội bộ nêu tên hàm mới — không gọi ngược, không vòng vô hạn; bảng không cài hàm nào biên dịch được và lỗi rõ lúc
  chạy (trước là lỗi biên dịch). Khác D-20261129-webhook-headers (bên gọi giữ hàm cũ): ở đây cầu đi từ hàm mới sang hàm
  cũ, nên bên gọi (kernel) chuyển ngay mà không làm hỏng ai. Khi mọi bảng trong repo đã cài hàm mới, `copy` / `clean`
  gắn `#[deprecated]`; bản minor sau gỡ chúng.
- **`RelocationContext::source_snapshot()`**: đọc nguồn khi dời khách bằng snapshot chỉ đọc quét mọi khách, thấy mọi
  thay đổi đã commit — Postgres trên kết nối ghi (`REPEATABLE READ READ ONLY`, bản sao đọc có thể trễ), SQLite trên kết
  nối đọc (WAL). Đúng cách kernel tự đọc nguồn khi chép bảng của nó (`transfer::fresh`). Mở được cả khi transaction ở
  đích đang mở trên cùng database SQLite (đọc qua kết nối ghi duy nhất thì phải chờ chính transaction đó).
- **`db::Snapshot<A>`** (`TenantSnapshot`, `AllTenantsSnapshot`; mở bằng `TenantDb::begin_snapshot`,
  `AllTenants::begin_snapshot`): handle chỉ có phần đọc (`Queries`; không có `insert` / `update` / `delete`) trên
  `Database::begin_snapshot`. Cho bước kiểm so nhiều dòng với nhau (chuỗi băm của `audit`, sau này `ledger`,
  `inventory`).
- **`ControlPlane::all_tenants_in(&Database, reason)`**: như `all_tenants`, trên database khác của bản cài (database riêng
  của placement, lấy từ `DatabaseRegistry::databases`). Lý do: `autoxide doctor` kiểm chuỗi băm của mọi khách trên mọi
  database. Đếm vào cùng số đo `kernel_all_tenant_queries{module}` dưới tên module gọi, nên lượt quét vẫn thấy được.
- **`TenantDb::write_with_retry(work)`**: như `Database::write_with_retry`, `work` tự mở `begin_write()`. Bộ ghi audit
  khoá đầu chuỗi băm và chạy lại cả transaction khi gặp deadlock / bận.
- **`time::TimeUnit`** và **`Timestamp::truncate_to(TimeUnit)`**: thay `truncate(jiff::Unit)` (đường cũ, còn tới khi
  module cuối chuyển).

Lý do: chữ ký `RelocateTable` nhận kiểu của SeaORM buộc module tự dời bảng (`audit`) khai `sea-orm`, trái
D-20261128-library-layer-plan (mọi kiểu module viết hay nhận là kiểu của kernel). Đổi chữ ký tại chỗ là phá vỡ hợp đồng
công khai với module ngoài repo mà không có `#[deprecated]` báo trước. Các phần còn lại là chỗ `audit` còn phải gọi
`Database` thô (`begin_snapshot`, `write_with_retry`) hay `jiff`.

Đã cân nhắc:
- Đổi chữ ký tại chỗ: phá vỡ, không báo trước.
- Handle một khách (`TenantTx` của khách nhận) cho `copy_into`: đổi hành vi. Bảng tự dời tra "đã có ở đích chưa" theo
  khoá chính trên mọi khách (khi gộp trên cùng database, dòng gốc của khách bị gộp có cùng ID), nên handle một khách
  biến "bỏ qua" thành lỗi trùng khoá.
- Đọc nguồn qua kết nối đọc thường: có thể đọc bản sao đọc đang trễ, khác cách kernel đọc.
- Đọc nguồn qua kết nối ghi không transaction (như `audit` làm trước): trên SQLite phải chờ chính transaction ở đích
  khi cùng database. Lại cho module một handle đọc nằm trên kết nối ghi, ghi được qua câu tự viết (kiểm độc lập đã bác
  cách này khi chuyển `webhooks`).
- Một hàm "mở handle quét mọi khách trên `Database` bất kỳ" không gắn module: lượt quét không còn đếm theo module.

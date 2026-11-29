## D-20261129-webhook-headers · Header của webhook là kiểu `http::Headers` của kernel; trait thanh toán chuyển bằng hàm `verify_signed` — 2026-11-29 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: kernel có `http::Headers` (header của request dạng chữ, tên so không phân biệt hoa thường, dựng trong test
bằng `Headers::from_pairs`). `PaymentGateway` và `BankFeed` có thêm `verify_signed(tenant, &Headers, body)`: bộ nối cài
hàm này, không cài `verify_webhook(&axum::http::HeaderMap)` nữa. Đường chuyển theo D-20261127-transition-paths, không
phá bộ nối viết ngoài repo:

- `verify_webhook` (cũ) có cài đặt mặc định: đọc header sang `Headers` rồi gọi `verify_signed`. Bên gọi (`ledger`,
  vỏ sandbox của kernel) vẫn gọi `verify_webhook` như trước.
- `verify_signed` có cài đặt mặc định trả lỗi nội bộ "bộ nối không cài hàm kiểm webhook nào" — không bao giờ gọi
  ngược lại `verify_webhook`, nên bộ nối không cài hàm nào báo lỗi rõ chứ không gọi vòng vô hạn.
- Bộ nối cũ cài `verify_webhook` chạy y như trước. Khi bên gọi cuối cùng trong repo (`ledger`, cụm 4) chuyển sang
  `verify_signed`, `verify_webhook` gắn `#[deprecated]` ở bản phát hành đó, bản sau gỡ.

Trait còn nhận `axum::http::HeaderMap` (`store`, `identity`, `voice`) chuyển cùng cách khi module dùng chúng chuyển.

Lý do: chữ ký trait nhận `axum::http::HeaderMap` buộc bộ nối (`sepay`, `momo`) khai `axum` chỉ để gọi tên kiểu đó, trái
D-20261128-library-layer-plan (mọi kiểu module viết hay nhận là kiểu của kernel). Đổi chữ ký tại chỗ là phá vỡ hợp đồng
công khai với bộ nối ngoài repo mà không có `#[deprecated]` báo trước.

Đã cân nhắc: đổi chữ ký tại chỗ (phá vỡ không báo trước); hai hàm cùng có mặc định gọi lẫn nhau (bộ nối không cài hàm
nào gọi vòng vô hạn tới tràn ngăn xếp); `Headers` mượn tham chiếu tới header map (lộ kiểu thư viện qua hàm dựng, test
của bộ nối vẫn phải dựng `HeaderMap`).

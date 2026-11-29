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
- Bộ nối cũ cài `verify_webhook` chạy y như trước. Bên gọi (kể cả `ledger` khi chuyển ở cụm 4) **giữ gọi
  `verify_webhook`** tới bản gỡ nó: chuyển bên gọi sang `verify_signed` sớm hơn thì bộ nối ngoài repo chỉ cài
  `verify_webhook` hỏng lúc chạy ngay trong bản báo `#[deprecated]`. Khi mọi bộ nối trong repo (gồm bộ nối giả của
  testkit) đã cài `verify_signed`, `verify_webhook` gắn `#[deprecated]` ở bản phát hành đó; bản minor sau gỡ nó,
  `verify_signed` thành bắt buộc và bên gọi đổi sang nó cùng lúc.
- Vỏ sandbox của kernel chuyển tiếp cả hai hàm tới bộ nối bên trong.
- Bộ nối không cài hàm nào nay biên dịch được (trước là lỗi biên dịch) và từ chối mọi webhook bằng lỗi nội bộ nêu tên
  nó — đóng chặt, là giá của đường chuyển.

Trait còn nhận `axum::http::HeaderMap` (`store`, `identity`, `voice`) chuyển cùng cách khi module dùng chúng chuyển.

Lý do: chữ ký trait nhận `axum::http::HeaderMap` buộc bộ nối (`sepay`, `momo`) khai `axum` chỉ để gọi tên kiểu đó, trái
D-20261128-library-layer-plan (mọi kiểu module viết hay nhận là kiểu của kernel). Đổi chữ ký tại chỗ là phá vỡ hợp đồng
công khai với bộ nối ngoài repo mà không có `#[deprecated]` báo trước.

Đã cân nhắc: đổi chữ ký tại chỗ (phá vỡ không báo trước); hai hàm cùng có mặc định gọi lẫn nhau (bộ nối không cài hàm
nào gọi vòng vô hạn tới tràn ngăn xếp); `Headers` mượn tham chiếu tới header map (lộ kiểu thư viện qua hàm dựng, test
của bộ nối vẫn phải dựng `HeaderMap`).

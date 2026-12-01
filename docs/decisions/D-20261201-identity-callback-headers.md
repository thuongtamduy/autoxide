## D-20261201-identity-callback-headers · `IdentityVerifier::verify_callback` nhận `Headers` của kernel — 2026-12-01 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: Hợp đồng nhà cung cấp định danh đổi `verify_callback(&self, headers: &axum::http::HeaderMap, body: &[u8])`
thành `verify_callback(&self, headers: &autoxide_kernel::http::Headers, body: &[u8])`. Handler nhận callback lấy header
bằng extractor `Headers` và thân thô bằng `RawBody` của kernel. Đổi phá vỡ trước 1.0 nên chỉ cần mảnh changelog `upgrade`
(D-20261129-faster-pre-1-0); trong repo chỉ có hai chỗ cài trait (bộ chặn sandbox của kernel, `FakeIdentityVerifier` của
testkit) và một chỗ gọi (`compliance`).

Lý do: hợp đồng của kernel không được buộc module (và nhà cung cấp viết ngoài repo) cầm kiểu của thư viện kernel bọc lại
(D-20261126-library-isolation); với `HeaderMap`, `compliance` không bỏ được `axum` khỏi `Cargo.toml`. `Headers` đọc header
không phân biệt hoa thường như `HeaderMap::get`, và `Debug` của nó không in giá trị (chữ ký không lọt vào log).

Đã cân nhắc: giữ `HeaderMap` và cho module gọi qua một hàm đổi kiểu của kernel — vẫn để kiểu của `axum` trong hợp đồng;
truyền riêng giá trị header chữ ký (`Option<&str>`) — mỗi nhà cung cấp đặt tên header khác nhau, có bên ký trên nhiều
header, nên hợp đồng phải trao cả bộ header.

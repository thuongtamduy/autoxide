## D-20261129-graphql-before-1-0 · GraphQL làm trước bản 1.0 — 2026-11-29 — chủ dự án quyết

Chủ đề: HTTP, REST, OpenAPI

Quyết định: GraphQL ra khỏi bảng "Chưa làm, đã cân nhắc" của `STACK.md` và vào lộ trình 1.0 (mục G7 của bước 71). Một
endpoint GraphQL đọc được (truy vấn) và ghi được (mutation) cho module đã khai; REST + OpenAPI vẫn là hợp đồng chính,
GraphQL là lớp thứ hai gọi cùng service layer như MCP (luật kiến trúc 8 áp cả cho GraphQL: không logic riêng, không làm
được điều REST cùng permission không làm được). Cách làm cụ thể (thư viện, cách module khai, phân quyền, pagination,
giới hạn độ sâu và chi phí truy vấn, chạy trên cả SQLite và Postgres) do bước thiết kế của mục lộ trình quyết và ghi
quyết định riêng; hướng đã ghi trong `STACK.md` (`async-graphql`, mỗi module một file resolver) là điểm xuất phát, không
ràng buộc.

Lý do: chủ dự án yêu cầu có GraphQL trong bản 1.0. Service layer đã tách khỏi handler từ đầu nên thêm một giao thức không
phải sửa logic cũ.

Đã cân nhắc: để GraphQL sau 1.0 (phiên điều phối đề nghị, vì 1.0 đang đóng băng tính năng mới và GraphQL là hợp đồng
API thứ hai phải giữ ổn định) — chủ dự án chọn làm trước 1.0. Đây là ngoại lệ chủ dự án đặt cho phần "đóng băng tính
năng" của D-20261126-road-to-1-0, không đảo các phần khác của mục đó.

Thay: phần GraphQL trong bảng "Chưa làm, đã cân nhắc" của `STACK.md` (ghi "thêm sau")

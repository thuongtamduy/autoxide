## D-20261128-machine-discovery · Cho máy tự khám phá: `/llms-full.txt`, `/.well-known/api-catalog` (RFC 9727), quy trình Arazzo — 2026-11-28 — agent quyết

Chủ đề: MCP, AI, agent dùng API

Quyết định:

- `GET /llms-full.txt`: nội dung `/llms.txt` rồi mọi endpoint (method, đường dẫn, summary, permission cần, dấu `approval`
  khi agent gọi phải chờ người) và mọi tool MCP (mô tả, permission, read-only / destructive / approval). Dựng một lần lúc
  khởi động từ tài liệu OpenAPI và khai báo tool, nên không lệch code.
- `GET /.well-known/api-catalog` (RFC 9727, linkset RFC 9264, `application/linkset+json`): một mục cho REST
  (`service-desc` = OpenAPI, `service-meta` = `/llms.txt`, `service-doc` = trang tài liệu nếu bật, `status` = health) và
  một mục cho `/mcp` khi có (`service-doc` = `/llms-full.txt`, `service-meta` = protected resource metadata OAuth).
- Quy trình nhiều bước mô tả bằng Arazzo 1.0.1 ở `docs/arazzo.json` (tạo key cho agent, lệnh chờ người duyệt, giao token
  hẹp cho agent con); luật gate `arazzo` giữ mọi `operationId` khớp `docs/openapi.json`. Tài liệu nằm trong repo, chưa phục
  vụ qua HTTP: quy trình nhắc tới thao tác của module (`auth`, `orders`) mà kernel không biết có cài hay không.
- MCP Server Card (`/.well-known/mcp…`) chưa làm: đặc tả chưa chốt; client MCP tìm máy chủ uỷ quyền qua protected resource
  metadata (RFC 9728) như đã có.
- Hai phần còn lại của mục lộ trình — `type` của `Problem` là URI ổn định cho mỗi mã kèm gợi ý sửa, và `Idempotency-Key`
  bắt buộc trên mọi lệnh ghi — đổi hành vi mọi endpoint, làm ở PR riêng.

Lý do: agent hay đọc một file để biết toàn bộ bề mặt (llms-full là quy ước của llmstxt.org); RFC 9727 là chuẩn IETF cho
"API của máy chủ này ở đâu"; Arazzo là chuẩn của OpenAPI Initiative cho quy trình nhiều bước, nên agent và công cụ sinh code
đọc được mà không cần tài liệu riêng.

Đã cân nhắc: chép cả OpenAPI vào llms-full — loại vì quá lớn cho ngữ cảnh của mô hình (hơn 1 MB), danh sách một dòng mỗi thao
tác đủ để biết gọi gì rồi lấy tài liệu module khi cần; phục vụ Arazzo trong kernel — loại (xem trên).

## D-20261129-graphql-design · GraphQL chiếu từ hợp đồng REST: `async-graphql` 7.2 động trong kernel, field gọi handler REST nội bộ, Relay trên keyset, không subscriptions trước 1.0 — 2026-11-29 — agent quyết

Chủ đề: HTTP, REST, OpenAPI

Quyết định: thiết kế mục G7 của bước 71 (GraphQL trước 1.0, chủ dự án quyết ở PR #669), chi tiết ở
`docs/research/graphql-design.md`.

1. **Thư viện**: `async-graphql` 7.2.x (bản ổn định mới nhất; 8.0 còn `rc`), MIT OR Apache-2.0, MSRV 1.89; chỉ kernel
   khai, dùng API `dynamic`; module không thấy kiểu của nó (D-20261126-library-isolation). Không dùng
   `async-graphql-axum`, không GraphiQL. Thêm vào `Cargo.toml` và `STACK.md` ở PR code đầu tiên.
2. **Schema chiếu từ OpenAPI**: mỗi operation JSON dưới `/api/v1` thành một field (`GET` → `Query`, ghi → `Mutation` phẳng
   ở gốc); kiểu từ component schema; tên giữ nguyên `snake_case` như REST (`operationId`, khoá JSON); `int64` thành scalar
   `Int64`; schema lạ rơi về scalar `JSON`. Operation không phải JSON (file, multipart, SSE, SCIM, OAuth form, callback đối
   tác) bỏ qua tự động.
3. **Field chạy chính handler REST** qua dispatch trong tiến trình vào router `/api/v1`, mang `Principal` đã xác thực trong
   extension (không header). Permission, phạm vi khách, tenant guard, module tắt, deprecation, rate limit đều là của REST.
4. **Module không phải khai gì**; tuỳ chọn `Manifest::graphql(…)` khai quan hệ (field lồng nạp theo lô qua operation danh
   sách lọc nhiều ID có sẵn, lô ≤ 100 khoá, DataLoader theo request) và ẩn operation có lý do.
5. **Pagination**: Relay connection (`first`/`after`, `edges{cursor node}`, `nodes`, `page_info`, `total_count`) trên
   `Page<T>` keyset; chỉ đi tới; kernel thêm con trỏ từng dòng.
6. **Lỗi**: `extensions.code` = `code` của `Problem` REST, `extensions.status`, `extensions.errors`; lỗi lớp GraphQL tiền
   tố `graphql.`.
7. **Giới hạn**: độ sâu 10, độ phức tạp 1000, 20 field gốc, thân 64 KiB, không batch; cấu hình bằng `Setting`
   `AUTOXIDE_GRAPHQL_*`, có công tắc tắt endpoint. Mỗi field gốc và mỗi lô quan hệ là một lượt REST trước rate limit.
8. **Mutation**: `Idempotency-Key` ở header, có key thì một mutation mỗi request; field chiếu endpoint `x-approval: agent`
   từ chối agent và chỉ đường REST, như MCP.
9. **`docs/schema.graphql`** sinh bằng `autoxide graphql-schema` / `cargo xtask regen`, test giữ khớp code, mọi field có
   mô tả, api-diff mở rộng sang SDL; introspection bật, schema không lọc theo permission.
10. **Subscriptions không làm trước 1.0** (đã có SSE `/api/v1/kernel/events/stream`; thêm sau là không phá vỡ).
11. **Chia PR**: (1) kernel + `notes`, kiểm độc lập (D-20261126-independent-review); (2) quan hệ + api-diff SDL; (3…n)
    quan hệ theo cụm module như D-20261128-library-layer-plan §7.

Lý do: chiếu từ REST làm luật kiến trúc 8 đúng theo cấu tạo (không thể có đường vòng vì field chạy chính handler REST),
thêm module không phải viết gì, SDL không thể lệch OpenAPI, và tránh ~1.300 resolver viết tay phải canh như gate
`mcp-principal` của MCP. Schema phải dựng lúc chạy vì module đăng ký lúc khởi động, kể cả module ở repo ngoài; chỉ
`async-graphql` có API động kèm giới hạn độ sâu/độ phức tạp. Tên `snake_case` giữ một bộ tên cho REST, MCP, GraphQL.

Đã cân nhắc: mỗi module một file resolver (hướng cũ trong `STACK.md`) — nhiều code lặp, dễ quên kiểm quyền; resolver gọi
thẳng service qua trait — vẫn phải viết tay và dựng lại phân quyền, approval, idempotency ở lớp thứ hai; `juniper` 0.18 —
mạnh ở macro lúc biên dịch, yếu ở schema động; `async-graphql` 8.0 rc — chưa ổn định; tên camelCase — đổi tên hai chiều
và hai bộ tên cho agent; subscriptions trong 1.0 — cần pub-sub nhiều máy chủ và xác thực kết nối dài, chạm bảo mật,
không cần cho điều kiện của G7.

Thay: phần "mỗi module thêm một file resolver" của dòng GraphQL trong `STACK.md`

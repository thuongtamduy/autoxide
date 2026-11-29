# Thiết kế GraphQL (mục G7 của bước 71)

Tài liệu nội bộ, viết ngày 29/11/2026, cho bước thiết kế mà quyết định "GraphQL làm trước 1.0" của chủ dự án (PR #669)
để lại. Quyết định kèm theo: D-20261129-graphql-design. Chưa có dòng code nào; PR code đầu tiên làm theo §12.

Ràng buộc đã có, không bàn lại ở đây: REST + OpenAPI là hợp đồng chính; GraphQL là lớp thứ hai gọi cùng service layer như
MCP; luật kiến trúc 8 áp nguyên cho GraphQL (không logic riêng, không làm được điều REST cùng permission không làm được);
chạy trên cả SQLite và Postgres; module không khai thư viện đã có lớp của kernel (D-20261126-library-isolation).

## 1. Tóm tắt đề xuất

| Câu hỏi | Đề xuất |
| --- | --- |
| Thư viện | `async-graphql` **7.2.x** (bản ổn định mới nhất; 8.0 vẫn là `rc`), chỉ dùng **bên trong kernel**, API `dynamic` (schema dựng lúc chạy). Không dùng `async-graphql-axum`. |
| Schema lấy từ đâu | **Chiếu từ hợp đồng REST đã có**: mỗi operation JSON trong OpenAPI thành một field GraphQL; kiểu GraphQL sinh từ component schema của OpenAPI (cùng `#[derive(Schema)]`). |
| Field chạy thế nào | Gọi **chính endpoint REST đó trong tiến trình** (dispatch nội bộ vào router `/api/v1`, không qua mạng), mang `Principal` đã xác thực. Permission, phạm vi khách, tenant guard, approval, rate limit, lỗi — tất cả là của REST. |
| Module phải làm gì | **Không gì cả** cho phần cơ bản. Tuỳ chọn: khai **quan hệ** (field lồng, nạp theo lô) và ẩn operation qua một hàm builder mới của `Manifest` (D-038, D-20261126-module-manifest). |
| Pagination | Relay connection (`first`/`after`, `edges{cursor node}`, `nodes`, `page_info`, `total_count`) ánh xạ thẳng vào keyset `limit`/`cursor`/`count`; chỉ đi tới (không `last`/`before`). |
| Lỗi | Mảng `errors` chuẩn GraphQL, mỗi lỗi có `extensions.code` = đúng `code` của `Problem` REST (i18n key), `extensions.status`, `extensions.errors` (lỗi theo trường). |
| Giới hạn | Độ sâu 10, độ phức tạp 1000 (connection nhân theo `first`), 20 field gốc mỗi request, thân request 64 KiB, không batch mảng request; mỗi field gốc là một lượt REST nên đi qua rate limit như REST. |
| Mutation | `Idempotency-Key` là header HTTP như REST; có key thì request chỉ được một mutation. Field chiếu endpoint `x-approval: agent`: agent bị từ chối và được chỉ đường REST (như MCP). |
| Schema file | `docs/schema.graphql` sinh bằng `autoxide graphql-schema` và `cargo xtask regen`; test giữ khớp code như `openapi.json`; api-diff mở rộng cho SDL. |
| Subscriptions | **Không làm trước 1.0.** Đã có luồng event SSE `/api/v1/kernel/events/stream`. |
| SQLite / Postgres | Không truy vấn mới nào ngoài service sẵn có. Quan hệ nạp theo lô qua endpoint danh sách có bộ lọc theo ID, chia lô ≤ 100 khoá — chạy như nhau trên hai database. |

## 2. Đối chiếu kiến trúc hiện tại

Thứ GraphQL phải tôn trọng, và nó tôn trọng bằng cách nào khi chiếu qua REST:

| Thành phần hiện có | Ở đâu | GraphQL dùng thế nào |
| --- | --- | --- |
| Web layer `#[endpoint]` + `routes![…]`, `Module::endpoints` / `StartContext::routes` (D-20261126-kernel-web-layer) | `crates/kernel/src/http` | Nguồn của field: mỗi endpoint đã có permission, mô tả, schema vào/ra trong OpenAPI. GraphQL không cần khai lại. |
| OpenAPI sinh + test khớp code | `docs/openapi.json` (1.346 operation, `operationId` duy nhất, dạng `snake_case` có tiền tố module) | SDL sinh từ cùng tài liệu đó ⇒ không thể lệch REST. `operationId` thành tên field. |
| MCP tool dùng chung service (D-068, D-20261121-mcp-server) | `crates/kernel/src/mcp.rs`, `http/mcp.rs` | Bài học: MCP phải khai tool tay cho từng việc (gate `mcp-principal` bắt chỗ quên truyền `principal`). GraphQL tránh lớp khai tay thứ hai bằng cách chiếu tự động. |
| `Principal` + permission (luật 7) | `autoxide_kernel::access` | Lớp xác thực của REST chạy một lần cho request `/graphql`; `Principal` đặt vào extension của request con. Handler REST tự gọi `principal.require(…)` như mọi khi. |
| `.scoped(&tenant)` + runtime tenant guard (D-20261128-tenant-runtime-guard) | `data/db/guard.rs` | Không đổi gì: service chạy y như REST, guard chặn câu thiếu lọc khách. GraphQL không có đường đọc database riêng. |
| `Page<T>` keyset (D-20261125-list-pages) | `data/pagination.rs` | Connection Relay là vỏ bọc của `Page<T>`; xem §5. |
| `Problem` (RFC 9457) + `code` là i18n key | `response.rs`, `error.rs` | Chuyển thành lỗi GraphQL, giữ nguyên `code` và câu đã dịch theo `Accept-Language`; xem §6. |
| Idempotency key | module `idempotency` + lớp HTTP | Header của request `/graphql`, chỉ cho một mutation; xem §8. |
| Rate limit | `config/http.rs`, `http/rate_limit_headers.rs` | Mỗi field gốc là một lượt REST nội bộ ⇒ bị đếm như một lời gọi REST; xem §7. |
| Approval cho agent `x-approval: agent` (122 operation) | `ops/approvals.rs` | Như MCP: agent gọi field đó bị từ chối, lỗi chỉ đường REST để xin duyệt; xem §8. |
| Bật/tắt module theo khách | `module/selection.rs` | Endpoint REST của module tắt đã trả lỗi; field GraphQL nhận đúng lỗi đó. Schema là một cho cả tiến trình. |
| Endpoint deprecated (D-059) | `Module::deprecations` | Field chiếu endpoint deprecated mang `@deprecated(reason: "… thay bằng …, sunset …")`. |

## 3. Thư viện

Tra ngày 29/11/2026 trên crates.io (`cargo info`, API phiên bản), mã nguồn `async-graphql` 7.2.1 đọc trực tiếp:

| | `async-graphql` | `juniper` | Tự viết trên `async-graphql-parser` |
| --- | --- | --- | --- |
| Bản ổn định mới nhất | **7.2.1** (20/01/2026); 8.0.0-rc.1…rc.5 (rc.5 ngày 21/04/2026, chưa ra bản chính) | 0.18.0 (30/10/2026) | — |
| License | MIT OR Apache-2.0 | BSD-2-Clause | MIT OR Apache-2.0 |
| MSRV | 1.89 (workspace 1.99, toolchain 1.100) | 1.85 | — |
| Schema dựng lúc chạy | Có: `async_graphql::dynamic` (`Schema::build`, `Object`, `Field`, `InputObject`, `Union`, `Scalar`) | Chủ yếu qua macro lúc biên dịch | Phải tự viết executor |
| Giới hạn truy vấn | `limit_depth`, `limit_complexity`, `limit_recursive_depth`, `limit_directives` có sẵn ở cả `dynamic::SchemaBuilder` | Ít hơn, phải tự viết phần độ phức tạp | Tự viết |
| SDL | `Schema::sdl()` / `sdl_with_options` | Có | Tự viết |
| DataLoader, Relay connection | Có (`dataloader`, `types::connection`) | Có, qua crate phụ | Tự viết |
| Tích hợp axum | `async-graphql-axum` 7.2.1 dùng `axum ^0.8.1` (khớp `axum 0.8` đang ghim) — **không cần** | `juniper_axum` | — |
| Mức dùng | ~4,6 triệu lượt tải 90 ngày, cộng đồng lớn nhất trong Rust | Nhỏ hơn | — |

Chọn **`async-graphql` 7.2.x**, vì:

- **Phải dựng schema lúc chạy.** Module đăng ký lúc khởi động (`Autoxide::new().module(…)`, module ở repo ngoài), nên
  không thể ghép `MergedObject` lúc biên dịch. `juniper` mạnh ở kiểu macro, yếu ở kiểu động.
- Giới hạn độ sâu và độ phức tạp có sẵn trên đúng API động sẽ dùng.
- Không chọn 8.0 rc: luật "Hiện đại" là bản **ổn định** mới nhất; rc đứng yên từ tháng 4. Khi 8.0 ra bản chính thì nâng
  trong một PR riêng — kiểu của thư viện nằm trong kernel nên module không phải sửa (D-20261126-library-isolation).
- Không dùng `async-graphql-axum`: kernel chỉ nhận `POST application/json` (và `application/graphql-response+json`
  cho kết quả), vài chục dòng tự viết trên extractor đã có; bớt một phụ thuộc và giữ đường vào trong lớp HTTP của kernel.
- Tắt feature mặc định, chỉ bật thứ cần (`dynamic-schema` nằm sẵn; không `playground`, `graphiql`, `apollo_tracing`,
  `uuid`/`chrono` của thư viện vì kernel tự khai scalar). PR code đầu tiên đo lại kích thước build (D-20261118-build-size)
  và chạy `cargo deny` (license, advisory, phụ thuộc trùng) trước khi chốt feature.

Thêm vào `Cargo.toml` và `STACK.md` ở PR code đầu tiên, không ở PR này.

## 4. Schema: chiếu từ OpenAPI

### 4.1 Vì sao chiếu thay vì khai resolver từng module

Hướng ban đầu trong `STACK.md` là "mỗi module một file resolver". Với 39 module và 1.346 operation, đó là ~1.300 resolver
viết tay, mỗi cái phải nhớ truyền `principal`, kiểm permission, nhớ `x-approval` — đúng loại lỗi gate `mcp-principal`
đang phải canh cho MCP. Chiếu tự động thì:

- **Không đường vòng, tự nhiên chứ không nhờ kỷ luật**: field chạy chính handler REST, nên permission, phạm vi khách,
  approval, idempotency, rate limit, lỗi đều là một với REST. Luật 8 đúng theo cấu tạo.
- **Thêm module không sửa core, không viết thêm gì**: module có endpoint là có field.
- **Một hợp đồng**: SDL là hàm của `openapi.json`; gate giữ OpenAPI khớp code thì SDL cũng khớp.
- **Ít code để bảo trì trước 1.0**: phần lớn công sức dồn vào một bộ chuyển đổi trong kernel có test.

Cái giá: mỗi field gốc tốn một lần serialize/deserialize JSON thêm và một lượt đi qua tower stack nội bộ. Ước chừng vài
micro giây đến vài chục micro giây mỗi field — nhỏ so với truy vấn database. PR đầu tiên đo (truy vấn 3 field gốc so với
3 lời gọi REST tuần tự) và ghi số; nếu chậm rõ thì mới tối ưu (luật "đo trước rồi mới tối ưu").

### 4.2 Operation nào được chiếu

Được chiếu: operation dưới `/api/v1/…` có thân vào (nếu có) và kết quả thành công là `application/json`. Bỏ qua tự động
(và liệt kê trong báo cáo sinh SDL): tải file / `octet-stream`, `multipart`, `x-www-form-urlencoded` (OAuth), SSE
(`text/event-stream`), CSV, PDF, iCal, `scim+json` (SCIM có chuẩn riêng), `json-patch`, redirect, callback nhận từ đối tác
(webhook vào, IPN thanh toán), endpoint tài liệu và sức khoẻ. Module ẩn thêm một operation bằng manifest (§4.6) — dùng
khi field GraphQL vô nghĩa, không dùng để né luật.

### 4.3 Đặt tên

- **Tên giữ nguyên như REST/OpenAPI** (`snake_case`): field gốc = `operationId` (`kernel_list_record_notes`), tên trường
  của kiểu = khoá JSON của REST, tên kiểu = tên component schema. Lệch quy ước camelCase phổ biến của GraphQL, nhưng
  "học một endpoint là biết các endpoint còn lại" — agent dùng chung hiểu biết giữa REST, MCP, GraphQL; và chiếu không
  phải đổi tên hai chiều. Spec GraphQL cho phép `snake_case`.
- **Query**: operation `GET` (và `POST` đánh dấu chỉ đọc, như tìm kiếm) → field của `Query`. **Mutation**: `POST`, `PUT`,
  `PATCH`, `DELETE` còn lại → field của `Mutation`, **phẳng ở gốc**: spec GraphQL chỉ bảo đảm chạy tuần tự cho field
  mutation ở gốc; gom theo module thành object lồng thì các mutation chạy song song, sai ngữ nghĩa.
- Đối số: tham số path và query thành đối số cùng tên; thân JSON thành đối số `input` (kiểu `<Schema>Input`); header có
  nghĩa nghiệp vụ (`If-Match`, `Cart-Token`, `Order-Token`) thành đối số `if_match`, `cart_token`, `order_token`.
  `Accept-Language`, `Idempotency-Key`, `Authorization` vẫn là header HTTP của request `/graphql`.

### 4.4 Ánh xạ kiểu

| OpenAPI | GraphQL |
| --- | --- |
| `object` có `properties` | `type` (ra) / `input` (vào); `required` → non-null |
| `string` `format: uuid` / `date-time` / `date` | scalar `UUID` / `DateTime` (RFC 3339 UTC như REST) / `Date` |
| `integer` `int32` | `Int` |
| `integer` `int64` (655 chỗ: tiền đơn vị nhỏ nhất, số đếm) | scalar `Int64`, **chuyển như số JSON y như REST** (GraphQL `Int` chỉ 32 bit — không ép xuống) |
| `boolean`, `string`, `number` | `Boolean`, `String`, `Float` (gần như không có: tiền không dùng float) |
| `enum` chuỗi | `enum` nếu mọi giá trị là tên GraphQL hợp lệ, không thì `String` kèm mô tả liệt kê giá trị |
| `oneOf` các object có `discriminator` | `union`; còn lại → scalar `JSON` |
| `additionalProperties` (map), schema tự do | scalar `JSON` |
| `Data<T>` | bỏ vỏ: field trả thẳng `T` |
| `Page<T>` | `<T>Connection` (§5) |
| `202` approval / `204` không thân | kiểu trả `Accepted` / `Boolean` (§8) |

Mô tả (`///` → summary/description của OpenAPI) chép sang `description` của field, kiểu và đối số — gate đã bắt mọi
endpoint phải có mô tả, nên SDL cũng đủ mô tả cho agent.

### 4.5 Field chạy thế nào

1. Request `POST /api/v1/graphql` qua các lớp ngoài như REST (body limit, CORS, request log, nén) rồi lớp xác thực.
2. `async-graphql` parse, validate (độ sâu, độ phức tạp, §7), lên kế hoạch.
3. Mỗi field gốc: kernel dựng một `http::Request` nội bộ (method, path đã điền tham số, query, thân JSON từ `input`,
   header nghiệp vụ, `Accept-Language`) gắn sẵn `Principal` vào extension và gửi vào **router `/api/v1` bên trong**
   (`tower::ServiceExt::oneshot`, không socket). Lớp xác thực thấy `Principal` đã có trong extension thì bỏ qua — chỉ
   kernel đặt được extension, header từ ngoài thì không. Các lớp còn lại (rate limit, approval, idempotency, kiểm module
   bật, deprecation) chạy như với REST.
4. Kết quả `2xx`: bỏ vỏ `data`, trả cho resolver con đọc từng trường từ JSON. Kết quả lỗi: `Problem` → lỗi GraphQL (§6),
   field thành `null` (field gốc luôn nullable để lỗi một field không làm hỏng cả response).
5. Field con thường chỉ đọc JSON đã có — không truy vấn thêm. Chỉ field **quan hệ** (§4.6) mới nạp thêm.

Request con được ghi log như một span con của request `/graphql` (cùng trace OTLP), không ghi thành dòng request log riêng
— tránh nhân đôi số đo HTTP; metric riêng `kernel_graphql_fields_total{module, kind=query|mutation, outcome}`.

### 4.6 Phần module khai thêm (tuỳ chọn)

Theo D-038 và D-20261126-module-manifest: một hàm builder mới trên `Manifest`, module cũ không phải sửa.

```rust
// Phác thảo — tên chốt ở PR code. Mọi kiểu là của kernel (`autoxide_kernel::graphql`), không lộ async-graphql.
Manifest::new("orders", "…")
    .graphql(
        Graphql::new()
            // Field lồng: Order.customer nạp theo lô qua endpoint danh sách có lọc theo ID.
            .relation(Relation::new("OrderView", "customer")
                .key("customer_id")                      // trường chứa ID trong JSON của OrderView
                .batch("customers_list_customers", "ids") // operation + tham số lọc nhiều ID
                .description("The customer who placed the order."))
            // Ẩn một operation vô nghĩa với GraphQL (phải có lý do).
            .hide("orders_print_label", "Returns a PDF; use REST."),
    )
```

- Quan hệ chỉ trỏ tới **operation REST đã có**, nên lại đi qua permission của bên đích: người gọi không có quyền đọc khách
  hàng thì `customer` là `null` kèm lỗi `forbidden` ở đúng `path` đó — không bao giờ lộ dữ liệu REST không cho. Quan hệ
  xuyên module vẫn chỉ qua API công khai của module kia, đúng luật 1–2 (không join bảng của nhau).
- Kernel kiểm lúc khởi động: kiểu, trường, operation và tham số lọc phải tồn tại; operation đích phải trả `Page<T>` hay
  `T` có `id`. Sai thì khởi động lỗi với thông báo rõ (như kiểm `events`, `facts`).
- Quan hệ cần endpoint lọc theo nhiều ID (`?ids=a,b,c`). Endpoint nào chưa có thì PR cụm module thêm vào REST trước — có
  lợi cho cả REST và MCP, và vẫn là một cách làm.

## 5. Pagination: Relay connection trên keyset có sẵn

Mọi danh sách REST đã là `Page<T>` keyset (`limit`/`cursor`/`order`, `count`). Field chiếu từ chúng:

```graphql
type NoteViewConnection {
  edges: [NoteViewEdge!]!
  nodes: [NoteView!]!
  page_info: PageInfo!
  total_count: Int64        # chỉ có khi gọi với count: true, như `pagination.total`
}
type NoteViewEdge { cursor: String!  node: NoteView! }
type PageInfo { has_next_page: Boolean!  end_cursor: String  has_previous_page: Boolean!  start_cursor: String }

notes_list_notes(first: Int, after: String, order: Order, count: Boolean, …bộ lọc của REST…): NoteViewConnection
```

- `first` → `limit` (cùng mặc định, cùng trần như REST), `after` → `cursor`, `order`/`sort` giữ nguyên tên REST.
- `page_info.end_cursor` = `pagination.next_cursor`; `has_next_page` = `next_cursor != null`.
- `edges[].cursor`: keyset chỉ trả con trỏ của trang sau. PR kernel thêm vào lớp pagination hàm mã hoá con trỏ cho
  **từng dòng** (cùng hàm đang mã hoá dòng cuối; rẻ) và đưa vào `Page<T>` như trường nội bộ không serialize ra REST.
  Chưa kịp thì `edges` có `cursor` của dòng cuối và `nodes` đủ dùng — nhưng mục tiêu là đúng spec Relay.
- **Chỉ đi tới**: `last`/`before` trả lỗi `graphql.backward_pagination_unsupported`; `has_previous_page` luôn `false`
  (spec Relay cho phép). Không thêm `OFFSET`, không tự viết phân trang khác.

## 6. Lỗi

Trả theo GraphQL-over-HTTP: lỗi trước khi thực thi (không xác thực được, body quá lớn) là `Problem` với mã HTTP như REST
(401, 413, 429). Đã thực thi thì `200` với:

```json
{
  "data": { "notes_create_note": null },
  "errors": [{
    "message": "Tiêu đề đã được dùng.",
    "path": ["notes_create_note"],
    "extensions": {
      "code": "notes.title_taken",
      "status": 409,
      "errors": [{ "field": "title", "code": "notes.title_taken", "message": "…" }]
    }
  }]
}
```

- `extensions.code` là **đúng** `code` của `Problem` REST (hợp đồng ổn định, i18n key); `message` dịch theo
  `Accept-Language`, mặc định tiếng Anh. `extensions.errors` mang lỗi theo trường (D-083, báo một lần).
- Lỗi riêng của lớp GraphQL, tiền tố `graphql.` và có bản dịch trong `locales/vi.json` của kernel: `graphql.parse_error`,
  `graphql.validation_failed` (field/đối số không có, sai kiểu), `graphql.too_deep`, `graphql.too_complex`,
  `graphql.too_many_fields`, `graphql.batch_not_supported`, `graphql.backward_pagination_unsupported`,
  `graphql.idempotency_single_mutation`, `graphql.operation_not_found` (khi có nhiều operation mà thiếu `operationName`).
- Lỗi `500` của handler: `message` chung, không lộ chi tiết, như REST; chi tiết vào log có `request_id`.

## 7. Giới hạn và rate limit

| Giới hạn | Mặc định | Cách áp |
| --- | --- | --- |
| Độ sâu | 10 | `limit_depth`; đủ cho gốc → connection → edge → node → hai tầng quan hệ |
| Độ phức tạp | 1000 | `limit_complexity`; mỗi field 1, field quan hệ 5, connection nhân theo `first` (thiếu `first` tính theo mặc định REST) |
| Field gốc mỗi request | 20 | kiểm của kernel sau validate (mỗi field gốc là một lượt REST) |
| Đệ quy fragment, directive | `limit_recursive_depth` 32, `limit_directives` 10 | có sẵn trong thư viện |
| Kích thước thân | 64 KiB | `BodyLimit` của lớp HTTP sẵn có |
| Batch (mảng request) | tắt | trả `graphql.batch_not_supported` |
| `first` tối đa | bằng trần `limit` của REST | REST tự kẹp như hiện nay |

Mỗi biến khai bằng `Setting` (`AUTOXIDE_GRAPHQL_MAX_DEPTH`, `…_MAX_COMPLEXITY`, `…_MAX_ROOT_FIELDS`), sinh lại
`.env.example`. Thêm `AUTOXIDE_GRAPHQL_ENABLED` (mặc định `true`) để người tự cài tắt được cả endpoint.

**Rate limit**: request `/graphql` bị đếm một lượt ở lớp ngoài như mọi request; mỗi field gốc và mỗi lô quan hệ là một
lượt REST nội bộ, đi qua cùng bộ đếm theo khách/khoá API. Nghĩa là một truy vấn 10 field tốn như 10 lời gọi REST —
GraphQL không thành đường né rate limit. Header `RateLimit-*` của response `/graphql` lấy trạng thái sau lượt cuối.

## 8. Mutation: idempotency và duyệt cho agent

- **Idempotency**: `Idempotency-Key` gửi ở header của request `/graphql`. Có key thì document chỉ được chứa **một**
  field mutation (không thì `graphql.idempotency_single_mutation`); kernel chuyển key vào request REST nội bộ của field đó,
  nên lưu và phát lại đúng như REST (cùng thời hạn, cùng xung đột khi thân khác). Mutation không có key chạy như REST không
  key. Endpoint REST bắt buộc key thì field cũng bắt buộc (cùng lỗi).
- **Duyệt cho agent** (`x-approval: agent`, D-201): làm **như MCP**, không làm luồng thứ ba. Người gọi là agent (khoá API
  loại `agent`) gọi field đó thì bị từ chối với `extensions.code = "kernel.approval_required"` kèm
  `extensions.rest = { method, path }` chỉ đường REST để tạo yêu cầu duyệt và gửi lại với `Autoxide-Approval`. Người
  (không phải agent) gọi thì chạy bình thường. Lý do: luồng 202 → duyệt → gửi lại **đúng** request gắn với method/path/thân
  REST; nhét vào GraphQL sẽ phải định nghĩa lại "cùng request" cho một document nhiều field.
- `204` (xoá) trả `Boolean` `true`.

## 9. Schema file, introspection, gate

- `autoxide graphql-schema` in SDL; `cargo xtask regen` sinh `docs/schema.graphql` cùng lượt với `openapi.json`,
  `mcp-tools.json`. Phục vụ ở `GET /api/v1/graphql/schema.graphql` (công khai như `openapi.json`).
- Test trong crate `autoxide` (cạnh test giữ `openapi.json`): SDL sinh từ code phải trùng file; mọi field/kiểu có
  `description`; mọi operation JSON hoặc được chiếu hoặc nằm trong danh sách bỏ qua có lý do.
- **api-diff mở rộng sang SDL**: field, đối số, kiểu, giá trị enum bị xoá; nullable → non-null ở đầu vào; non-null →
  nullable ở đầu ra — là thay đổi phá vỡ, cùng luật như REST (D-059, D-20261125-api-break-before-1-0). Vì SDL chiếu từ
  OpenAPI, phần lớn đã bị api-diff REST bắt; phần thêm là bắt lỗi của chính bộ chuyển đổi.
- **Introspection bật** cho mọi người gọi đã xác thực: agent cần nó để tự viết truy vấn. Schema là một, đầy đủ, không lọc
  theo permission (repo công khai, `openapi.json` cũng công khai); quyền được kiểm khi thực thi. Không phục vụ GraphiQL
  (luật 9: core chỉ có API); trang Scalar đang có thì thêm đường dẫn tới SDL.
- `/llms.txt` và hướng dẫn MCP thêm một dòng về `/api/v1/graphql`. SDK TypeScript sinh từ OpenAPI giữ nguyên; người
  dùng GraphQL tự sinh client từ `schema.graphql`.

## 10. Subscriptions: không làm trước 1.0

Đề xuất **để sau 1.0**, vì:

- Cần kết nối giữ lâu (WebSocket `graphql-transport-ws` hay SSE), xác thực lại khi token hết hạn, rate limit theo kết nối,
  và phát event tới đúng khách trên **nhiều máy chủ** — trong khi event của Autoxide nằm ở outbox trong database. Đó là một
  thiết kế riêng, chạm bảo mật (phải qua kiểm độc lập, D-20261126-independent-review) — không nên dồn vào 1.0.
- Nhu cầu thời gian thực đã có đường: luồng event SSE `GET /api/v1/kernel/events/stream` và webhook. Agent hiếm khi cần
  subscription.
- Thêm `Subscription` sau 1.0 là thay đổi **không phá vỡ** (thêm kiểu gốc mới). Schema 1.0 không khai `Subscription`.

## 11. SQLite, Postgres và N+1

- Field gốc chạy service sẵn có ⇒ không có câu SQL mới, không có gì chỉ một database có. Test của GraphQL chạy trên
  `TestDatabase::run` như mọi test, cả hai database.
- **N+1** chỉ có thể sinh ở field quan hệ. Kernel gom khoá của mọi node cùng tầng trong một request (DataLoader của
  `async-graphql`, cache theo request, không giữ qua request), loại trùng, chia **lô ≤ 100 khoá** (dưới trần tham số của
  cả SQLite và Postgres, và dưới trần `limit` của REST), gọi operation danh sách một lần mỗi lô. Endpoint đích lọc
  `id IN (…)` qua lớp `db` của kernel — chạy như nhau trên hai database, có index khoá chính.
- Test bắt buộc ở PR quan hệ: một truy vấn 50 node với một quan hệ phải sinh đúng 1 lời gọi lô (đếm request nội bộ), trên
  cả SQLite và Postgres; và test người gọi thiếu quyền ở bên đích nhận `null` + `forbidden` ở đúng `path`.
- Field gốc trong một query chạy song song (mặc định của GraphQL). SQLite single-writer không bị ảnh hưởng vì query chỉ
  đọc qua `Database::read()`; mutation chạy tuần tự theo spec.

## 12. Kế hoạch PR và ước lượng

Theo kiểu chia của D-20261128-library-layer-plan, nhưng nhẹ hơn nhiều vì module không phải viết resolver.

| PR | Nội dung | Ước lượng |
| --- | --- | --- |
| 1. Kernel + `notes` | Feature trong kernel (`autoxide_kernel::graphql`, chỉ kernel khai `async-graphql`): bộ chuyển OpenAPI → schema động, endpoint `/api/v1/graphql`, dispatch nội bộ mang `Principal`, lỗi §6, giới hạn §7, connection §5 (kể cả con trỏ từng dòng), idempotency/approval §8, `Setting`, bản dịch, `autoxide graphql-schema`, `docs/schema.graphql` + test khớp + `regen`, đo hiệu năng. Test với `notes` (đủ list/get/create/update/delete, lỗi, permission, khách khác, agent + approval) trên SQLite và Postgres. `STACK.md`, `README` + `README.vi`, hướng dẫn `docs/guides/graphql.md` (+ `.vi`), changelog. **Chạm kernel và bảo mật ⇒ kiểm độc lập** (D-20261126-independent-review). | Lớn: ~2.000–3.000 dòng gồm test; 2–3 phiên |
| 2. api-diff SDL + quan hệ | `Manifest::graphql`, `Relation`, DataLoader theo lô, kiểm lúc khởi động, test N+1 hai database; api-diff cho SDL; quan hệ mẫu trong `notes` (hoặc `kernel` record notes). | Vừa: ~1.000–1.500 dòng; 1–2 phiên |
| 3…n. Quan hệ theo cụm module | Theo thứ tự cụm của D-20261128-library-layer-plan §7: với mỗi cụm, thêm endpoint lọc nhiều ID còn thiếu và khai quan hệ có giá trị (vd `Order.customer`, `Order.items.product`, `Comment.author`), rà danh sách operation bị bỏ qua. Mỗi cụm một PR nhỏ. | Nhỏ: 200–500 dòng mỗi cụm; 7 cụm, làm song song được từ cụm 1–2 |

Sau PR 1, **mọi module đã có GraphQL** (đọc và ghi) — đủ điều kiện "endpoint GraphQL đọc được và ghi được" của mục G7.
PR 2–n làm GraphQL đáng dùng hơn REST ở chỗ nó mạnh (lấy dữ liệu lồng trong một lượt), không phải điều kiện để G7 xanh.

## 13. Rủi ro và cách chặn

| Rủi ro | Chặn |
| --- | --- |
| Bộ chuyển OpenAPI → GraphQL gặp schema lạ (oneOf không discriminator, map, schema đệ quy) | Rơi về scalar `JSON` có mô tả; test chuyển toàn bộ `openapi.json` thật phải ra SDL hợp lệ (`async-graphql` tự kiểm schema lúc `finish()`). |
| Dispatch nội bộ bị lạm dụng để vượt lớp xác thực | Chỉ extension (không header) mang `Principal`; router nội bộ không mở ra mạng; test: request ngoài giả header không qua được. |
| Truy vấn đắt (alias lặp, connection lồng) | Giới hạn §7 + rate limit theo lượt REST nội bộ. |
| Lệch REST | SDL là hàm của OpenAPI; test khớp file; field chạy chính handler REST. |
| Thư viện bỏ dở / đổi lớn (8.0) | Kiểu thư viện chỉ trong kernel; nâng cấp là một PR kernel. |
| Tên `snake_case` lạ với người quen GraphQL | Ghi rõ trong hướng dẫn; đổi sang camelCase sau này là phá vỡ, nên chốt từ đầu (quyết định này). |

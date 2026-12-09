# Truy vấn API bằng GraphQL

English: [`graphql.md`](graphql.md). Ví dụ dùng `curl`, với `API` là địa chỉ máy chủ (`export API=https://api.example.com`) và `TOKEN` là access token hay API key.

`POST /api/v1/graphql` là đường thứ hai vào cùng REST API: chỉ chọn field cần, đọc nhiều thứ trong một request. REST và tài liệu OpenAPI (`/api/v1/openapi.json`) vẫn là hợp đồng chính; GraphQL được chiếu từ đó lúc máy chủ khởi động, nên operation của mọi module đều có mà module không phải khai gì.

## Schema ứng với REST thế nào

- Mỗi operation JSON của module là một field, tên là `operationId`: operation `GET` là field của `Query`, `POST` / `PUT` / `PATCH` / `DELETE` là field của `Mutation`. Tên giữ `snake_case` như trường REST.
- Tham số path và query là đối số cùng tên. Thân JSON là đối số `input`.
- Header thành đối số: `Idempotency-Key` → `idempotency_key`, `If-Match` → `if_match`; lệnh cần duyệt khi AI agent gọi có thêm `approval` (`Autoxide-Approval`).
- Header `ETag` của REST ở một field gốc trả về trong `extensions.etags` của response, theo khoá trả lời của field (alias, hay tên field): `{"data": {"note": …}, "extensions": {"etags": {"note": "\"1795\""}}}`. Gửi giá trị đó trong `if_match` để chỉ sửa khi chưa ai sửa bản ghi kể từ lúc bạn đọc. Biến không gửi mà dùng trong `input` thì field đó vắng (giá trị REST giữ nguyên); gửi `null` để xoá.
- Kết quả `{"data": …}` là giá trị của field. Danh sách (`Page<T>`) là connection Relay: `first` (`limit` của REST) và `after` (`cursor` của REST), `nodes`, `edges { node cursor }`, `pageInfo { hasNextPage endCursor }`, `totalCount` (khi `count: true`). Danh sách chỉ đi tới. Kết quả `204` là `true`.
- Giá trị mà schema REST không mô tả được bằng kiểu GraphQL (nhiều dạng, map tự do) là scalar `JSON`; số 64 bit (tiền theo đơn vị nhỏ nhất) là `Int64`; UUID là `ID`.

Toàn bộ schema ở [`docs/schema.graphql`](../schema.graphql); client GraphQL cũng hỏi được máy chủ (introspection).

## Một request, nhiều lần đọc

```bash
curl -sS "$API/api/v1/graphql" -H "Authorization: Bearer $TOKEN" \
  --json '{"query":"{ organizations_list_unit_groups(first: 20) { nodes { id name } pageInfo { hasNextPage endCursor } } }"}'
```

Gửi cùng thông tin đăng nhập như REST (`Authorization: Bearer …`, header `autoxide-tenant` nếu bạn dùng). Endpoint tự nó không đòi đăng nhập; mỗi field kiểm đúng những gì endpoint REST của nó kiểm.

## Ghi

```bash
curl -sS "$API/api/v1/graphql" -H "Authorization: Bearer $TOKEN" \
  --json '{"query":"mutation($key: String) { organizations_create_unit_group(input: {name: \"North\"}, idempotency_key: $key) { id name } }","variables":{"key":"'"$(uuidgen)"'"}}'
```

Mỗi mutation một `idempotency_key` riêng và giữ lại: gửi lại cùng mutation với cùng key thì nhận đúng kết quả lần đầu, không làm hai lần ([Gọi lại an toàn](retries.vi.md)). Các field mutation chạy lần lượt theo thứ tự bạn viết.

## Lỗi

Field lỗi thành `null` và có một mục trong `errors`. `extensions.code` là `code` lỗi của REST ([Đọc lỗi](errors.vi.md)), `extensions.status` là mã trạng thái REST, các thành phần khác của problem REST đi kèm (`errors` khi đầu vào sai, `current` và `etag` khi `if_match` đã cũ, `retry_after` khi bị giới hạn tốc độ). Các field khác của request vẫn trả.

```json
{
  "data": { "organizations_create_unit_group": null },
  "errors": [
    {
      "message": "You do not have permission `organizations.groups.manage`.",
      "path": ["organizations_create_unit_group"],
      "extensions": { "code": "permission_denied", "status": 403 }
    }
  ]
}
```

Lỗi của chính request có mã riêng: `graphql_invalid_query` (sai cú pháp, field lạ, sai kiểu đối số), `graphql_too_deep`, `graphql_too_complex`, `graphql_too_many_fields`, `graphql_too_many_parts` (viết nhiều field, fragment, biến, directive và đối số hơn hai lần `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY`, tối đa 10.000, biến lớn (hay giá trị mặc định lớn) dùng lại thì tính lại theo cỡ mỗi lần, kể cả qua mỗi lần spread fragment), `graphql_name_too_long` (tên dài hơn 256 ký tự), `graphql_too_many_tokens` (hơn 65.536 tên, giá trị, dấu câu, comment và xuống dòng), `graphql_introspection_repeated` (hỏi `__schema` hay `__type` dưới hơn một tên, hay cùng một field bên trong, kể cả `__typename`, dưới hai alias: hỏi schema một lần), `graphql_operation_required` (nhiều operation mà không có `operationName`), `graphql_too_many_calls`, `graphql_response_too_large`, `graphql_budget_not_started` cho field gốc không chạy vì các field trước đã dùng hết giới hạn cỡ (chưa làm gì; gửi lại), `graphql_result_omitted` ở field gốc của mutation đã chạy nhưng kết quả quá lớn hay bị cắt (đã thực hiện; đọc lại bằng query), `request_not_started` cho field không kịp bắt đầu (chưa làm gì; gửi lại), và `request_timeout` cho field bị cắt giữa chừng (không rõ kết quả; gửi lại cùng `idempotency_key` thì nhận `idempotency_result_unknown`). Thông tin đăng nhập không còn hiệu lực (hết hạn, bị thu hồi, của khách khác) bị từ chối trước khi chạy field nào, cùng status và `code` như REST (`401`, `403`), để client làm mới token rồi gửi lại. Fragment lồng tối đa 32 tầng; phần hỏi schema (`__schema`, `__type`) lồng tối đa 16 tầng, đủ cho query introspection chuẩn của client GraphQL; câu trả lời của query chỉ hỏi schema được giữ lại và trả lại cho cùng query. Dựng câu trả lời schema chưa được giữ tính bằng 20 request vào giới hạn theo địa chỉ (hết lượt thì `429 rate_limited`; header `RateLimit` của câu trả lời đã tính lượt đó). Lỗi field lạ không gợi ý tên (xem tài liệu OpenAPI). Chỉ operation được chạy và các fragment nó dùng được kiểm; operation khác và fragment không dùng trong document bị bỏ qua. Một response có tối đa 50 lỗi (bỏ lỗi trùng, cắt câu lỗi quá dài; lỗi của field gốc luôn được giữ, đặt lên đầu), sau đó là một lỗi `graphql_too_many_errors` nêu số lỗi bị lược. Khi AI agent gọi lệnh cần người duyệt, field lỗi `approval_required` kèm `extensions.approval`; được duyệt rồi thì gửi lại đúng mutation đó, cùng đối số, cùng `idempotency_key`, thêm `approval`.

## Giới hạn

| Giới hạn | Mặc định | Cấu hình |
| --- | --- | --- |
| Số field gốc mỗi request | 20 | `AUTOXIDE_GRAPHQL_MAX_ROOT_FIELDS` |
| Độ sâu | 10 | `AUTOXIDE_GRAPHQL_MAX_DEPTH` |
| Độ phức tạp (tổng số field) | 1000 | `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY` |
| Thân request | 64 KiB | `AUTOXIDE_GRAPHQL_MAX_BODY_BYTES` |

Mỗi field gốc (và mỗi lô của một quan hệ) là một request REST: giới hạn tốc độ theo địa chỉ, theo API key và theo khách đều đếm nó như một request, và request có thông tin đăng nhập được đếm thêm một lượt khi kiểm thông tin đó. Một request gọi REST nhiều nhất 50 lần, 4 lời gọi cùng lúc, đọc về nhiều nhất 16 MiB thân REST và dựng nhiều nhất 32 MiB giá trị (mỗi object tính theo mọi field chọn trên nó và độ dài tên hay alias của field, kể cả alias và `__typename`, chữ tính theo cỡ khi viết ra JSON, kể cả phần trả lời về schema; vượt thì báo một lỗi và các field còn lại là `null`), và `data` của một response tối đa 40 MiB; fragment được đếm bao nhiêu lần dùng là bấy nhiêu lần. Giới hạn thân request cũng không bao giờ vượt `AUTOXIDE_HTTP_BODY_LIMIT_BYTES` của máy chủ. Request gộp lô (mảng JSON) bị từ chối; hãy chọn nhiều field trong một query. Không có subscription: dùng [event theo thời gian thực](realtime-events.vi.md). `AUTOXIDE_GRAPHQL=false` tắt endpoint (404 `graphql_disabled`); `AUTOXIDE_GRAPHQL_INTROSPECTION=false` giấu schema khỏi client, dù schema không nói gì mà tài liệu OpenAPI công khai chưa nói.

## Quan hệ (cho người viết module)

Module có thể thêm, trong manifest, field đi theo một id sang bản ghi của operation danh sách khác. Chúng được nạp theo lô: mọi bản ghi cha trong cùng một kết quả dùng chung một lời gọi REST cho mỗi 100 id, với permission của người gọi.

```rust
use autoxide_kernel::graphql::Relation;

Manifest::new("comments", "Comments on records.").graphql([
    // `Comment.author`: the user whose `id` is the comment's `author_id`.
    Relation::one("Comment", "author", "author_id", "auth_list_users", "ids"),
])
```

Kiểu là tên schema trong OpenAPI; operation là một `GET` có tham số query nhận danh sách id cách nhau bằng dấu phẩy. `Relation::many` thêm một danh sách (các bản ghi có thuộc tính khớp `id` của cha). Quan hệ ghi tên kiểu, operation hay tham số không có thật làm `autoxide graphql-schema` (và `cargo xtask regen`) báo lỗi.

# Chính sách tương thích

[English](COMPATIBILITY.md) · **Tiếng Việt**

Trang này nói bạn dựa vào được gì khi nâng cấp Autoxide, và cái gì có thể đổi. Áp dụng từ bản
**1.0.0**. Trước 1.0 (`0.x`), một bản minor (`0.18` → `0.19`) được phép phá vỡ mọi hợp đồng dưới
đây, kể cả HTTP API; mỗi chỗ phá vỡ được ghi ở mục **Changed** hay **Removed** của
[`CHANGELOG.md`](../CHANGELOG.md) kèm việc cần làm thay thế. Từ 1.0.0 các luật dưới đây áp trọn
vẹn: không gì trong `/api/v1` bị phá vỡ.

Autoxide đánh số theo [Semantic Versioning](https://semver.org): một số phiên bản chung cho máy chủ,
các crate Rust và SDK TypeScript.

| Bản phát hành | Ví dụ           | Được phép chứa                                                        |
| ------------- | --------------- | --------------------------------------------------------------------- |
| Patch         | `1.4.0 → 1.4.1` | Sửa lỗi và vá bảo mật. Không tính năng mới, không biến cấu hình mới phải đặt. |
| Minor         | `1.4.1 → 1.5.0` | Tính năng mới, endpoint mới, biến cấu hình mới, deprecation. Không phá vỡ. |
| Major         | `1.9.3 → 2.0.0` | Thay đổi phá vỡ, mỗi cái ghi kèm cách làm thay thế.                    |

"Phá vỡ" là mọi thay đổi khiến một client, một bản cài đặt hay một module làm đúng tài liệu không
còn chạy được nếu không sửa.

## Tóm tắt

Cam kết cố ý hẹp: những gì chương trình và bản cài đặt dùng từ bên ngoài, cộng một Rust API nhỏ để viết
module. Mọi thứ khác có thể đổi ở bản minor.

| Hạng | Gồm | Cam kết |
| ---- | --- | ------- |
| **Ổn định** | Của core và module official: REST API `/api/v1` và `docs/openapi.json` (kèm phần mở rộng và SDK sinh từ nó), mã lỗi, tool MCP, event và webhook, dòng lệnh (`docs/cli.json`), file sao lưu và file xuất, migration không phá bản đang chạy, [biến cấu hình ổn định](#cấu-hình), và [Rust API ổn định cho module](#rust-api-cho-module) | Semantic Versioning từ 1.0: chỉ phá vỡ ở bản major |
| **Thử nghiệm** | Module thử nghiệm (các module nghiệp vụ như catalog, orders, tax, bookings, và năm bộ nối nhà cung cấp; xem [`docs/MODULES.vi.md`](MODULES.vi.md)), operation / tool / event gắn experimental, GraphQL | Đổi được ở bản minor; mọi thay đổi có trong changelog |
| **Không ổn định** | Phần còn lại của kernel và testkit (`autoxide_kernel::unstable::…`), `api` Rust của mọi module, biến cấu hình nâng cao | Đổi được ở bản minor; thay đổi người dùng thấy có trong changelog |
| **Nội bộ** | Crate `autoxide-host`, bảng database, dòng log, chữ cho người đọc | Không cam kết |

## Hợp đồng ổn định gồm những gì

Mọi thứ trong mục này thuộc các module hạng **core** và **official**
([`docs/MODULES.vi.md`](MODULES.vi.md)). Module thử nghiệm không nằm trong đó (xem
[Phần không cam kết](#phần-không-cam-kết)).

### REST API và OpenAPI

Hợp đồng là `docs/openapi.json`, phục vụ ở `/api/v1/openapi.json`.

- Trong `/api/v1` không có gì bị phá vỡ, ở bất kỳ bản nào: không bỏ hay đổi tên endpoint, không thêm
  đầu vào bắt buộc, không bỏ hay đổi kiểu trường của response, không đổi nghĩa của status code.
- Thay đổi sẽ làm vỡ client thì làm thành **endpoint mới**. Endpoint cũ chạy y như cũ và được khai
  deprecated (`Manifest::deprecations`): tài liệu OpenAPI đánh dấu `deprecated`, response mang header
  `Deprecation`, `Sunset` và `Link` (RFC 9745, RFC 8594) trỏ tới endpoint thay thế.
- Endpoint deprecated chỉ bị bỏ sau **ngày sunset**, ít nhất **sáu tháng** sau bản phát hành khai
  deprecated, và không bao giờ trong một bản patch.
- Bản minor được **thêm**: endpoint, trường tuỳ chọn của request, tham số query, trường của response,
  header, và giá trị mới trong enum của response. Client phải bỏ qua trường response không biết và
  coi giá trị enum lạ là "khác".
- `/api/v2` (nếu có) chỉ xuất hiện ở bản major, và `/api/v1` vẫn chạy song song ít nhất thêm một bản
  major nữa.
- `cargo xtask api-diff` trong gate so mọi thay đổi với bản phát hành trước và đỏ khi có phá vỡ. Trước
  1.0 chỉ báo (log, tóm tắt job CI); tự đỏ lại khi phiên bản của workspace tới `1.0.0`.

### Mã lỗi

Trường `code` của lỗi (`notes.title_taken`, `validation_failed`…) là hợp đồng với chương trình.

- Mã không bao giờ đổi tên, không bao giờ dùng lại với nghĩa khác.
- Request hỏng với một mã thì sau bản minor vẫn hỏng với đúng mã đó.
- Bản minor được thêm mã mới, cho lỗi mới. Client phải xử lý mã không biết theo HTTP status.
- Câu `message`, bản dịch của nó và `errors[].detail` là cho người đọc, có thể đổi ở bất kỳ bản nào.

### Cấu hình

Các **biến cấu hình ổn định** dưới đây: tên, nghĩa và giá trị mặc định. Đó là những gì một bản cài cần
(database, secret, HTTP sau proxy, mail, file, sao lưu, log và trace, đa khách, đăng nhập, AI), và là những
biến [hướng dẫn triển khai](DEPLOY.vi.md) mô tả.

| Nhóm | Biến ổn định |
| ---- | ------------ |
| Database | `DATABASE_URL`, `DATABASE_READ_URL`, `AUTOXIDE_DATABASE_READ_CONNECTIONS`, `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` |
| Secret | `AUTOXIDE_SECRET_KEY`, `AUTOXIDE_SECRET_KEY_PREVIOUS`, `AUTOXIDE_AUTH_TOKEN_SECRET`, `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`, `AUTOXIDE_KEY_STORE` |
| Tiến trình | `AUTOXIDE_MODULES`, `AUTOXIDE_PROCESS_ROLE`, `AUTOXIDE_MIGRATE_ON_START`, `AUTOXIDE_STARTUP_TASKS`, `AUTOXIDE_JOBS_CONCURRENCY`, `AUTOXIDE_UPDATE_CHECK` |
| Quản trị viên đầu tiên | `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_FILE` |
| HTTP | `AUTOXIDE_HTTP_ADDRESS`, `AUTOXIDE_HTTP_PUBLIC_URL`, `AUTOXIDE_HTTP_CORS_ORIGINS`, `AUTOXIDE_HTTP_TRUSTED_PROXIES`, `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`, `AUTOXIDE_HTTP_API_DOCS`, `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`, `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`, `AUTOXIDE_HTTP_METRICS`, `AUTOXIDE_HTTP_METRICS_ADDRESS`, `AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`, `AUTOXIDE_HTTP_RATE_LIMIT_BURST`, `AUTOXIDE_HTTP_RATE_LIMIT_STORE` |
| Log và trace | `AUTOXIDE_LOG_LEVEL`, `AUTOXIDE_LOG_FORMAT`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` |
| Mail | `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` |
| File | `AUTOXIDE_FILES_DIR`, `AUTOXIDE_FILES_S3_BUCKET`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`, `AWS_ENDPOINT_URL` |
| Sao lưu | `AUTOXIDE_BACKUP_INTERVAL_HOURS`, `AUTOXIDE_BACKUP_KEEP`, `AUTOXIDE_BACKUP_INCLUDE_FILES` |
| Đa khách | `AUTOXIDE_TENANCY_MODE`, `AUTOXIDE_TENANCY_SQLITE_DIR` |
| Đăng nhập | `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`, `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS`, `AUTOXIDE_AUTH_SELF_REGISTRATION`, `AUTOXIDE_AUTH_PASSWORD_RESET_URL`, `AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL`, `AUTOXIDE_AUTH_INVITATION_URL`, `AUTOXIDE_AUTH_TOTP_ISSUER`, `AUTOXIDE_AUTH_PASSKEY_RP_ID`, `AUTOXIDE_AUTH_PASSKEY_ORIGINS` |
| AI | `AUTOXIDE_AI_PROVIDER`, `AUTOXIDE_AI_API_KEY` |

Mọi biến khác trong `.env.example` là biến **nâng cao**: tinh chỉnh giới hạn và thời gian, tính năng tuỳ
chọn, cấu hình của từng module. Biến nâng cao có thể đổi tên, bị bỏ hay đổi mặc định ở bản minor; mọi
thay đổi như vậy có trong changelog, và khi rẻ thì tên cũ vẫn chạy kèm cảnh báo. Đưa một biến vào danh
sách ổn định là một quyết định có ghi lại và có trong changelog.

Với biến ổn định:

- Không bỏ hay đổi tên biến trong bản minor. Khi buộc phải đổi tên, tên mới được thêm và **tên cũ
  vẫn chạy**, kèm cảnh báo trong log khởi động nêu tên mới, ít nhất một bản minor và ít nhất sáu
  tháng; tên cũ chỉ bị bỏ ở bản major. `autoxide config` và `autoxide doctor` hiện cùng cảnh báo,
  `.env.example` ghi tên cũ cạnh tên mới. Đặt cả hai tên thì tên mới thắng (giá trị khác dưới tên cũ
  được báo ra). Cảnh báo không bao giờ in giá trị.
- Giá trị mặc định làm đổi hành vi (vd giới hạn chặt hơn) chỉ đổi ở bản major, trừ khi để vá lỗ hổng
  bảo mật; khi đó changelog ghi ở mục **Security**.
- Biến mới luôn có mặc định, nên file `.env` sẵn có vẫn chạy.
- `AUTOXIDE_MODULES` theo cùng luật: trong một bản major, không module nào bị chuyển từ official sang
  experimental (việc đó sẽ tắt nó theo mặc định).

### Database và migration

- Bản mới luôn đọc được dữ liệu của bản cũ: chạy binary mới (hay `autoxide migrate up`), migration
  đưa database lên. Nâng từ **bất kỳ bản 1.x** lên bất kỳ bản 1.x mới hơn được ngay, không phải dừng
  ở từng bản minor. CI thử việc nâng cấp từ bản phát hành trước trên cả SQLite và PostgreSQL.
- Migration đã phát hành không bao giờ bị sửa; thay đổi đi bằng migration mới.
- Mọi migration có bước `down`, nên quay về được bản trước: dùng binary **mới**, chạy
  `autoxide migrate down <module> --steps <n>` cho các migration nó thêm (changelog và
  `autoxide migrate status` cho biết là những cái nào), rồi chạy binary cũ. Backup trước; đi xuống có
  thể bỏ dữ liệu mà chỉ bản mới lưu.
- SQLite và PostgreSQL đều được hỗ trợ ở mọi bản. Một bản major của PostgreSQL mà dự án PostgreSQL đã
  ngừng bảo trì có thể thôi được hỗ trợ ở một bản minor, báo trước trong changelog một bản minor.
- Bản thân các bảng **không** là hợp đồng: chúng thuộc module của mình và có thể đổi hình dạng ở bất
  kỳ bản nào. Đọc và ghi dữ liệu qua API, không bằng SQL.

### Tool MCP

Danh sách tool (`docs/mcp-tools.json`, do MCP endpoint phục vụ) theo luật của REST: tool giữ tên,
nhận mọi đầu vào nó từng nhận và trả mọi trường nó từng trả. Tool phải đổi thì làm tool mới và khai
tool cũ deprecated kèm ngày sunset (`Deprecation::tool`), ít nhất sáu tháng. Tool không bao giờ cần
permission rộng hơn trước.

### Event và webhook

Hợp đồng là `docs/events.json`, do `autoxide events-manifest` in ra và sinh từ chính khai báo của các module
(`Manifest::events`): tên mỗi event, module phát nó, phạm vi (`unit`: payload nêu `org_id`; `tenant`: không có),
permission cần để nhận, module của nó có thử nghiệm không, việc nó sắp bị bỏ, và JSON Schema của payload (`payload`, tức
`data.payload` của webhook). Module nghe event theo tên, webhook
gửi tên ở trường `type`.

- Event giữ tên và phạm vi. Payload được thêm trường **tuỳ chọn** ở bản minor, nhưng không bao giờ mất hay đổi kiểu
  một trường, không chuyển trường thành tuỳ chọn, và không thêm trường bắt buộc (event ghi trước khi nâng cấp vẫn
  được giao sau đó, không có trường mới). Bên nhận phải bỏ qua trường không biết.
- Event phải đổi (tên khác, bỏ hay đổi kiểu trường, phạm vi khác) thì phát dưới **tên mới** có hậu tố phiên bản
  (`orders.order_placed_v2`), song song với event cũ. Event cũ được khai sắp bỏ trong module
  (`EventInfo::deprecated(since, successor)`) và vẫn được phát, payload như cũ, tới bản major kế tiếp.
  `docs/events.json` và `GET /api/v1/webhooks/events` ghi việc sắp bỏ và event thay thế; hãy đăng ký event thay thế.
- Bản thân request webhook (phần `webhooks` của `docs/openapi.json`: thân đã ký với `type`, `timestamp`, `sandbox`,
  `data`, và các header `webhook-*`) theo luật của response: được thêm trường và header, không bao giờ bỏ, chuyển
  thành tuỳ chọn hay đổi kiểu.
- `cargo xtask api-diff` so `docs/events.json` và phần `webhooks` với bản phát hành trước: bỏ event (kể cả đã khai
  sắp bỏ), đổi phạm vi, đổi payload trái luật trên, bỏ schema payload, bỏ hay đổi kiểu trường của thân webhook, hay bỏ
  header là phá vỡ. Trước 1.0 chỉ báo; từ 1.0 phá vỡ làm gate đỏ.
- Mọi event của kernel và của module core, official có schema payload. Event của module thử nghiệm còn có thể có
  `payload: null` (trường bên trong chưa có hợp đồng), và đổi payload của event thử nghiệm chỉ là cảnh báo.

### Phần mở rộng OpenAPI

Ngoài schema, chương trình còn dựa vào các phần mở rộng này của operation trong `docs/openapi.json`, và `api-diff`
kiểm chúng như phần còn lại của operation:

| Phần mở rộng | Nghĩa | Phá vỡ |
| ------------ | ----- | ------ |
| `x-public: true` | Gọi được khi chưa đăng nhập | Bỏ nó |
| `x-buyers: true` | Người mua đã đăng nhập gọi được | Bỏ nó |
| `x-approval` | Lệnh của AI agent chờ người duyệt | Thêm nó |
| `x-idempotency: "required"` | Bắt buộc header `Idempotency-Key` | Thêm nó |
| `x-stability: "experimental"` | Ngoài chính sách này | Thêm vào operation ổn định |
| `x-permissions` | Permission cho phép gọi | Mọi thay đổi được báo để rà |
| `x-sunset` | Ngày sunset của operation deprecated | — |

`x-autoxide-filters` và `x-autoxide-list` lặp lại tham số query (đã kiểm như tham số); `x-data-class` và
`x-autoxide-untrusted` là nhãn dữ liệu cho người và agent, không phải hợp đồng. Thay đổi của operation, tool hay event
thử nghiệm chỉ được báo dạng cảnh báo.

### Dòng lệnh

Hợp đồng là `docs/cli.json`, do `autoxide cli-manifest` in ra và sinh từ chính khai báo của các lệnh:
mọi lệnh và lệnh con, mọi tuỳ chọn và tham số vị trí (tên, dạng ngắn, bí danh, vị trí, có bắt buộc hay
nhận giá trị không, các giá trị nhận được, giá trị mặc định, biến môi trường nó đọc) và các mã thoát cùng
ý nghĩa. Đầu ra của tuỳ chọn `--json` cũng thuộc hợp đồng.

- Lệnh, tuỳ chọn và mã thoát theo luật như cấu hình: thêm ở bản minor, bỏ hay đổi chỉ ở bản major. Tuỳ
  chọn đổi tên giữ tên cũ làm bí danh.
- Bản minor không bao giờ thêm tham số bắt buộc vào lệnh đã có, không đổi giá trị mặc định, vị trí tham
  số, hay việc một tuỳ chọn có nhận giá trị không, và không thôi nhận một giá trị.
- Mã thoát: `0` (thành công), `1` (hỏng lúc chạy), `2` (cấu hình sai hay gõ sai dòng lệnh), thêm `3`
  cho `upgrade` (xong trừ vài database của khách) và `64` cho `task` (sai tên lệnh hay tham số). Mã thoát
  giữ nguyên nghĩa.
- Lệnh và tuỳ chọn ẩn, chữ của `--help` và mọi chữ in ra cho người đọc có thể đổi.
- `cargo xtask api-diff` so `docs/cli.json` với bản phát hành trước như với HTTP API: trước 1.0 chỉ báo
  phá vỡ; từ 1.0 phá vỡ làm gate đỏ.

### File sao lưu và file xuất dữ liệu

File Autoxide ghi ra cho bạn giữ: thư mục sao lưu của `autoxide backup` (và job sao lưu định kỳ) và file
xuất dữ liệu của một khách (`exports/<id>.jsonl`, tải qua `/api/v1/tenant/exports`).

- **Mỗi file ghi số phiên bản định dạng của nó.** Bản sao lưu có `"format": N` trong `backup.json`; file
  xuất bắt đầu bằng dòng đầu `{"format": "autoxide-tenant-export", "version": N, "tenant_id": …,
  "created_at": …}`.
- **Bản mới đọc được mọi file cũ.** Bản 1.x nào cũng khôi phục được bản sao lưu do mọi bản 1.y trước nó
  làm (khôi phục đưa dữ liệu lên bằng migration, như khi nâng cấp). Gặp bản sao lưu có số định dạng mới
  hơn số nó biết thì dừng trước khi chạm database đích và nêu bản đã ghi nó.
- Số định dạng chỉ tăng khi bộ đọc đang có không đọc được file nữa. Thêm trường vào `backup.json` hay dòng
  đầu của file xuất không đổi số; bộ đọc bỏ qua trường nó không biết.
- **Bố cục** là hợp đồng: `backup.json`, `database.sqlite` và `files/` trong bản sao lưu; dòng đầu và mỗi
  dòng một `{"table": …, "row": {…}}` trong file xuất (id là chuỗi UUID, thời điểm RFC 3339, ngày
  `YYYY-MM-DD`, byte base64). **Bảng và cột** bên trong thì không: chúng theo luật ở
  [Database và migration](#database-và-migration).
- Test giữ lời hứa này: một bản sao lưu mẫu nhỏ và một file xuất mẫu của mỗi định dạng nằm trong repo
  (`crates/app/fixtures/`, `crates/kernel/fixtures/`), không bao giờ sửa sau khi phát hành, và mọi bản phát
  hành phải đọc được chúng.
- Bản sao lưu chỉ khôi phục được bằng đúng bản đã làm ra nó hay bản mới hơn; quay về bản cũ hơn đi qua
  `autoxide rollback`, không qua bản sao lưu cũ.

### Rust API cho module

Với người viết module ở repo riêng ([hướng dẫn](guides/writing-a-module.vi.md)), hợp đồng là một phần
**nhỏ** của Rust công khai: thứ module cần để tự khai báo, phục vụ endpoint, lưu dữ liệu và phản ứng với
event. Đó đúng là phần `examples/external-module` dùng, không hơn:

| Đường | Mục ổn định |
| ----- | ----------- |
| `autoxide_kernel::module` | `Module`, `Manifest`, `StartContext`, `DormantContext`, `Later`, `Stability` |
| `autoxide_kernel::error` | `Error` và các hàm tạo |
| `autoxide_kernel::access` | `Principal` (và `PrincipalSnapshot`), `Permission`, `Risk` và các kiểu phạm vi dùng khi kiểm permission (`Realm`, `Scope`, `Grant`, `OrgTarget`, `ActorKind`, `AccessPath`) |
| `autoxide_kernel::db` | `Record` (derive), `Queries`, `Find`, `Col`, `Expr`, `Cond`, `Insert`, `Update`, `Delete`, hàm tổng hợp (`count`, `sum`…), các handle `TenantDb`, `TenantTx`, `ControlPlane`, `AllTenants` và thứ chúng trả, `Executor` |
| `autoxide_kernel::migration` | `Migration`, `Plan`, `Table`, `Alter`, `Index`, `ForeignKey`, `DataStep`, `schema`, `ModuleMigrations`, `HelperTable`, nâng cấp dữ liệu (`DataUpgrade`, `UpgradeContext`) |
| `autoxide_kernel::pagination` | `Page`, `PageQuery`, `NaturalOrderPageQuery`, `SortChoicePageQuery` |
| `autoxide_kernel::response` | `Data`, `Created` |
| `autoxide_kernel::http` | `#[endpoint]`, `routes!`, `Routes`, `Endpoint`, `Deprecation`, `OpenApiDocument`, derive `Schema`, `Params`, `Validate`, `ValidJson`, các extractor (`Path`, `Query`, `Body`, `State`, `Headers`, `ClientInfo`) và kiểu trả (`NoContent`, `Download`, `Redirect`, `Queued`) |
| `autoxide_kernel::event` | `Outbox`, `Event`, `EventInfo`, `Subscription`, `EventHandler`, `Delivered`, `outbox_migration` |
| `autoxide_kernel::job` | `JobQueue`, `EnqueueOptions`, `Job`, `JobRegistration`, `JobHandler`, `JobContext`, `Schedule` |
| `autoxide_kernel::mcp` | khai tool, prompt, resource (`Tool`, `Prompt…`, `McpResource`, `NoInput`, `PageInput`, `Deleted`) |
| `autoxide_kernel::config` | `Setting`, `ConfigReader`, `Invalid`, `parse_in_range`, `parse_bool`, `DatabaseBackend` |
| `autoxide_kernel::i18n` | khai bản dịch |
| `autoxide_kernel::tenancy` | `TenantContext`, `TenantId`, `OrgId`, `OrgTree`, `root_of`, `TenantSeed`, `TenantSetting`, `TenantSettings`, `SettingValue`, `parsed_setting`, `migration` (nâng bảng lên khoá theo khách) |
| `autoxide_kernel::{privacy, version, time, money, secret}` | `PersonalData`, `DataProcessors` (`Processor`); ETag (`IfMatch`); `Timestamp`, `Date`, `Duration`, `TimeZone`; `Money`; `SecretKey` |
| `autoxide_testkit` | `TestDatabase`, `TestApp`, bộ dựng request, bản giả của hợp đồng ổn định |
| `autoxide` | `Autoxide` |

Mọi thứ công khai khác của `autoxide-kernel` và `autoxide-testkit` là **không ổn định**, và `api` Rust
của mọi crate module (kể cả core và official) không phải hợp đồng: dùng module qua REST API, tool MCP và
event của nó. Trước 1.0, các mục không ổn định chuyển vào `autoxide_kernel::unstable::…` (xem
[Các hạng hợp đồng](#các-hạng-hợp-đồng-của-rust-api)); tới lúc đó, bảng trên là cam kết, dù hôm nay mục
nằm ở đường nào.

Luật, theo [hướng dẫn SemVer của Cargo](https://doc.rust-lang.org/cargo/reference/semver.html):

- Thay đổi phá vỡ (bỏ hay đổi tên thứ công khai, đổi chữ ký hàm, thêm method bắt buộc vào trait mà
  không có mặc định, …) chỉ có ở bản **major**.
- Trước khi bị bỏ, một thứ được đánh dấu `#[deprecated]` kèm ghi chú nêu thứ thay thế, ít nhất một bản
  minor.
- Tính năng mới cho module đến dưới dạng hàm builder mới của `Manifest` hay hàm đăng ký mới của
  `StartContext` (xem [Khai báo module](MODULE_GUIDE.vi.md#khai-báo-module)), nên module sẵn có biên dịch
  được mà không phải sửa.
- `cargo-semver-checks` so `autoxide-kernel`, `autoxide-testkit` và `autoxide` với bản phát hành trước ở mọi pull
  request chạm vào chúng và ở mọi pull request phát hành; từ 1.0, phá vỡ ở các đường trong danh sách thì kiểm tra đỏ
  (mục ngoài danh sách nằm ngoài cam kết).
- Thư viện bên thứ ba ra phiên bản lớn mới **không** buộc Autoxide ra bản major, và không buộc
  module phải sửa code. Module chạm database, HTTP, OpenAPI, kiểm đầu vào, migration và thời gian qua
  các lớp riêng của kernel (`autoxide_kernel::db`, `http`, `migration`, `time`…), và phần công khai
  hạng ổn định của kernel và testkit không có kiểu nào của các thư viện nằm dưới các lớp đó
  (`sea-orm`, `sea-query`, `sqlx`, `axum`, `http`, `tower`, `utoipa`, `validator`, `jiff`,
  `async-trait`). Một trong số đó lên phiên bản lớn mới thì chỉ kernel sửa. Chỉ nhóm nhỏ thư viện
  *từ vựng* (`serde`, `serde_json`, `uuid`, `tokio`, `tracing`, `futures-core`, `bytes`) được xuất
  hiện trong hợp đồng; một trong số đó lên phiên bản lớn mới (hiếm: `serde` 2) là thay đổi thư viện
  duy nhất tính là phá vỡ. Bảng ở
  [`docs/MODULE_GUIDE.vi.md`](MODULE_GUIDE.vi.md#độ-ổn-định-của-hợp-đồng-module).
- Tới 1.0, các module đang được chuyển sang các lớp đó và đường cũ vẫn còn; `cargo xtask check` (và
  `cargo autoxide check` cho module ở repo riêng) chặn module phụ thuộc thẳng vào thư viện kernel đã bọc, trừ
  các module còn trong danh sách chờ chuyển. 1.0 chỉ phát hành khi mọi module đã chuyển xong. Module của bạn viết
  cho 0.21 làm theo [`UPGRADING-1.0.vi.md`](UPGRADING-1.0.vi.md); `cargo autoxide upgrade` làm phần sửa máy móc.
- Phiên bản Rust tối thiểu theo bản Rust ổn định gần đây (`rust-toolchain.toml`). Nâng nó chỉ ở bản
  minor, không bao giờ ở bản patch, và có ghi trong changelog.

#### Các hạng hợp đồng của Rust API

Phần Rust công khai chia ba hạng. Chỉ hạng đầu chịu các luật ở trên.

| Hạng | Ở đâu | Cam kết |
| ---- | ----- | ------- |
| **Ổn định** | Các mục liệt kê ở [Rust API cho module](#rust-api-cho-module) | Semantic Versioning từ 1.0: chỉ phá vỡ ở bản major, có `#[deprecated]` trước ít nhất một bản minor |
| **Không ổn định** | `autoxide_kernel::unstable::<mô-đun>`, sau Cargo feature `unstable` của kernel (tắt mặc định): mọi mục công khai khác của kernel và testkit | Đổi được ở bất kỳ bản minor nào; mọi thay đổi có trong changelog. Module dùng nó phải bật feature, nên thấy rõ mình dựa vào gì |
| **Nội bộ** | Crate `autoxide-host`: thứ chỉ binary `autoxide` dùng (cài đặt log, bộ thu Prometheus và `/metrics`, xuất trace, và `autoxide_host::{backup, config, module, transfer, migration, tenancy, http}`: sao lưu và khôi phục, cấu hình log / trace của binary và `.env.example` sinh ra, chọn module cho một tiến trình, chép dữ liệu giữa các database, khoá và rollback migration, quản lý placement cùng migration và nâng cấp của chúng, phục vụ app HTTP). Bảy phần sau là code chính kernel cũng chạy, nên nằm trong kernel sau Cargo feature `host` (`autoxide_kernel::host::…`) mà chỉ `autoxide-host` bật (cùng testkit, qua feature `testing`, cho riêng nó) | Không cam kết: module không được phụ thuộc, không được viết `autoxide_kernel::host` (`cargo autoxide check`, luật `host-tier`) |

Hạng không ổn định gồm hợp đồng của bộ nối nhà cung cấp (`einvoice`, `zns`, `voice`, `sms`, `push`, `payment`), tính
năng chưa chốt hình dạng (`blocks`, `analytics`, `report`, `automation`, `custom_fields`, `sync`, các công cụ vận hành như
`find`, `suggest`, `summary`, `work`, `tags`, `bulk`…) và
(mọi phần đa khách ngoài danh sách ổn định — `unstable::tenancy`: quản trị khách và trạng thái khách, `DEFAULT_TENANT`, placement, `DatabaseRegistry`, tách / gộp khách (`Relocation`), thiết lập theo cây tổ chức, `SiteLinks`, sandbox, phân phối, dời khách, tên miền, site, link token; `TenantDirectory` — cửa sang khách khác, xem [Cách ly khách](#cách-ly-khách-trong-rust-api); của hợp đồng module — `unstable::module`: sổ `Modules`, phần cấu hình client, `navigation`; của cấu hình — `unstable::config`: `Config` của kernel, `ConfigSource`, lỗi cấu hình và kiểu giá trị như `IpRange`) và các dịch vụ dùng chung chưa chốt hình dạng: `ai`, `accounts`, `identity`, `mail`, `storage`, `provider`, `resource`, `entitlement`, `search`, `antispam`, `throttle`, `tokens`, `net`, `ip_hash`, `idempotency`, `upload`, `numbering`, `reference`, `task`, `doctor` và các giá trị dùng chung `template`, `decimal`, `csv`, `email`, `slug`, `phone`, `public_url` (cả đường chuyển, ví dụ `autoxide_kernel::unstable::search`; bản giả của `ai` là `autoxide_testkit::ai`, sau feature `unstable` của testkit). Của `http`, `access` và `mcp` chỉ phần ở bảng trên là ổn định: `unstable::http` giữ phần dựng app (`build`, `Extras`, `AppRouter`, `lint`), header cache và tải xuống, upload, thân thô và webhook; `unstable::access` giữ danh mục permission, dual control, `Authenticator` mà module đăng nhập công bố, truy cập OAuth, step-up, chia sẻ và `PostingVerifier`; `unstable::mcp` giữ tool chạy nền và tool cũ. Phần phục vụ app (`serve`, route health) là nội bộ (`autoxide_host::http`). Các đường dữ liệu giữ phần ổn định tại chỗ, phần còn lại chuyển: SQL viết tay (`unstable::db::SqlQueries` cho mọi handle hàm `sql(…)`; `Sql`, `FromRow`, `QUERY_TIMEOUT`), chạy migration (`unstable::migration::Migrator` và lỗi của nó), danh mục event, bộ phát và luồng event (`unstable::event`), worker của hàng đợi job, `JobRecord`, `runs` và `backlog` (`unstable::job`); handle chỉ dành cho test là `autoxide_testkit::{all_tenants, control_plane}`. Danh sách đủ ở
[`docs/research/kernel-contract-1-0.md`](research/kernel-contract-1-0.md#21-phân-loại-70-mô-đun-hiện-có) (§2.1); trước 1.0 mọi mục khác ngoài danh sách ổn định cũng chuyển vào đây (kiểm kê ở
[`docs/research/stable-surface-1.0.md`](research/stable-surface-1.0.md)). Đưa một mục lên hạng ổn định là một quyết
định có ghi lại. Trong [`Manifest`](MODULE_GUIDE.vi.md#khai-báo-module), khái niệm
thử nghiệm khai qua `Manifest::unstable`.

Dùng hạng không ổn định: bật feature cho kernel (và cho testkit nếu dùng bản giả của hợp đồng thử nghiệm như
`FakeSmsSender`, `FakePaymentGateway` hay `FakeTextModel`), rồi viết đường `unstable::`:

```toml
[dependencies]
autoxide-kernel = { version = "…", features = ["unstable"] }

[dev-dependencies]
autoxide-testkit = { version = "…", features = ["unstable"] }
```

```rust
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::Site;
```

Không bật feature thì các đường này không có, và các mục ổn định nhận hay trả kiểu thử nghiệm (`Manifest::unstable`, các
hàm lấy registry thử nghiệm của `StartContext`…) cũng không được biên dịch. Từ 0.22, `cargo semver-checks` chạy với
feature mặc định nên hạng không ổn định nằm ngoài báo cáo của nó; `cargo xtask stable-signatures` kiểm không mục ổn định nào
lộ kiểu thử nghiệm hay kiểu của thư viện kernel bọc (`crates/cli/wrapped-libraries.txt`) ở các mục thuộc `xtask/stable-surface.txt`. Phần dùng chung của các lệnh sinh dữ
liệu đo chuyển từ `autoxide_kernel::bench_seed` sang `autoxide_testkit::bench_seed`. Đường cũ liệt kê trong changelog ở
mục **Breaking (Rust)**.

Hạng của **module** (`official` / `experimental`, [`docs/MODULES.vi.md`](MODULES.vi.md)) tách khỏi hạng của API kernel;
Rust `api` của crate module không thuộc cam kết.

Enum và struct công khai của hạng ổn định có thể còn lớn thêm mang `#[non_exhaustive]` (dựng struct bằng hàm dựng, thêm
nhánh `_ =>` khi `match` enum); thêm biến thể hay trường cho chúng không phải phá vỡ. Hiện đã làm cho hợp đồng module
(`Stability`, `SelectionError`, `InactiveModule`, `DormantModule`; `Manifest` không có trường công khai) và một số kiểu
vận hành; phần còn lại của hạng ổn định được gắn, kèm phép kiểm trong `cargo xtask check`, trước 1.0.

#### Cách ly khách trong Rust API

Module chạm dữ liệu của khách nó được trao qua `tenant.db()`, và bảng control-plane của chính nó qua `ControlPlane`. Mọi
thứ rộng hơn đi qua một cửa có tên riêng:

- quét mọi khách trên database điều khiển: `ControlPlane::sweep_all_tenants`; trên database mà job của cả database đang
  chạy: `JobContext::sweep_all_tenants` (job của một khách bị từ chối). Cả hai nhận lý do `CrossTenant` mà module khai
  (xem dưới; với job là module của loại job), mỗi lần được đếm ở `kernel_all_tenant_queries{module}`;
- data upgrade viết lại dòng của mọi khách theo thiết kế, như migration: `UpgradeContext::sweep_all_tenants`, với lý do
  `CrossTenant` mà module của upgrade khai (test nạp bằng `UpgradeContext::declared_by`);
- mở khách khác, khách nền tảng, mọi khách, mọi database hay mọi kho file: `unstable::tenancy::TenantDirectory`
  (`open_other_tenant`, `platform_tenant`, `every_tenant`, `every_database`, `shared_file_store`, `every_file_store`),
  lấy bằng `context.kernel::<TenantDirectory>()` hay `DormantContext::tenants()`. Mỗi lời gọi nhận một lý do `CrossTenant`
  (`autoxide_kernel::tenancy::CrossTenant`: khoá `<module>.<lý do>` và một câu) mà module khai trong
  `Manifest::cross_tenant`; lý do chưa khai bị từ chối khi lời gọi chạy, và mỗi lần dùng được đếm ở
  `kernel_cross_tenant_access_total{module, kind}`.

Dựng hay sửa `TenantContext`, dựng `JobContext` (`for_tenant`, `for_database`; không nhận lý do nào tới khi
`declared_by(&manifest)` nạp manifest của chính module sở hữu job), và dựng tay `TenantDirectory`
(`autoxide_testkit::tenant_directory`, `TestApp::tenant_directory`: chỉ nhận lý do của manifest được trao) chỉ mở cho
test kit (feature `testing`). Mở database (`Database::connect`), kết nối thô của nó (`read`, `write`, `begin_write`,
`begin_snapshot`, `database::statement`) và cấu hình database (`DatabaseConfig::read`, `DatabaseUrl::expose`,
`ConfigSource::load` / `get`, `unstable::config::Config::read`) chỉ mở cho binary và test kit (feature `host`), kể cả khi
module bật `unstable`. Module tự khai một `Setting` trùng tên biến của kernel (`DATABASE_URL`) vẫn đọc được nó: đó là
việc cố ý, ngoài điều được hứa ở đây. `cargo autoxide check` build từng module một mình
(`cargo check --lib`), nên module dùng các mục đó sẽ hỏng cả khi workspace bật feature cho test.

Còn mở trước 1.0 (đang làm, xong thì các dòng này bỏ đi): `unstable::tenancy::DatabaseRegistry` và
`DormantContext::tenancy()` còn trao cả sổ khách, `ControlPlane::all_tenants_in` và `JobContext::database` còn chạm database
thô (và `unstable::throttle::Throttle::purge` còn nhận nó), `ControlPlane::all_tenants`, `JobContext::all_tenants` và
`UpgradeContext::all_tenants` còn nhận lý do tự do thay vì `CrossTenant` đã khai (`sweep_all_tenants` của mỗi bên đã
nhận), và `unstable::tenancy::resolve_link_token` còn nhận cả sổ khách (`TenantDirectory::resolve_link_token` nhận lý do
đã khai). Code mới dùng `TenantDirectory`; phần còn lại rời API cho module trước 1.0.

**Điều này không hứa.** Các luật trên giữ module không chạm dữ liệu khách khác do sơ ý, và làm việc cố ý xuyên khách hiện
rõ (lời gọi có tên, lý do đã khai, số đo, danh sách được rà ở mỗi thay đổi). Chúng không phải sandbox: module chạy trong
tiến trình máy chủ với quyền của máy chủ, nên module viết ra để phá vẫn đi vòng được (đọc biến môi trường của tiến trình,
tự mở kết nối). Chỉ chạy module bạn tin. Chạy mã không tin cậy trong vùng cách ly là plugin WebAssembly, dự kiến sau 1.0.

### SDK TypeScript và Python

Các SDK (`sdk/typescript`, `sdk/python`) sinh từ `docs/openapi.json` và mang cùng số phiên bản. Chúng theo
luật của REST: bản minor thêm method và trường tuỳ chọn; method hay kiểu chỉ biến mất ở bản major. Endpoint
deprecated vẫn ở trong SDK tới ngày sunset. Trong SDK Python, tên của kiểu sinh cho object lồng (vd
`OrderShipTo`) không ổn định: dùng kiểu mang tên trong `docs/openapi.json`, hoặc không ghi kiểu.

## Phần không cam kết

Những thứ sau có thể đổi ở bất kỳ bản nào, kể cả bản patch khi đó là sửa lỗi:

- **Module thử nghiệm** (hạng `experimental` trong [`docs/MODULES.vi.md`](MODULES.vi.md), tắt theo
  mặc định): endpoint, tool, event, cấu hình và Rust API của chúng có thể đổi giữa các bản minor, kể cả
  thay đổi phá vỡ. Mọi thay đổi đều có trong changelog, và việc chuyển dữ liệu của chúng sang bản mới
  được mô tả trong ghi chú nâng cấp khi cần làm tay.
- Thứ được đánh dấu **experimental** ở chỗ khác: operation OpenAPI có `"x-stability":
  "experimental"`, tool MCP có `"stability": "experimental"`, và tính năng mà tài liệu ghi
  "experimental".
- **Biến cấu hình nâng cao**: mọi biến của `.env.example` không có trong [danh sách ổn định](#cấu-hình).
- **GraphQL** (`/api/v1/graphql`): chiếu từ các operation REST, nhưng tên field và giới hạn có thể đổi ở
  bản minor. Chương trình cần cam kết thì dùng REST.
- `api` Rust của mọi crate module, kể cả module core và official.
- Hạng không ổn định và hạng nội bộ của Rust API (xem [Các hạng hợp đồng của Rust
  API](#các-hạng-hợp-đồng-của-rust-api)).
- Phần Rust không công khai: `pub(crate)` và thứ riêng tư, thứ có `#[doc(hidden)]`, và mọi thứ trong
  crate module ngoài `api` và `module(…)`. Module mẫu `notes` và crate `xtask` hoàn toàn không thuộc
  hợp đồng.
- Dòng log: định dạng, câu và trường. Tên và nhãn của số đo (metric) được ghi trong changelog khi đổi
  nhưng không bị đóng băng.
- Chữ cho người đọc: `message` của lỗi, bản dịch, mô tả trong OpenAPI và MCP, đầu ra CLI không có
  `--json`, chữ của `--help`.
- Bảng, cột và index của database (xem trên), thứ tự phần tử ở chỗ API không hứa thứ tự, và số đo
  hiệu năng.

## Nền tảng được hỗ trợ

Những thứ dự án build, test và sửa lỗi cho. Ngoài danh sách này Autoxide có thể vẫn chạy, nhưng CI không test và lỗi
chỉ xảy ra ở đó có thể không được sửa. `autoxide doctor` báo bản database nó thấy (bước `database_version`) và cảnh
báo khi bản đó ngoài danh sách; máy chủ vẫn khởi động.

### Database

| Database   | Được hỗ trợ                                           | CI test                                            |
| ---------- | ----------------------------------------------------- | -------------------------------------------------- |
| PostgreSQL | 16, 17, 18, 19 — các bản major dự án PostgreSQL còn bảo trì, từ 16 trở lên; **khuyến nghị 19** | 16 ở mọi pull request; 16, 18 và 19 ở mỗi lần push `main` (nên trước mỗi bản phát hành) và mỗi đêm |
| SQLite     | 3.45 trở lên                                          | SQLite nhúng sẵn trong binary (3.54)               |

- **Chính sách PostgreSQL.** Bản major mới của PostgreSQL được thêm ở một bản minor khi gate đầy đủ xanh trên nó; CI
  test mọi bản major được hỗ trợ (hiện là 16, 18 và 19; bản cài mới nên dùng 19). Một bản major chỉ bị bỏ sau khi
  [dự án PostgreSQL](https://www.postgresql.org/support/versioning/) ngừng bảo trì nó (PostgreSQL 16: tháng 11/2028),
  báo trước trong changelog một bản minor; `doctor` cảnh báo từ ngày đó. Tự nâng PostgreSQL (`pg_upgrade`, dump rồi
  restore) không cần Autoxide làm gì.
- **SQLite.** Binary và image chính thức nhúng sẵn SQLite, nên bản SQLite không phụ thuộc hệ điều hành. Chỉ bản bạn tự
  build nối với SQLite của hệ điều hành mới có thể cũ hơn; bản build đó không được test.
- Dịch vụ PostgreSQL được quản lý (và proxy tương thích như PgBouncer ở chế độ session) chạy được khi nói giao thức
  PostgreSQL của một bản major được hỗ trợ; sản phẩm chỉ giống PostgreSQL thì không được hỗ trợ.

### Hệ điều hành và kiến trúc CPU

| Sản phẩm                        | Nền tảng                                                                     |
| ------------------------------- | ---------------------------------------------------------------------------- |
| Image Docker                    | `linux/amd64`, `linux/arm64` (nền Debian 13, distroless)                     |
| Binary Linux                    | `x86_64` và `aarch64` (`*-unknown-linux-gnu`), glibc 2.41 trở lên (Debian 13, Ubuntu 25.04 trở lên) |
| Binary macOS                    | Apple silicon (`aarch64-apple-darwin`) và Intel (`x86_64-apple-darwin`), macOS 11 trở lên |
| Binary Windows                  | `x86_64-pc-windows-msvc`, Windows 10 / Server 2016 trở lên; chưa ký số        |
| Build từ mã nguồn               | mọi target mà [MSRV](#phiên-bản-rust-tối-thiểu-msrv) hỗ trợ ở Rust tier 1 hoặc 2 có `std` |

- Máy chủ production: dùng image hoặc binary Linux. Binary macOS và Windows dành cho phát triển và dùng thử; CI phát
  hành build chúng, nhưng bộ test chạy trên Linux.
- Linux cũ hơn (glibc dưới 2.41) thì dùng image, hoặc build từ mã nguồn trên chính máy đó.
- Một nền tảng chỉ bị bỏ ở một bản minor, báo trước trong changelog một bản minor.

## Build từ mã nguồn

### Phiên bản Rust tối thiểu (MSRV)

MSRV là `rust-version` trong `Cargo.toml` gốc của workspace (hiện là bản phát hành liền trước toolchain được ghim trong
`rust-toolchain.toml`). Chính sách:

- Repo build được và các crate thư viện biên dịch được với MSRV; CI có một job build workspace bằng đúng phiên bản đó,
  nên một tính năng ngôn ngữ mới không lọt vào mà không ai biết.
- Toolchain được ghim (`rust-toolchain.toml`, dùng bởi người phát triển, CI và image Docker) mới hơn MSRV và đi theo Rust
  stable; MSRV chỉ được nâng khi một dependency hay một tính năng cần, không bao giờ trong bản patch, và việc nâng được
  ghi trong changelog.
- Module ở repo khác cần ít nhất MSRV. Ví dụ module ngoài dùng cùng `rust-version` (`cargo xtask check` kiểm).

### Cargo feature

Bản build mặc định có đủ mọi feature mà một máy chủ production cần. Các feature tuỳ chọn:

| Crate                | Feature            | Làm gì                                                              | Trong bản phát hành | Hợp đồng |
| -------------------- | ------------------ | ------------------------------------------------------------------- | ------------------- | -------- |
| `autoxide`           | `avif`             | Ảnh thu nhỏ AVIF (`AUTOXIDE_MEDIA_AVIF`); kéo bộ mã hoá `rav1e`      | Tắt                 | Ổn định  |
| `autoxide`           | `bench-seed`       | `task <module>.bench_seed` sinh dữ liệu mẫu để đo                    | Tắt                 | Không    |
| `autoxide-kernel`    | `permission-audit` | Chỉ cho test: dựng route không có lớp permission để rà soát          | Tắt                 | Không    |
| các crate module     | `testing`          | Đồ phụ trợ test module dùng chung với `autoxide-testkit`             | Tắt                 | Không    |
| các crate module     | `bench-seed`, `avif` | Chuyển tiếp từ các feature của `autoxide` ở trên                   | Tắt                 | Như trên |

"Không" nghĩa là nằm ngoài cam kết tương thích: không bao giờ bật trong ứng dụng. Feature chỉ cộng thêm; feature mới
không bao giờ đổi bản build mặc định.

### Build tái lập

Image phát hành được build với mục tiêu cùng mã nguồn cho ra cùng binary. Đây là mục tiêu: chưa có test tự động nào build hai lần
rồi so sánh, nên đừng dựa vào việc giống từng byte. Những gì đã có:

- `Cargo.lock` được commit và mọi bản build phát hành dùng `--locked`; toolchain được ghim (`rust-toolchain.toml`,
  `RUST_VERSION` của Docker) và image nền ghim theo digest.
- Dockerfile build trong một thư mục cố định và truyền `--remap-path-prefix` để không đường dẫn build nào lọt vào
  binary; `SOURCE_DATE_EPOCH` (thời điểm commit của bản phát hành) dùng cho mọi mốc thời gian, kể cả file nén phát hành
  (xếp theo tên, chủ sở hữu và thời gian sửa cố định).
- Để so một bản phát hành với bản build của bạn: build lại từ tag bằng cùng Dockerfile, chép `/usr/local/bin/autoxide` ra khỏi
  image của bạn, giải nén file nén phát hành (`tar -xzf autoxide-X.Y.Z-<target>.tar.gz`) rồi so `sha256sum` của hai file
  `autoxide`. (`SHA256SUMS` liệt kê các file nén, không phải binary bên trong.) Khác nhau chưa phải bằng chứng bị sửa đổi: digest
  image nền hay kiến trúc đích khác cũng làm binary khác. [`docs/VERIFYING.vi.md`](VERIFYING.vi.md) chỉ cách kiểm chữ ký và
  attestation, là cách kiểm được hỗ trợ.

### Bảng kê vật liệu phần mềm (SBOM)

Mỗi bản phát hành kèm hai danh sách những gì nằm bên trong:

- **Crate Rust trong binary.** Binary được build bằng `cargo auditable`, công cụ nhúng đúng danh sách dependency vào file
  thực thi. Các công cụ như `cargo audit bin autoxide`, Syft, Trivy hay Grype đọc được, nên máy quét lỗ hổng thấy các crate
  Rust kể cả trong binary đã strip.
- **File CycloneDX.** `autoxide.cdx.json` (CycloneDX 1.5, sinh từ `Cargo.lock` bằng `cargo cyclonedx`) được đính kèm
  GitHub Release và có attestation; image còn mang một SBOM SPDX (`sbom.spdx.json`).

## Hỗ trợ

Từ 1.0 mỗi phiên bản major có hỗ trợ dài hạn:

- Bản minor mới nhất nhận mọi bản sửa; bản minor trước nhận vá bảo mật **3 tháng** sau khi bản minor kế tiếp ra; khi có
  bản major mới, bản minor cuối của major trước nhận vá bảo mật **6 tháng**. Bản cũ hơn không được vá. Bảng ở
  [`SECURITY.vi.md`](../SECURITY.vi.md#phiên-bản-được-vá).
- **Vá ngược.** Bản sửa làm trên `main` trước. Với dòng cũ còn được hỗ trợ, người duy trì cherry-pick nó vào nhánh
  `release/X.Y` cắt từ tag `vX.Y.Z` mới nhất của dòng đó, phát hành thành bản patch kế tiếp (`X.Y.Z+1`) chỉ chứa bản sửa
  đó, sau khi chạy gate đầy đủ trên cả hai database. Bản patch không bao giờ chứa tính năng mới, cài đặt mới bắt buộc
  hay thay đổi hợp đồng, nên cài riêng được an toàn.
- Tương thích **database** giữa các phiên bản (nâng từ bản nào được, bước tay nào cần) ghi trong changelog của từng bản
  phát hành.
Cách phát hành ghi ở [`docs/RELEASING.md`](RELEASING.md).

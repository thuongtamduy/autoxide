# Bề mặt ổn định 1.0: kiểm kê và kế hoạch giai đoạn 2

Nghiên cứu nội bộ (05/12/2026), đi kèm quyết định "thu hẹp cam kết 1.0" (chủ dự án 05/12) ở `docs/DECISIONS.md`
(mục "Đường tới 1.0" và "Hợp đồng công khai và cô lập thư viện"). Phạm vi công khai cho người dùng ở
[`docs/COMPATIBILITY.md`](../COMPATIBILITY.md). Giai đoạn 1 (tài liệu này) chỉ chốt phạm vi và kiểm kê; **chưa đổi code
Rust**. Giai đoạn 2 làm cho code khớp phạm vi (chuyển mục `pub` sang hạng không ổn định, gate chỉ chặn bề mặt ổn định).

Số liệu đếm bằng `grep` trên `develop` ngày 05/12 (đếm theo tên nên là ước lượng: tên chung như `new` bị tính là "có người
dùng"). Lệnh đếm ở cuối tài liệu (§7) để phiên sau chạy lại.

## 1. Vì sao thu hẹp

- Kernel ~122k dòng; 3.406 dòng khai `pub` (3.118 mục `pub fn/struct/enum/trait/type/const/static`) đi tới được ở 50 đường
  `autoxide_kernel::<đường>` (không kể `unstable::`, `host::`). Hạng "ổn định" hiện nay = **mọi** đường không nằm dưới
  `unstable::` → hứa SemVer cho gần như toàn bộ kernel: 1.x không đổi được cấu trúc bên trong, mỗi lần tách file hay đổi
  chữ ký hàm phụ là một bản major.
- 361 biến cấu hình trong `.env.example`, hứa giữ tên + mặc định cho tất cả.
- README tự gọi là "commerce-ready backend for the Vietnamese market" — trái nguyên tắc core trung lập, ai cũng dùng được.
- Cách thường gặp ở dự án mã nguồn mở (PostgreSQL, Kubernetes, Grafana, Tokio…): hứa chặt **giao thức ngoài** (API mạng,
  định dạng file, CLI, cấu hình có tài liệu) và một **API mở rộng nhỏ**; còn lại là nội bộ, đổi tự do, có nhãn rõ.

## 2. Phạm vi đã chốt (tóm tắt)

| Hạng | Gồm | Hứa |
| ---- | --- | --- |
| **Ổn định** | REST `/api/v1` + `docs/openapi.json` (kèm phần mở rộng OpenAPI, SDK sinh từ nó); mã lỗi; tool MCP (`docs/mcp-tools.json`); event + webhook (`docs/events.json`); CLI (`docs/cli.json`); định dạng backup / export; migration không phá bản đang chạy; ~60 biến cấu hình ổn định (§5); tập nhỏ API Rust cho module (§3.1). Chỉ phần của core và module official | SemVer từ 1.0 |
| **Thử nghiệm** | Module experimental (mọi module nghiệp vụ, 5 bộ nối nhà cung cấp); operation / tool / event gắn `experimental`; GraphQL | Đổi ở minor, ghi changelog |
| **Không ổn định** | Phần còn lại của kernel / testkit (`autoxide_kernel::unstable::…` sau giai đoạn 2); `api` Rust của mọi module; biến cấu hình nâng cao | Đổi ở minor, ghi changelog khi người ngoài thấy |
| **Nội bộ** | `autoxide-host`, `autoxide_kernel::host::…`; bảng database; log; chữ cho người đọc | Không hứa gì |

Không đổi: hạng module (core / official / experimental, chủ dự án) giữ như `docs/MODULES.md`; chỉ `api` Rust của module bị
loại khỏi hợp đồng (REST / MCP / event của module official vẫn ổn định).

## 3. API Rust: ổn định và phần chuyển đi

### 3.1 Tập ổn định

Tiêu chí: đủ viết một module như `examples/external-module` (module mẫu cho người ngoài dùng **đúng** các đường dưới đây và
không đường nào khác), cộng vài kiểu "từ vựng" mà ≥ 20 module dùng.

| Đường | Mục ổn định | Module dùng (/39) |
| ----- | ----------- | ----------------- |
| `module` | `Module`, `Manifest`, `StartContext`, `DormantContext`, `Later`, `Stability` | 39 |
| `error` | `Error`, `Result`, hàm tạo lỗi | 39 |
| `access` | `Principal`, `Permission`, `Realm`, `Scope`, `OrgTarget`, `ActorKind`, `require*` | 33 |
| `db` | `Record` (derive), `RecordInfo`, `Queries`, `Find`, `Col` / `Expr` / `Cond`, `Insert` / `Update` / `Delete`, handle `TenantDb` / `TenantTx` / `ControlPlane` / `AllTenants`, `Executor`, `TenantKey`, `is_unique_violation` | 34 |
| `migration` | `Migration`, `Plan`, `Table`, `Alter`, `Index`, `ForeignKey`, `DataStep`, `schema`, `prelude`, `ModuleMigrations`, `HelperTable` / `helper_tables` | 34 |
| `pagination` | `Page`, `PageQuery`, `NaturalOrderPageQuery`, `SortChoicePageQuery` | 32 |
| `response` | `Data`, `Created`, envelope | 34 |
| `http` | `#[endpoint]`, `routes!`, `Routes`, derive `Schema` / `Params` / `Validate`, `ValidJson`, `Path`, `Query`, `Body`, `Headers`, `ClientInfo`, kiểu trả (`NoContent`, `Download`, `Redirect`, `Queued`…) | 37 |
| `event` | `Outbox`, `Event`, `EventInfo`, `Actor`, `Change`, `Subscription`, `Delivered`, `outbox_migration` (+ `_actor_`, `_access_`), `tenant_table` | 33 |
| `job` | `JobQueue`, `EnqueueOptions`, `JobStatus`, `JobRegistration`, `jobs_migration`, `tenant_table` | 30 |
| `mcp` | `Tool`, `Prompt*`, `McpResource` (khai tool / prompt / resource) | 32 |
| `config` | `Setting`, `ConfigReader` | 35 |
| `i18n` | khai bản dịch qua `Manifest::translation` | 17 |
| `tenancy` | `TenantContext`, `TenantId`, `OrgId`, `OrgTree`, `root_of`, `TenantSeed`, `TenantSetting` / `TenantSettings` | 38 |
| `privacy` | `PersonalData`, `USER_DELETED`, `deleted_user` (nghĩa vụ dữ liệu cá nhân của mọi module) | 24 |
| `version` | ETag / `IfMatch` | 20 |
| `time` | `Timestamp`, `Date`, `Duration`, `TimeZone`, `DateTime`, `Weekday` | 38 |
| `money` | `Money`, mã tiền tệ | 19 |
| `secret` | `SecretKey`, `random_token`, `sha256` | 25 |
| testkit | `TestDatabase::run`, `TestApp::builder`, bộ dựng request, `StatusCode`, `Method`, fake của hợp đồng ổn định (`FakeTextModel`…) | — |
| `autoxide` | `Autoxide` | — |

Khoảng 19 đường, ước ~400–500 mục (so với ~3.100 hiện nay). Mọi mục khác của 19 đường này rời hạng ổn định.

**Cần quyết ở giai đoạn 2** (để mặc định không ổn định, nâng hạng là quyết định mới): `tenancy::migration` (98 lần dùng),
`tenancy::{DatabaseRegistry, Relocation, SiteLinks, DEFAULT_TENANT, TenantStatus, TablePolicy}`, `module::{Modules,
navigation}`, `ai` (`TextModel` / `Embedder` — CLAUDE.md bắt module gọi AI qua đây; 7 module), `storage`, `mail`,
`entitlement` (13 module), `search` (12), `throttle` (16). Đề xuất: `ai::{TextModel, Embedder}`, `storage::FileStore`,
`mail::Mailer` lên ổn định nếu giai đoạn 2 thấy chữ ký đã đứng yên ≥ 2 bản; còn lại không ổn định.

### 3.2 Đường chuyển sang không ổn định

Toàn bộ đường dưới đây rời hạng ổn định (cột "mục `pub`" = số dòng khai `pub` trong thư mục nguồn; "không ai ngoài kernel
dùng" = tên không xuất hiện ở `modules/`, `crates/{app,host,testkit}`, `examples/`, `xtask/`):

| Đường | Mục `pub` | Không ai ngoài kernel dùng | Module dùng | Đích đề xuất |
| ----- | --------- | -------------------------- | ----------- | ------------ |
| `tenancy` (phần ngoài §3.1) | ~540 | 122 | 38 | `unstable::tenancy`; placement / registry / admin → `host` |
| `db` (phần ngoài §3.1: `Sql`, `Grouped`, `Connection`, `*_for_tests`…) | ~200 | 36 | 34 | `unstable::db`; `*_for_tests` → testkit |
| `http` (server, OpenAPI, CSP, đường cố định, `serve`, `lint`…) | ~190 | ~15 | 37 | `host` (server) / `unstable::http` |
| `module` (`Modules`, `ModuleError`, `KernelHandle`, `navigation`, `Selection`…) | ~150 | ~8 | 39 | `host` / `unstable::module` |
| `access` (phần ngoài §3.1: dual control, đăng ký role…) | ~160 | 6 | 33 | `unstable::access` |
| `config` (`HttpConfig`, `DatabaseConfig`, `LogConfig`, `TraceConfig`, `ProcessConfig`, `render_env_example`…) | ~130 | 60+ (hằng số tên biến) | 35 | `host` / `pub(crate)` |
| `migration` (`Migrator`, khoá, lỗi, lịch sử) | ~110 | 9 | 34 | `host` (đã một phần) |
| `mcp` (phần ngoài khai báo: `Background`, `Elicitation`…) | ~100 | 4 | 32 | `unstable::mcp` |
| `time` (phần phụ: `to_std`, unix millis, `ParseError`…) | ~90 | 9 | 38 | giữ đường, `pub(crate)` mục không dùng |
| `entitlement` | 76 | 6 | 13 | `unstable::entitlement` |
| `event` (`Dispatcher`, `StreamHub`, `SignalTopics`, `MAX_ATTEMPTS`) | ~25 | 1 | 33 | `host` / `pub(crate)` |
| `job` (`Claim*`, `Worker`, `backlog`, `runs`) | ~50 | 10 | 30 | `host` |
| `antispam` | 45 | 11 | 7 | `unstable::antispam` |
| `search` | 43 | 13 | 12 | `unstable::search` |
| `provider` | 41 | 2 | 10 | `unstable::provider` (hợp đồng bộ nối, thử nghiệm) |
| `upload` | 40 | 1 | 2 | `unstable::upload` |
| `resource` | 33 | 2 | 15 | `unstable::resource` |
| `database` | 32 | 3 | 20 | `host`; phần module cần qua handle `db` |
| `ai`, `identity`, `storage`, `mail`, `accounts` | 27 / 25 / 23 / 16 / 5 | 1 / 0 / 1 / 1 / 0 | 7 / 3 / 7 / 8 / 2 | `unstable::…` (xem §3.1 "cần quyết") |
| `throttle`, `tokens`, `net`, `ip_hash`, `idempotency`, `tls` | 24 / 19 / 11 / 6 / 6 / 1 | 4 / 0 / 4 / 0 / 0 / 0 | 16 / 3 / 5 / 5 / 3 / 4 | `unstable::…`; `tls` → `host` |
| `template`, `decimal`, `csv`, `email`, `slug`, `phone`, `public_url` | 15 / 12 / 5 / 5 / 6 / 1 / 4 | 0–1 | 3–13 | `unstable::…` |
| `task`, `doctor`, `setup`, `telemetry` | 15 / 12 / 6 / 4 | 1 / 0 / 0 / 0 | 11 / 12 / 1 / 34 | `unstable::…`; `setup`, `telemetry` → `host` (module chỉ cần macro số đo) |
| `numbering`, `reference` | 3 / 9 | 0 | 4 / 10 | `unstable::…` |
| `graphql` | 9 | 0 | 0 | `pub(crate)` |
| `__private` | — | — | — | giữ `#[doc(hidden)]` (cho macro) |

Tổng: ~430 mục `pub` không ai ngoài kernel dùng → `pub(crate)` ngay (rẻ nhất, không đổi chỗ gọi); phần còn lại chuyển
đường. Nhóm có nhiều mục không dùng nhất: `tenancy` (lỗi `tenant_move_*`, `tenant_domain_*`, kiểu sandbox / promote),
`db` (trait niêm phong, `SortKey`, `TieKey`), `config::http` (31 hằng tên biến), `backup` (16), `search` (13), `antispam` (11).

### 3.3 Cơ chế (chọn)

1. **Mục không ai ngoài kernel dùng → `pub(crate)`.** Không đổi chỗ gọi nào; gate `unused`/clippy bắt mục chết sau đó.
2. **Mục binary / testkit dùng → hạng nội bộ** (`autoxide_kernel::host::…`, feature `host`) như đã làm với `backup`,
   `transfer`, `MigrationLock`.
3. **Mục module dùng nhưng không thuộc §3.1 → `autoxide_kernel::unstable::<đường>`** sau feature `unstable` (cơ chế ba hạng
   đã có). Đổi chỗ gọi bằng `sed` đường `use`; module khai `features = ["unstable"]` (luật `unstable-feature` đã kiểm).
4. Không dùng `#[doc(hidden)]` cho phần không ổn định (ẩn tài liệu, người dùng không biết có). Chỉ giữ cho `__private`.
5. Trước 1.0 đổi thẳng, ghi `### Breaking (Rust)`; không giữ bí danh (luật "Trước 1.0 không giữ tương thích").

Đường có cả mục ổn định lẫn không (`db`, `http`, `tenancy`, `access`, `module`, `config`, `event`, `job`, `mcp`) tách làm
hai: phần ổn định ở chỗ cũ, phần còn lại sang `unstable::<đường>` / `host::<đường>`. File `unstable.rs` vẫn là nguồn duy
nhất của danh sách thử nghiệm (gate `stable-signatures` đọc nó).

## 4. Gate chỉ chặn bề mặt ổn định

| Gate | Hiện nay | Giai đoạn 2 |
| ---- | -------- | ----------- |
| `stable-signatures` | Đọc rustdoc JSON feature mặc định; chặn mục ổn định lộ kiểu thử nghiệm hay thư viện bọc | Giữ nguyên cơ chế: sau khi mục chuyển sang `unstable::`/`host::`/`pub(crate)`, bản dựng mặc định chỉ còn §3.1 nên gate tự thu hẹp. Thêm danh sách cho phép `xtask/stable-surface.txt` (đường ổn định của §3.1) — mục mới đi tới được bằng đường ổn định mà không có trong file → đỏ, để bề mặt không âm thầm phình lại |
| `semver` (`cargo semver-checks`) | Kernel, testkit, `autoxide`, crate của mọi module core / official | Chỉ `autoxide-kernel`, `autoxide-testkit` (feature mặc định), `autoxide` (`lib.rs`). Bỏ crate module khỏi `BASE_CRATES` / danh sách đọc từ `docs/MODULES.md` (`api` Rust của module không còn là hợp đồng); CI nhanh hơn ~30 crate |
| `module-api-tier` | `api` của module official không nhắc `unstable::` | Gỡ luật (không còn lý do SemVer) cùng baseline của nó |
| `api-diff` | REST, MCP, event, webhook, CLI | Giữ. Thêm `docs/config.json` (sinh từ `Setting`, có trường `stability`): biến `stable` bị xoá / đổi tên không có `renamed_from` / đổi mặc định → phá vỡ; biến `advanced` chỉ báo |
| `cargo xtask check` | — | Luật mới `setting-tier`: `Setting` khai `.stable()` phải có trong `docs/DEPLOY.md` (và ngược lại); số biến ổn định không vượt trần trong `xtask/` |

## 5. Cấu hình: ổn định và nâng cao

361 biến hiện có; `docs/DEPLOY.md` nhắc 88. Đề xuất **60 biến ổn định** — đủ cài và vận hành một bản production (database,
secret, HTTP sau proxy, mail, file, backup, log / trace, đa khách cơ bản, đăng nhập, AI). Danh sách này cũng in ở
`docs/COMPATIBILITY.md` (mục Configuration) cho người dùng:

| Nhóm | Biến | Số |
| ---- | ---- | -- |
| Database | `DATABASE_URL`, `DATABASE_READ_URL`, `AUTOXIDE_DATABASE_READ_CONNECTIONS`, `AUTOXIDE_DATABASE_WRITE_CONNECTIONS` | 4 |
| Secret | `AUTOXIDE_SECRET_KEY`, `AUTOXIDE_SECRET_KEY_PREVIOUS`, `AUTOXIDE_AUTH_TOKEN_SECRET`, `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`, `AUTOXIDE_KEY_STORE` | 5 |
| Tiến trình | `AUTOXIDE_MODULES`, `AUTOXIDE_PROCESS_ROLE`, `AUTOXIDE_MIGRATE_ON_START`, `AUTOXIDE_STARTUP_TASKS`, `AUTOXIDE_JOBS_CONCURRENCY`, `AUTOXIDE_UPDATE_CHECK` | 6 |
| Quản trị viên đầu | `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_FILE` | 3 |
| HTTP | `AUTOXIDE_HTTP_ADDRESS`, `AUTOXIDE_HTTP_PUBLIC_URL`, `AUTOXIDE_HTTP_CORS_ORIGINS`, `AUTOXIDE_HTTP_TRUSTED_PROXIES`, `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`, `AUTOXIDE_HTTP_API_DOCS`, `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`, `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`, `AUTOXIDE_HTTP_METRICS`, `AUTOXIDE_HTTP_METRICS_ADDRESS`, `AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`, `AUTOXIDE_HTTP_RATE_LIMIT_BURST`, `AUTOXIDE_HTTP_RATE_LIMIT_STORE` | 14 |
| Log, trace | `AUTOXIDE_LOG_LEVEL`, `AUTOXIDE_LOG_FORMAT`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` | 4 |
| Mail | `AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_FROM` | 2 |
| File | `AUTOXIDE_FILES_DIR`, `AUTOXIDE_FILES_S3_BUCKET`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`, `AWS_ENDPOINT_URL` | 6 |
| Backup | `AUTOXIDE_BACKUP_INTERVAL_HOURS`, `AUTOXIDE_BACKUP_KEEP`, `AUTOXIDE_BACKUP_INCLUDE_FILES` | 3 |
| Đa khách | `AUTOXIDE_TENANCY_MODE`, `AUTOXIDE_TENANCY_SQLITE_DIR` | 2 |
| Đăng nhập | `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`, `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS`, `AUTOXIDE_AUTH_SELF_REGISTRATION`, `AUTOXIDE_AUTH_PASSWORD_RESET_URL`, `AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL`, `AUTOXIDE_AUTH_INVITATION_URL`, `AUTOXIDE_AUTH_TOTP_ISSUER`, `AUTOXIDE_AUTH_PASSKEY_RP_ID`, `AUTOXIDE_AUTH_PASSKEY_ORIGINS` | 9 |
| AI | `AUTOXIDE_AI_PROVIDER`, `AUTOXIDE_AI_API_KEY` | 2 |
| | **Tổng** | **60** |

**Nâng cao (không cam kết)** — ~300 biến còn lại, gom vào mục "Advanced" của `.env.example` và `docs/DEPLOY.md`: không hứa
giữ tên hay mặc định qua bản minor; đổi tên vẫn dùng `Setting::renamed_from` khi rẻ, và mọi đổi ghi changelog. Gồm:

- Tinh chỉnh giới hạn / thời gian của core: `AUTOXIDE_HTTP_*` còn lại (HSTS, CSP, compression, giới hạn theo khách / API
  key, request log…), `AUTOXIDE_EVENTS_*`, `AUTOXIDE_GRAPHQL_*`, `AUTOXIDE_JOBS_*` còn lại, `AUTOXIDE_METRICS_*`,
  `AUTOXIDE_TENANCY_*` còn lại, `AUTOXIDE_ANTISPAM_*`, `AUTOXIDE_TEMPLATE_*`, `AUTOXIDE_*_RETENTION_DAYS`, `OTEL_*` còn lại.
- `AUTOXIDE_AUTH_*` còn lại (OIDC, OAuth cho MCP, khoá đăng nhập, step-up, login link, hỗ trợ truy cập…), `AUTOXIDE_AI_*`
  còn lại và `AUTOXIDE_EMBEDDING_*`.
- Biến của module official (`AUTOXIDE_CONTENT_*`, `AUTOXIDE_FORMS_*`, `AUTOXIDE_MEDIA_*`, `AUTOXIDE_MENUS_*`,
  `AUTOXIDE_COMPLIANCE_*`, `AUTOXIDE_NOTIFICATIONS_*`, `AUTOXIDE_PLANS_*`, `AUTOXIDE_WEBHOOKS_*`, `AUTOXIDE_ORGANIZATIONS_*`,
  `AUTOXIDE_AUDIT_*`) — nâng lên ổn định từng biến khi có người dùng cần.
- Mọi biến của module experimental và bộ nối (`AUTOXIDE_COMMENTS_*` 27, `AUTOXIDE_NEWSLETTER_*` 15, `AUTOXIDE_ORDERS_*` 14,
  `AUTOXIDE_CUSTOMERS_*`, `AUTOXIDE_CONVERSATIONS_*`, `AUTOXIDE_SEPAY_*`, `AUTOXIDE_MOMO_*`, `AUTOXIDE_GHN_*`…) — thử nghiệm
  như module của chúng.
- Biến chỉ cho phát triển / thử: `AUTOXIDE_MAIL_FILE_DIR`, `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_OUT`,
  `AUTOXIDE_UNCHECKED_PLACEMENTS`, `AUTOXIDE_DATABASE_WAIT_SECONDS`…

## 6. Giai đoạn 2: cụm việc độc lập

Mỗi cụm một phiên, gộp riêng; thứ tự gợi ý từ trên xuống (cụm A trước vì các cụm sau dựa vào danh sách của nó). Ước lượng
là công một phiên agent (S ≈ nửa ngày, M ≈ một ngày, L ≈ hai ngày trở lên).

| Cụm | Việc | Chạm | Cỡ | Phụ thuộc |
| --- | ---- | ---- | -- | --------- |
| **A. Danh sách + gate** | `xtask/stable-surface.txt` (§3.1); `stable-signatures` chặn mục mới ngoài danh sách; `semver` bỏ crate module; gỡ `module-api-tier` | `xtask/` | M | — |
| **B. `pub(crate)` mục không dùng** | ~430 mục §3.2 cột "không ai ngoài kernel dùng"; clippy dọn mục chết | kernel | M | A (để gate giữ) |
| **C. `tenancy` + `module` + `config`** | Phần không thuộc §3.1 sang `unstable::` / `host::`; sửa chỗ gọi trong module, testkit, app | kernel, modules, testkit, app | L | A, B; chạm cách ly khách → **kiểm độc lập** |
| **D. `db` + `migration` + `event` + `job`** | Như C cho bốn đường dữ liệu; `*_for_tests` sang testkit; `Sql` sang `unstable::db` | kernel, modules | L | A, B; chạm migration → effort cao |
| **E. `http` + `access` + `mcp`** | Server / OpenAPI nội bộ sang `host`; phần access ngoài §3.1 sang `unstable::access` | kernel, host, modules | L | A, B; chạm phân quyền → **kiểm độc lập** |
| **F. Đường nhỏ** | ~30 đường của §3.2 (entitlement, search, antispam, provider, upload, template…) sang `unstable::` cả đường | kernel, modules | M | A |
| **G. Cấu hình** | `Setting::stable()` / trường `stability`; `docs/config.json` + `api-diff`; luật `setting-tier`; `.env.example` và `docs/DEPLOY.md` (+ `.vi`) tách "Advanced" | kernel `config`, xtask, docs | M | — (độc lập với A–F) |
| **H. Tài liệu module** | `docs/MODULE_GUIDE.md`, `guides/writing-a-module.md` (+ `.vi`), `examples/external-module` chỉ dùng §3.1; bảng "Stability of the module contract" khớp | docs, example | S | C–F xong |

Song song được: A ‖ G; sau A+B: C ‖ D ‖ E ‖ F (khác thư mục nguồn, nhưng cùng sửa `use` trong `modules/` → gộp tuần tự,
mỗi cụm rebase trước khi gộp). Tổng ước ~8–10 ngày-phiên.

**Mục lộ trình đề xuất** (điều phối thêm vào `docs/ROADMAP.md`, bước 71): "G15 — Thu hẹp bề mặt ổn định 1.0 (chủ dự án
05/12): cụm A–H của `docs/research/stable-surface-1.0.md`; xong khi `cargo xtask stable-signatures` chỉ còn đường của
`xtask/stable-surface.txt`, `semver` chỉ kiểm kernel / testkit / `autoxide`, và `docs/config.json` có ≤ 60 biến ổn định."
Thêm vào điều kiện ra 1.0.

## 7. Lệnh đếm

```bash
# mục pub trong kernel
grep -rhE "^\s*pub (async )?(fn|struct|enum|trait|type|const|static|mod|use) " crates/kernel/src | wc -l
# module dùng một đường
grep -rlE "autoxide_kernel::tenancy\b" modules | sed -E 's#modules/([^/]+)/.*#\1#' | sort -u | wc -l
# mục pub không ai ngoài kernel nhắc tên
grep -rhoE "\b[A-Za-z_][A-Za-z0-9_]*\b" modules crates/app crates/host crates/testkit examples xtask --include=*.rs \
  | sort -u > /tmp/words
grep -rnE "^\s*pub (async )?(fn|struct|enum|trait|type|const|static) " crates/kernel/src --include=*.rs \
  | sed -E 's#.*pub (async )?(fn|struct|enum|trait|type|const|static) ([A-Za-z_][A-Za-z0-9_]*).*#\3#' \
  | grep -vxFf /tmp/words | wc -l
# biến cấu hình
grep -oE "^#? ?[A-Z][A-Z0-9_]+=" .env.example | sed -E 's/^# ?//; s/=$//' | sort -u | wc -l
```

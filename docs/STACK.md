# Autoxide — Stack

Dùng gì và vì sao, một dòng mỗi thứ. Mục tiêu và phạm vi: [`CLAUDE.md`](../CLAUDE.md); lý do chi tiết và đánh đổi:
[`docs/DECISIONS.md`](DECISIONS.md). Phiên bản là bản ổn định mới nhất lúc chọn (11/11/2026); **`Cargo.lock` là nguồn
sự thật**. Thêm / đổi thư viện: kiểm bản mới nhất và độ tương thích, sửa bảng này, ghi quyết định bằng skill
`record-decision`.

## Tóm tắt

| Hạng mục     | Lựa chọn                                                                                     |
| ------------ | -------------------------------------------------------------------------------------------- |
| Ngôn ngữ     | Rust edition 2024, toolchain ghim ở `rust-toolchain.toml`                                     |
| Kiến trúc    | Một binary, mỗi module một crate, ranh giới chặt (luật ở `CLAUDE.md`; phụ thuộc một chiều, `cargo xtask check` kiểm chiều phụ thuộc và import vào phần trong module khác) để tách service sau chỉ cần thêm network layer |
| API          | REST `/api/v1` + OpenAPI; MCP endpoint; CLI                                            |
| Database     | SQLite và Postgres, đổi bằng `DATABASE_URL`                                                   |
| ID / tiền / giờ | UUIDv7 sinh trong ứng dụng (thứ tự ID = thứ tự tạo, dùng cho pagination); số nguyên đơn vị nhỏ nhất + mã tiền tệ (VND 0, USD 2 chữ số lẻ); lưu UTC, một múi giờ cấu hình để hiển thị |
| Multi-tenant | Mặt điều khiển + `tenant_id`; dữ liệu chung hay riêng theo khách                               |
| Deploy       | Docker trên VPS (image multi-stage chỉ một binary; `compose.yml` gồm app, Postgres, dịch vụ `upgrade`; backup / restore bằng lệnh `autoxide`). So với Deno: chạy đơn giản hơn (không runtime, image nhỏ), build lâu hơn (cần cache) |
| License      | `MIT OR Apache-2.0`                                                                           |

## Database

- **Khuyến nghị PostgreSQL 19 hoặc SQLite** (chủ dự án). Chỉ hỗ trợ và chỉ test PostgreSQL 19 (chủ dự án, 25/12/2026).
  SQLite đóng gói kèm binary.
- SQLite cho dev, test, bản cài nhỏ một máy; Postgres cho production nhiều người ghi đồng thời.
- SQLite chỉ một lệnh ghi một lúc: core tách kết nối ghi (đúng 1 trên SQLite) và đọc (nhiều), bật WAL, transaction ghi
  ngắn; trên Postgres cùng cách gọi trỏ vào pool, phía đọc trỏ được sang read replica.
- Không dùng tính năng chỉ một bên có; partial index, `RETURNING`, migration trong transaction cả hai có — được dùng.
- Lệnh CLI chép toàn bộ dữ liệu giữa hai database, để bắt đầu bằng SQLite không thành ngõ cụt.

## Thư viện

Rust không có sẵn HTTP server, async runtime hay driver database trong thư viện chuẩn — ghép thư viện là bình thường.

### Nền

| Việc | Thư viện | Bản | Vì sao / ghi chú |
| --- | --- | --- | --- |
| Async runtime | `tokio` | 1.55 | Chuẩn thực tế |
| HTTP | `axum` | 0.8 | Của nhóm tokio |
| Khớp route | `matchit` | 0.8 | Cùng bản với axum (luật `single-copy`, test `matchit_khop_voi_axum`); kernel hỏi trước khi ghép router để báo route xung đột bằng lỗi rõ thay vì axum dừng tiến trình |
| Middleware HTTP | `tower-http` | 0.7 | Trace, CORS, timeout, giới hạn body, request id, nén |
| Gọi router | `tower` (`util`) | 0.5 | Gửi request thẳng vào router: test, lô ghi đồng bộ |
| Phục vụ kết nối | `hyper` + `hyper-util` (`server-auto`, `tokio`) | 1.12 / 0.1 | Thay `axum::serve` để gắn timeout đọc header 30 s, ping HTTP/2; đã có qua axum |
| Tuỳ chọn socket | `socket2` (`all`) | 0.6 | `TCP_NOTSENT_LOWAT`: máy chủ biết client tải chậm vẫn đang nhận; đã có qua tokio |
| ORM | `sea-orm` | 2.0 | Một bộ code cho cả hai database; module truy vấn qua `autoxide_kernel::db`, không khai SeaORM (luật `wrapped-libraries`). SeaORM `runtime-tokio`; TLS của sqlx bằng `rustls` + `aws-lc-rs` (`sqlx` khai ở kernel, `tls-rustls-aws-lc-rs`), không OpenSSL |
| Câu đọc chạy thẳng sqlx | `sea-query-sqlx` (`sqlx-postgres`, `sqlx-sqlite`, `with-json`, `with-uuid`) | 0.9 | Chỉ kernel (`data/db/bounded.rs`): `read_latest()` trên Postgres có bản sao trong một `BEGIN READ ONLY` (SeaORM 2 tốn thêm một lượt khứ hồi) và đọc có trần thời gian; đã có trong cây qua SeaORM, cùng bản |
| `sqlx` | `sqlx` | ≥ 0.9.1 | Kernel khai chỉ để chọn TLS (`tls-rustls-aws-lc-rs`), code gọi qua SeaORM; SQLite kèm `libsqlite3-sys` 0.40, đã vá RUSTSEC-2026-0459; build với `SQLITE_ENABLE_QPSG` (`.cargo/config.toml`, cả `examples/external-module`) để dùng lại câu đã biên dịch, `autoxide doctor` cảnh báo khi thiếu |
| Migration | Kernel tự chạy (`autoxide_kernel::migration`) | — | Mỗi migration một transaction trên cả hai database; không `sea-orm-migration` vì nó bật feature mặc định của SeaORM, kéo `chrono`; bảng lịch sử cùng cột với nó |
| Macro | `syn` + `quote` + `proc-macro2` (crate `autoxide-macros`) | 3.0 / 1.0 / 1.0 | `#[derive(Record)]`, `#[endpoint]`, `#[derive(Schema/Params/Validate)]`; module dùng qua `autoxide_kernel::db` / `::http`, không khai crate này |
| OpenAPI | `utoipa` + `utoipa-axum` | 6.0 / 0.3 | Route và tài liệu đăng ký cùng một lệnh, không lệch; module dùng `#[endpoint]` + `routes!` |
| Trang xem API | `utoipa-scalar` | 0.4 | Tắt mặc định (`AUTOXIDE_HTTP_API_DOCS`) |
| JSON | `serde` + `serde_json` | 1.0 | |
| Đường dẫn lỗi JSON | `serde_path_to_error` | 0.1 | Chỉ kernel (`http/extract.rs`): câu lỗi nêu đúng trường và lọc từng khoá client gửi, không cắt chuỗi của serde; đã có qua axum |
| Validate | `validator` | 0.21 | Chỉ dev-dependency kernel: test so luật `#[derive(Validate)]` tự viết với luật cũ |
| Tên miền Unicode | `idna` | 1.1 | Kiểm email (UTS 46); đã có qua `url` |
| Hệ chữ Unicode | `icu_properties` | 2.4 | Email: mỗi nhãn một hệ chữ (UTS #39, `Script_Extensions`); đã có qua `idna` |
| ID | `uuid` (v7) | 1.30 | |
| Thời gian, múi giờ | `jiff` qua `autoxide_kernel::time` | 1.0 | Múi giờ IANA nhúng trong binary; không `chrono` / `chrono-tz` (giá trị đối chiếu `crates/kernel/src/values/time/golden.json`) |
| CLI | `clap` | 4.6 | `serve`, `migrate`, `user`, `copy`… |
| `.env` | `dotenvy` | 0.15 | Chỉ đọc cặp tên / giá trị; biến môi trường thật thắng |
| Trait `async` qua `dyn` | `async-trait` | 0.1 | Hợp đồng giữa module (`api`); đã có qua SeaORM |
| Bộ cấp phát | `tikv-jemallocator` | 0.8 | Chỉ binary `autoxide`, không kernel / module (binary của người viết module tự chọn): ít tranh lock hơn glibc khi tải cao (`docs/BENCHMARKS.md`); Windows MSVC dùng bộ cấp phát hệ điều hành |
| Mở file không chặn (unix) | `libc` | 0.2 | `O_NONBLOCK` khi restore để FIFO tráo vào bản backup không làm treo; chỉ `autoxide`, `cfg(unix)`; đã có trong cây |

### Bảo mật

| Việc | Thư viện | Bản | Vì sao / ghi chú |
| --- | --- | --- | --- |
| Hash mật khẩu | `argon2` | 0.6 | Argon2id |
| Access token | JWT HS256 tự viết trên `hmac` + `sha2` + `base64` | 0.13 / 0.11 / 0.23 | Sống ngắn, refresh token xoay vòng lưu database; không `jsonwebtoken` |
| Số ngẫu nhiên | `getrandom` | 0.4 | |
| Mã hoá khi lưu | `ring` (AES-256-GCM) + `zeroize` | 0.17 / 1 | `Sealer`: secret cần đọc lại lưu mã hoá; `ring` dùng thẳng (TLS không dùng nó) |
| TLS gọi ra | `rustls` (`aws-lc-rs`) | 0.23 | Một provider duy nhất, có trao đổi khoá hậu lượng tử X25519MLKEM768; kernel cài nó làm mặc định của tiến trình (`security/tls.rs`) cho `reqwest` (S3, OIDC, webhook, OTLP) và `lettre`; `sqlx` tự lấy `aws-lc-rs` theo feature. `aws-lc-sys` dựng bằng `cc`, không cần CMake (`docs/DECISIONS.md`, mục TLS) |
| MFA | `totp-rs` | 6.0 | TOTP + recovery code |
| Passkey | `webauthn_rp` | 0.3 | Thuần Rust, không OpenSSL; test dùng `p256` làm authenticator phần mềm |
| OIDC / OAuth 2.0 (bên dùng) | Tự viết trên `ring` (RS256), `p256` (ES256), `reqwest` | 0.17 / 0.13 / 0.13 | PKCE, `state` / `nonce`, kiểm `id_token` qua JWKS ~250 dòng; không `openidconnect` / `jsonwebtoken` / `rsa` (`ring`, `p256` đã có trong repo); gọi ra qua bộ lọc SSRF của kernel (`security/net.rs`) |
| Rate limit | Tự viết (GCRA ~100 dòng) | — | Không `tower_governor`; login throttling đếm trong database (các tầng: `docs/DECISIONS.md`) |

### Dịch vụ của core

| Việc | Cách làm | Vì sao / ghi chú |
| --- | --- | --- |
| Job queue | Tự viết, lưu trong database | Không Redis; retry, lịch định kỳ, dead-letter queue |
| Event | Tự viết (outbox) | Ghi cùng transaction với thay đổi rồi mới phát |
| Audit log | Tự viết | Bảng chỉ thêm: ai, làm gì, bản ghi nào, lúc nào, trước / sau |
| Idempotency | Tự viết | Lưu kết quả lệnh ghi theo key client gửi, gửi lại không tạo trùng |
| i18n | Tự viết: `locales/<ngôn ngữ>.json` mỗi crate | Dịch theo `code` lỗi, chọn theo `Accept-Language`; không `rust-i18n` |
| Dữ liệu cá nhân | Tự viết: trait `PersonalData` để xuất, event `auth.user_deleted` để mọi module xoá | |
| MCP endpoint | Tự viết trong kernel (`http/mcp/`, JSON-RPC 2.0 + Streamable HTTP, bản `2026-07-28` và bản cũ còn `initialize`) | `rmcp` bắt buộc `chrono`; client test: `autoxide_testkit::mcp` |
| Lưu file | Ổ đĩa tự viết (`tokio::fs`: file tạm, `fsync`, đổi tên); S3 qua `rusty-s3` 0.12 (chỉ ký SigV4) + `reqwest` 0.13 (`rustls`, `stream`), `rustls` 0.23 (`aws-lc-rs`); credential tạm (IMDSv2, STS web identity, tác tử container ECS / EKS) tự viết | Sau trait `Storage`; không `object_store` (kéo `humantime` bị bỏ hoang); test S3 trên `moto` |
| Loại thật của file | `infer` 0.22 (MIT) | Đọc magic bytes: khác nhóm với loại khai (vd ảnh mà là file chạy) thì từ chối |
| Ảnh thu nhỏ | `image` 0.25 (`gif`, `jpeg`, `png`, `webp`) | Job nền, trần pixel / bộ nhớ / thời gian; ảnh động bỏ qua |
| Nhập .xlsx / CSV | `calamine` 0.40 + `zip` 9.9 (MIT); CSV tự viết ~150 dòng | Giải nén thử trước để chặn zip bomb; không thêm thư viện `csv` |
| Tìm không dấu | `unicode-normalization` 0.1 | NFD để `search::fold` bỏ dấu; đã có qua `webauthn_rp` |
| Mẫu do khách soạn | `minijinja` 3.1 (Apache-2.0; `builtins`, `debug`, `serde`, `fuel`) | MỘT ngôn ngữ mẫu cho cả dự án, hộp cát `values/template.rs` của kernel (không include / loader / `safe`, có trần, thoát HTML mặc định) |
| Khung mail HTML | `mrml` 7.0 (MIT; chỉ `parse` + `render`) | MJML chạy đúng trên Outlook / Gmail; không loader nên `mj-include` không đọc file / mạng; nội dung khách không qua MJML |
| Email | `lettre` 0.11 (rustls + `aws-lc-rs`, không native-tls) | Sau trait `Mailer`, gửi qua job; chưa có SMTP thì ghi `.eml` |
| Tra DNS TXT | `hickory-resolver` 0.26 (`tokio`, `system-config`; không DoT / DoH / QUIC / DNSSEC) | Xác minh tên miền riêng, sau trait `DnsTxtLookup`; thư viện chuẩn không tra được TXT; test dùng `FakeDns` |
| Webhook | `hmac` + `sha2` + `base64` + `reqwest` sẵn có | Chuẩn Standard Webhooks; không thêm thư viện |
| SDK TypeScript / Python | Sinh bằng `cargo xtask sdk`; Python chỉ thư viện chuẩn, ≥ 3.11 | Không dependency lúc chạy; client đồng bộ vì bản async cần `httpx` / `aiohttp`, chưa đáng; mypy 2.4.1, uv 0.11.32, `uv_build` 0.13 chỉ là công cụ |
| Client MCP thật trong CI | `@modelcontextprotocol/sdk` 1.32.3 (npm, `scripts/mcp-oauth/`) | SDK TypeScript chính thức của MCP, chỉ cho `scripts/mcp-oauth-e2e.sh`; không vào binary hay SDK |

### Observability

| Việc | Thư viện | Bản | Ghi chú |
| --- | --- | --- | --- |
| Log | `tracing` + `tracing-subscriber` | 0.1 / 0.3 | stderr, chữ hoặc JSON (`AUTOXIDE_LOG_FORMAT`) |
| Metrics | `metrics` + `metrics-exporter-prometheus` | 0.25 / 0.19 | `/metrics` (`AUTOXIDE_HTTP_METRICS`); OTLP qua cầu nối tự viết `crates/host/src/metrics/otlp.rs` |
| Trace | `opentelemetry` + `_sdk` + `-otlp` + `tracing-opentelemetry` | 0.33 / 0.34 | OTLP HTTP, tắt khi không có `OTEL_EXPORTER_OTLP_ENDPOINT` |
| Log qua OTLP | `opentelemetry-appender-tracing` | 0.33 | Chỉ khi `AUTOXIDE_OTEL_LOGS=true` |

### Test và đo

| Việc | Công cụ | Bản | Vì sao / ghi chú |
| --- | --- | --- | --- |
| Property test | `proptest` | 1.12 | Thử phá bộ kiểm đầu vào, webhook, token, tiền; dài hằng đêm ở `property.yml` |
| Fuzz | `cargo-fuzz` | 0.13.1 | Hằng tuần (`fuzz.yml`), không chặn PR |
| Mutation | `cargo-mutants` | 27.1.0 | Hằng tuần (`mutants.yml`) cho code tiền, quyền, token; ngưỡng ở `docs/quality/mutation.json` chỉ tăng. Công cụ chuẩn cho Rust, không cần sửa code, có `--shard` |
| Đo tải | `oha` | 1.17.0 | `scripts/loadtest.sh`; `load.yml` chặn khi p95 tệ hơn `docs/quality/load-baseline.json` |
| Benchmark vi mô | `divan` (dev-dependency kernel) | 0.1.21 | Nhẹ hơn criterion, chỉ một thuộc tính `#[divan::bench]`, tham số hoá sẵn (`args`); hằng tuần ở `load.yml`, chưa chặn |

## Công cụ

| Việc | Công cụ |
| --- | --- |
| Định dạng, lint | `cargo fmt` (`rustfmt.toml`), `cargo clippy` (cảnh báo là lỗi) |
| Test | `autoxide-testkit` (mỗi test một database); `cargo-nextest` trên CI: build một lần thành archive, chạy nhiều máy; Postgres cho test: Docker do `gate.sh` dựng |
| Cache build CI | `sccache` (chỉ job build tests: nhanh hơn 37% khi đổi một crate lá; lint không dùng vì chậm hơn); Docker: `cargo-chef` 0.1.78 tách lớp thư viện ngoài để cache giữ được |
| Luật repo | `cargo xtask check`; module ở repo riêng: `cargo autoxide new` / `check` (`crates/cli`) |
| Phụ thuộc | Feature chung của thư viện ngoài khai ở `crates/features` (luật `feature-set`); `cargo-deny` (`deny.toml`, trong gate); hằng đêm `audit.yml`: cargo-deny, Trivy 0.76.2 (image, đỏ khi HIGH / CRITICAL có bản sửa), `npm audit --audit-level=high` |
| Hợp đồng Rust | `cargo-semver-checks` 0.51.0 (`cargo xtask semver`: kernel, testkit, `autoxide`, `autoxide-files`, `autoxide-notifications`, `autoxide-address`; job CI, không trong gate; từ 1.0 chặn) |
| Secret | `gitleaks` (`.gitleaks.toml`, trong gate) |
| Workflow CI | `zizmor` 1.32.0 (`.github/zizmor.yml`) + `actionlint` 1.7.12, job CI `workflows`, không trong gate |
| Cache binary bản cũ | `actions/cache` 5.0.5 (`restore` / `save`), chỉ cho job `upgrade-binary` / `upgrade` của `ci.yml`: khoá theo tên tag, `rust-cache` không đặt khoá tuỳ ý được như vậy |
| Gate | `./gate.sh` (chạy test trên cả hai database, gồm ghi đồng thời; `--quick` chỉ crate bị sửa, SQLite; trên máy chỉ phần SQLite, PostgreSQL do CI; skill `ship`) |

## Chưa làm, đã cân nhắc

| Thứ | Trạng thái |
| --- | --- |
| Microservice | Tách khi có lý do cụ thể (tải khác biệt, nhiều đội) |
| MySQL | SeaORM chạy được, nhưng không test, không cam kết |
| MongoDB | Ngoài phạm vi: không ORM SQL nào phủ được |
| Database riêng từng khách, sandbox khách, khách cha–con, tách / gộp / dời khách | Không làm (chủ dự án, 29/12/2026): mọi khách ngang hàng trong một database; khách cần tách hẳn thì dùng bản cài riêng |
| Autoxide làm OpenID Provider, token introspection (RFC 7662), SAML service provider | Chưa làm (chủ dự án, 12/12/2026): core đăng nhập qua nhà cung cấp ngoài (OIDC client) đã đủ, việc lớn; mở khi có nhu cầu |

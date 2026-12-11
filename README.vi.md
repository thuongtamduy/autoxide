# Autoxide

[English](README.md) · **Tiếng Việt**

<<<<<<< HEAD
Autoxide là một lõi backend mã nguồn mở viết bằng Rust: core và một bộ module nền. Bạn viết
module nghiệp vụ của sản phẩm mình lên trên. Một bộ code chạy được trên **cả SQLite và
PostgreSQL**, có REST API mô tả bằng OpenAPI, và được thiết kế để AI agent dùng
được như con người.

Autoxide là nền cho sản phẩm mới. Nó không gắn với một công ty hay một ngành nào:
core không chứa khái niệm nghiệp vụ — những thứ đó thuộc về module của bạn.

**Có gì.** Một core đa khách (khách, cây tổ chức, cài đặt theo khách và theo đơn vị), tài khoản và phân quyền
(mật khẩu, đăng nhập hai bước, passkey, API key, OpenID Connect, SCIM), REST API kèm hợp đồng OpenAPI, endpoint
MCP để AI agent làm việc với cùng permission như con người, GraphQL chiếu từ cùng API, cùng job queue, event,
webhook, lưu file, mail, thông báo bảo mật và giao dịch, audit, tuân thủ dữ liệu cá nhân (đồng ý,
yêu cầu của chủ thể dữ liệu, sổ sự cố), backup và restore — thêm danh mục đơn vị hành
chính Việt Nam chính thức. Không có module nghiệp vụ nào (không danh mục sản phẩm, đơn hàng, bài viết hay thanh
toán): core cho bạn hợp đồng và công cụ để tự viết chúng ([`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md)).
=======
Lõi backend mã nguồn mở viết bằng Rust: kernel đa khách cùng các module nền (tài khoản và phân quyền, tổ chức, file,
mail, thông báo, webhook, audit, tuân thủ dữ liệu cá nhân, đơn vị hành chính Việt Nam). Một bộ code chạy trên **cả SQLite
và PostgreSQL**; REST kèm OpenAPI, MCP cho AI agent, GraphQL. Không có module nghiệp vụ: bạn tự viết. Danh sách đầy đủ:
[`docs/MODULES.md`](docs/MODULES.md).
>>>>>>> origin/develop

## Chạy thử bằng một lệnh

Bản demo dùng xong bỏ (SQLite, secret ngẫu nhiên, quản trị viên được in mật khẩu, dữ liệu tham chiếu). Không dùng cho
production; dữ liệu mất khi container dừng.

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
# hoặc binary tải về (Linux, macOS, Windows; trang phát hành): ./autoxide demo
```

Trang xem API ở <http://127.0.0.1:8080/api/docs>. Binary, giữ dữ liệu, request đầu tiên, CORS:
[`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md).

## Chạy nhanh

Cài một máy chủ bằng Docker Compose (SQLite trong một volume). Cần Docker có Compose và `openssl`.

```bash
mkdir autoxide && cd autoxide
curl -fsSLO https://raw.githubusercontent.com/thuongtamduy/autoxide/main/deploy/compose.quickstart.yml
# Hai secret trong .env (không commit)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > .env

docker compose -f compose.quickstart.yml up -d --wait
# In email và mật khẩu tự sinh của quản trị viên đầu tiên
docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password

curl -sS http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"<mật khẩu>"}'
```

- Lần chạy đầu tạo `admin@example.com` với mật khẩu tự sinh, ghi một lần vào
  `/var/lib/autoxide/data/initial-admin-password` (volume `<thư mục>_data`, chỉ user của máy chủ đọc được), không bao
  giờ vào log. Báo "does not exist" nghĩa là đã có quản trị viên từ trước hoặc bạn tự đặt
  `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`. Đổi mật khẩu xong: `… exec autoxide autoxide initial-password --remove`.
- Muốn tự chọn thì đặt `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` và `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` trong `.env` trước lần
  chạy đầu.
- `GET /` trả tên, phiên bản và các link (JSON; core chỉ có API). Trang `/api/docs` (tải script từ CDN) tắt ở đây: thêm
  `AUTOXIDE_HTTP_API_DOCS=true` vào `.env` rồi chạy lại `up -d`.
- Mọi module nền đều chạy (cả `modules/` trừ module mẫu `notes`); dịch vụ ngoài (SMTP, S3, SMS, push) không gửi gì tới
  khi được cấu hình.
- Tiếp theo: [hướng dẫn](docs/guides/README.md), AI agent qua [MCP](docs/guides/mcp.md#6-from-the-quickstart-to-a-working-agent),
  PostgreSQL / nhiều máy chủ / HTTPS ở [`docs/DEPLOY.md`](docs/DEPLOY.md).

## Chạy thử bằng Docker (không cần build)

Như trên nhưng bằng `docker run` (image khoảng 410 MB; sẵn sàng khoảng một giây sau khi chạy). Giữ volume ở mọi lệnh:
database, file và mail nằm trong đó.

```bash
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > autoxide.env
chmod 600 autoxide.env

IMAGE=ghcr.io/thuongtamduy/autoxide:latest   # hoặc ghim một bản phát hành (X.Y.Z)
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

$RUN $IMAGE migrate up                                            # bắt buộc trước serve, và sau mỗi lần cập nhật
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin   # in mật khẩu một lần
$RUN $IMAGE task address.import                                   # dữ liệu tham chiếu; chạy lại an toàn
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve

curl http://127.0.0.1:8080/health/ready     # {"data":{"status":"ok"}}
$RUN $IMAGE doctor                           # còn thiếu gì trước khi chạy thật
```

Backup, cập nhật và luật sau lần chạy đầu: [`docs/DEPLOY.md`, mục C](docs/DEPLOY.md#c-one-container-with-sqlite).
Không có Docker: [mục B](docs/DEPLOY.md#b-one-binary-with-sqlite) (SQLite) hoặc
[B+](docs/DEPLOY.md#b-one-binary-with-postgresql-from-scratch) (PostgreSQL); build:
[`docs/DEPLOY.md`](docs/DEPLOY.md#building-from-source).

## Module của riêng bạn

Cần Rust 1.99+. Tạo một repo gồm module, một máy chủ chạy nó cạnh các module chính thức, test trên SQLite và
PostgreSQL, CI và luật cho agent ([chi tiết](docs/GETTING-STARTED.md#3-your-own-module-cargo-autoxide-new)):

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks && cd bookmarks && ./check.sh
```

## Bố cục

| Đường dẫn | Là gì |
| --- | --- |
| `crates/kernel` | Nền mọi module dựa vào; không biết module nào |
| `crates/app` | Binary `autoxide`; nơi duy nhất đăng ký module |
| `crates/testkit` | Đồ dùng cho test: mỗi test một database riêng, SQLite hay PostgreSQL |
| `crates/cli` | `cargo autoxide new` / `check` cho module ở repo riêng |
| `modules/<tên>` | Mỗi module một crate, sở hữu bảng của mình |
| `xtask`, `gate.sh` | Luật workspace (`cargo xtask check`) và gate chất lượng |

## Tài liệu

Tài liệu (trừ file này và tài liệu nội bộ) chỉ có tiếng Anh.

| Chủ đề | Ở đâu |
| --- | --- |
| Bắt đầu, request đầu tiên, CORS | [`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md) |
| Cài đặt, triển khai, cấu hình, backup | [`docs/DEPLOY.md`](docs/DEPLOY.md), [`docs/OPERATIONS.md`](docs/OPERATIONS.md), [`docs/RUNBOOK.md`](docs/RUNBOOK.md) |
| Tính năng và module, `AUTOXIDE_MODULES` | [`docs/MODULES.md`](docs/MODULES.md) |
| Dùng API (curl, TypeScript, MCP, GraphQL) | [`docs/guides/`](docs/guides/README.md) |
| Hợp đồng | [`docs/openapi.json`](docs/openapi.json), [`docs/mcp-tools.json`](docs/mcp-tools.json), [`docs/schema.graphql`](docs/schema.graphql) |
| Client | [`sdk/typescript/`](sdk/typescript/README.md), [`sdk/python/`](sdk/python/README.md) |
| Phân quyền, audit, dữ liệu cá nhân, thông báo, địa chỉ | [`ACCESS`](docs/ACCESS.md), [`AUDIT`](docs/AUDIT.md), [`PRIVACY`](docs/PRIVACY.md), [`NOTIFICATIONS`](docs/NOTIFICATIONS.md), [`ADDRESS`](docs/ADDRESS.md) |
| Viết module | [`docs/MODULE_GUIDE.md`](docs/MODULE_GUIDE.md), [`docs/MODULE_ECOSYSTEM.md`](docs/MODULE_ECOSYSTEM.md), module mẫu [`modules/notes`](modules/notes) |
| Cam kết ổn định | [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) |
| Bảo mật | [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md); báo lỗ hổng kín: [`.github/SECURITY.md`](.github/SECURITY.md) |
| Hỏi đáp | [Discussions](https://github.com/thuongtamduy/autoxide/discussions) (dự án cộng đồng: không hỗ trợ trả phí, không cam kết thời gian trả lời); lỗi và đề xuất: [issue](https://github.com/thuongtamduy/autoxide/issues/new/choose); kèm kết quả `autoxide doctor`, phiên bản, database, cách chạy; không dán secret |
| Thay đổi | [`CHANGELOG.md`](CHANGELOG.md); image ở `ghcr.io/thuongtamduy/autoxide` |
| Đóng góp | [`AGENTS.md`](AGENTS.md), [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md) (gate, [DCO](docs/DCO) `git commit -s`), [`GOVERNANCE`](.github/GOVERNANCE.md), [`TRADEMARK`](docs/TRADEMARK.md) |
| Nội bộ (tiếng Việt) | [`CLAUDE.md`](CLAUDE.md), [`docs/STACK.md`](docs/STACK.md), [`docs/DECISIONS.md`](docs/DECISIONS.md) |

## License

Dùng theo một trong hai giấy phép, tuỳ bạn chọn:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

Trừ khi bạn nói rõ khác đi, mọi đóng góp bạn cố ý gửi vào dự án này, theo định nghĩa của giấy phép Apache-2.0, được cấp
phép kép như trên, không kèm điều khoản nào khác.

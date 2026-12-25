# Autoxide

[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18018/badge)](https://www.bestpractices.dev/projects/18018)

[English](README.md) · **Tiếng Việt**

Lõi backend mã nguồn mở viết bằng Rust: kernel đa khách cùng các module nền (tài khoản và phân quyền, tổ chức, file,
mail, thông báo, webhook, audit, tuân thủ dữ liệu cá nhân, đơn vị hành chính Việt Nam). Một bộ code chạy trên **cả SQLite
và PostgreSQL 19**; REST kèm OpenAPI, MCP và GraphQL, dùng được cho AI agent cũng như con người. Không gắn với công ty hay
ngành nào: core không có khái niệm nghiệp vụ và không có module nghiệp vụ — bạn tự viết. Danh sách đầy đủ:
[`docs/MODULES.md`](docs/MODULES.md).

## Chạy thử bằng một lệnh

Bản demo dùng xong bỏ (SQLite, secret ngẫu nhiên, quản trị viên được in mật khẩu, dữ liệu tham chiếu). Không dùng cho
production; dữ liệu mất khi container dừng. Một bản phát hành là một tag git: không có image hay binary để tải, nên lần
build đầu mất từ 20 phút tới hơn một giờ ([yêu cầu](docs/DEPLOY.md#building-from-source)).

```bash
TAG=v0.7.0   # bản mới nhất: https://github.com/thuongtamduy/autoxide/releases/latest
docker build -t autoxide:local "https://github.com/thuongtamduy/autoxide.git#$TAG"
docker run --rm -it -p 127.0.0.1:8080:8080 autoxide:local demo
```

Trang xem API ở <http://127.0.0.1:8080/api/docs>. Không dùng Docker, giữ dữ liệu, request đầu tiên, CORS:
[`docs/GETTING-STARTED.md`](docs/GETTING-STARTED.md).

## Chạy nhanh

Cài một máy chủ bằng Docker Compose (SQLite trong một volume). Cần Docker có Compose, `git` và `openssl`.

```bash
TAG=v0.7.0   # bản mới nhất: https://github.com/thuongtamduy/autoxide/releases/latest
git clone --depth 1 --branch "$TAG" https://github.com/thuongtamduy/autoxide.git autoxide && cd autoxide
docker build -t autoxide:local .
# Hai secret trong deploy/.env (không commit)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\nAUTOXIDE_IMAGE=autoxide:local\nCOMPOSE_PROJECT_NAME=autoxide\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > deploy/.env

docker compose -f deploy/compose.quickstart.yml up -d --wait
# In email và mật khẩu tự sinh của quản trị viên đầu tiên
docker compose -f deploy/compose.quickstart.yml exec autoxide autoxide initial-password

curl -sS http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"<mật khẩu>"}'
```

- Lần chạy đầu tạo `admin@example.com` với mật khẩu tự sinh, ghi một lần vào
  `/var/lib/autoxide/data/initial-admin-password` (volume `autoxide_data`, chỉ user của máy chủ đọc được), không bao
  giờ vào log. Báo "does not exist" nghĩa là đã có quản trị viên từ trước hoặc bạn tự đặt
  `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`. Đổi mật khẩu xong: `… exec autoxide autoxide initial-password --remove`.
- Muốn tự chọn thì đặt `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` và `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD` trong `deploy/.env` trước lần
  chạy đầu.
- `GET /` trả tên, phiên bản và các link (JSON; core chỉ có API). Trang `/api/docs` (tải script từ CDN) tắt ở đây: thêm
  `AUTOXIDE_HTTP_API_DOCS=true` vào `deploy/.env` rồi chạy lại `up -d`.
- Mọi module nền đều chạy (cả `modules/` trừ module mẫu `notes`); dịch vụ ngoài (SMTP, S3, SMS, push) không gửi gì tới
  khi được cấu hình.
- Cập nhật: `git fetch --depth 1 origin tag <tag mới> && git checkout <tag mới>`, rồi chạy lại lệnh `docker build` và
  `up` (`upgrade` sao lưu rồi migrate).
- Tiếp theo: [hướng dẫn](docs/guides/README.md), AI agent qua [MCP](docs/guides/mcp.md#client-configuration),
  PostgreSQL / nhiều máy chủ / HTTPS ở [`docs/DEPLOY.md`](docs/DEPLOY.md).

## Chạy thử bằng Docker thuần

Như trên nhưng bằng `docker run` và image vừa build (khoảng 410 MB; sẵn sàng khoảng một giây sau khi chạy). Giữ volume ở mọi lệnh:
database, file và mail nằm trong đó.

```bash
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > autoxide.env
chmod 600 autoxide.env

IMAGE=autoxide:local   # image vừa build ở trên
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

$RUN $IMAGE migrate up                                            # bắt buộc trước serve, và sau mỗi lần cập nhật
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin   # in mật khẩu một lần
$RUN $IMAGE task address.import                                   # dữ liệu tham chiếu ngay (worker cũng tự nhập); chạy lại an toàn
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve

curl http://127.0.0.1:8080/health/ready     # {"data":{"status":"ok"}}
$RUN $IMAGE doctor                           # còn thiếu gì trước khi chạy thật
```

Quản trị viên đăng nhập rồi bật xác thực hai bước (ứng dụng authenticator hay passkey) trước mọi việc khác: role `admin`
dựng sẵn đòi điều đó. Các bước: [Bắt đầu](docs/GETTING-STARTED.md#your-first-requests).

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
| Thay đổi | [`CHANGELOG.md`](CHANGELOG.md); một bản phát hành là một tag kèm ghi chú: [releases](https://github.com/thuongtamduy/autoxide/releases) |
| Đóng góp | [`AGENTS.md`](AGENTS.md), [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md) (gate, [DCO](docs/DCO) `git commit -s`), [`GOVERNANCE`](.github/GOVERNANCE.md), [`TRADEMARK`](docs/TRADEMARK.md) |
| Nội bộ (tiếng Việt) | [`CLAUDE.md`](CLAUDE.md), [`docs/STACK.md`](docs/STACK.md), [`docs/DECISIONS.md`](docs/DECISIONS.md) |

## License

Dùng theo một trong hai giấy phép, tuỳ bạn chọn:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

Trừ khi bạn nói rõ khác đi, mọi đóng góp bạn cố ý gửi vào dự án này, theo định nghĩa của giấy phép Apache-2.0, được cấp
phép kép như trên, không kèm điều khoản nào khác.

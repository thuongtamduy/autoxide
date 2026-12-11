# Autoxide

[English](README.md) · **Tiếng Việt**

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
toán): core cho bạn hợp đồng và công cụ để tự viết chúng ([`docs/MODULE_GUIDE.vi.md`](docs/MODULE_GUIDE.vi.md),
[`docs/guides/writing-a-module.vi.md`](docs/guides/writing-a-module.vi.md)).

## Chạy thử bằng một lệnh

Chỉ muốn xem thử? `autoxide demo` không cần cài đặt gì: tự tạo một thư mục, database SQLite, secret ngẫu
nhiên và một quản trị viên, nạp dữ liệu tham chiếu (đơn vị hành chính Việt Nam), rồi in mật khẩu quản trị ra màn hình. Trang xem API mở
ở `/api/docs`. Không dùng cho production.

```bash
# Bằng Docker (không phải cài hay biên dịch gì):
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
# Hoặc bằng binary tải về (Linux, macOS, Windows: xem trang phát hành):
./autoxide demo
```

Dữ liệu demo mất khi container dừng (`--rm`, không có volume).
[`docs/GETTING-STARTED.vi.md`](docs/GETTING-STARTED.vi.md) có đường tải binary, cách giữ dữ liệu demo
bằng volume, các request API đầu tiên và các bước tiếp theo.

## Chạy nhanh

Một lệnh, không phải biên dịch gì: SQLite trong một Docker volume, bảng được tạo, có quản trị viên
đầu tiên và dữ liệu tham chiếu đã nạp. Bạn cần [Docker](https://docs.docker.com/get-docker/) (kèm
Compose) và `openssl`.

```bash
mkdir autoxide && cd autoxide
curl -fsSLO https://raw.githubusercontent.com/thuongtamduy/autoxide/main/deploy/compose.quickstart.yml
# Hai secret, giữ trong .env cạnh file đó (không commit)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > .env

docker compose -f compose.quickstart.yml up -d --wait
# Mật khẩu tự sinh của quản trị viên (xem bên dưới)
docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password
```

**Mật khẩu của quản trị viên đầu tiên.** Lần chạy đầu, máy chủ tạo quản trị viên `admin@example.com`
với một mật khẩu tự sinh. Mật khẩu không bao giờ vào log (log hay được gom về hệ thống khác): nó được
ghi một lần vào file `data/initial-admin-password`, chỉ người dùng của máy chủ đọc được. Trong container
đó là `/var/lib/autoxide/data/initial-admin-password`, nằm trong Docker volume `data` (Compose đặt tên
`<thư mục>_data`), nên còn nguyên qua các lần khởi động lại. Lệnh trên in hai dòng của nó: email, rồi
mật khẩu. Log chỉ nói file ở đâu (`docker compose -f compose.quickstart.yml logs autoxide | grep "first
administrator"`). Nếu lệnh báo file "does not exist" thì quản trị viên đã có từ trước (volume đã dùng rồi),
hoặc bạn đã tự đặt `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD`. Đăng nhập và đổi mật khẩu xong thì xoá file:
`docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password --remove`.

Rồi gọi API: <http://127.0.0.1:8080/> trả về tên, phiên bản và các đường dẫn (JSON; không có trang web hay form đăng nhập, core chỉ có API). Đăng nhập bằng request bên dưới. Trang xem API
(`/api/docs`, nạp script từ CDN) tắt trong bản chạy nhanh: thêm `AUTOXIDE_HTTP_API_DOCS=true` vào `.env`
rồi chạy lại `docker compose -f compose.quickstart.yml up -d` để bật.

```bash
curl -sS http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email":"admin@example.com","password":"<mật khẩu trong file>"}'
```

Các hướng dẫn trong [`docs/guides/`](docs/guides/README.vi.md) viết request này gọn hơn bằng
`--json '…'`, cần curl 7.82 trở lên (`curl --version`); curl cũ hơn thì viết
`-H 'Content-Type: application/json' -d '…'` thay vào.

Muốn tự chọn thì thêm `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL=…` và `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD=…`
vào `.env` trước lần chạy đầu. Tiếp theo: nối một AI agent qua MCP
([`docs/guides/mcp.vi.md`](docs/guides/mcp.vi.md#6-từ-chạy-nhanh-tới-một-agent-làm-việc-thật)). Với
PostgreSQL, nhiều máy chủ và HTTPS, xem
[`docs/DEPLOY.vi.md`](docs/DEPLOY.vi.md).

### Bản chạy nhanh có những gì

Image phát hành chứa core và mọi module nền (mọi thư mục trong `modules/` trừ module mẫu `notes`), và
máy chủ mặc định chạy hết — xem [`docs/MODULES.vi.md`](docs/MODULES.vi.md) về các hạng và cách bỏ một module
bằng `AUTOXIDE_MODULES`. `GET /api/v1/kernel/modules` liệt kê module đang chạy trên máy chủ của bạn. Mỗi module
trả lời dưới `/api/v1/<module>`.

| Mảng | Module |
| --- | --- |
| Tài khoản và quyền | `auth` (đăng nhập, role, API key, xác thực hai bước, passkey), `organizations` (đơn vị tổ chức, cài đặt), `audit`, `idempotency` |
| Nền tảng | `files`, `mail`, `notifications` (tin bảo mật và giao dịch), `webhooks`, `address` (đơn vị hành chính Việt Nam) |
| Tuân thủ | `privacy` (mục đích xử lý và sổ đồng ý, yêu cầu của chủ thể dữ liệu với thời hạn luật định, sổ sự cố lộ lọt) |

Không phải bật gì để thử, và module bạn không ghi dữ liệu thì không tốn gì. Module nói chuyện với dịch vụ
bên ngoài (SMTP, S3, nhà cung cấp SMS hay push) không gửi gì ra ngoài cho tới khi bạn cấu hình. Xem danh
sách module cần permission `kernel.modules.read` (quản trị viên có sẵn).

### Sửa một bản ghi: `If-Match`

Đọc một bản ghi trả phiên bản của nó trong header `ETag`. Gửi lại giá trị đó trong `If-Match` khi sửa
bản ghi, để hai người không ghi đè lên nhau: phiên bản cũ nhận `412`, và endpoint bắt buộc header này
trả `428` khi thiếu. (Endpoint sửa đơn vị trong ví dụ dưới coi header này là tuỳ chọn; endpoint nào bắt buộc
thì mô tả của nó nói rõ.)

```bash
# Đọc một đơn vị tổ chức và giữ header ETag (một số trong ngoặc kép, như "1763700000000000")
curl -sS -i http://127.0.0.1:8080/api/v1/organizations/units/<id> -H 'Authorization: Bearer <access token>'
# Sửa nó kèm ETag đó
curl -sS -X PATCH http://127.0.0.1:8080/api/v1/organizations/units/<id> \
  -H 'Authorization: Bearer <access token>' -H 'If-Match: <the ETag>' \
  -H 'Content-Type: application/json' -d '{"name":"A new name"}'
```

[`docs/guides/errors.vi.md`](docs/guides/errors.vi.md) cho thấy từng câu trả lời (`428`, `412`)
bằng ví dụ chạy thật.

## Chạy thử bằng Docker (không cần build)

Như mục [Chạy nhanh](#chạy-nhanh), làm từng bước bằng `docker run` (dùng được với mọi bản phát
hành): không phải biên dịch gì, SQLite nằm trong một Docker volume. Bạn cần [Docker](https://docs.docker.com/get-docker/) và `openssl`.
Image nặng khoảng 410 MB trên đĩa, máy chủ sẵn sàng khoảng một giây sau khi khởi động.

```bash
# Hai secret, tự sinh ở đây và giữ trong một file (dùng đúng giá trị này ở mọi lần chạy; không commit)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > autoxide.env
chmod 600 autoxide.env

IMAGE=ghcr.io/thuongtamduy/autoxide:latest   # hay ghim một bản ở trang GitHub Releases (X.Y.Z)
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

# 1. Tạo bảng (máy chủ không khởi động được nếu chưa làm bước này; làm lại sau mỗi lần cập nhật)
$RUN $IMAGE migrate up
# 2. Quản trị viên đầu tiên: mật khẩu mạnh được in ra một lần
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin
# 3. Dữ liệu tham chiếu (đơn vị hành chính); chạy lại lần nữa vẫn an toàn
$RUN $IMAGE task address.import
# 4. Chạy máy chủ (nó lắng nghe bên trong container; lệnh này mở ra chỉ trên máy này)
docker run -d --name autoxide --restart unless-stopped --env-file autoxide.env \
  -v autoxide-data:/var/lib/autoxide/data -p 127.0.0.1:8080:8080 $IMAGE serve

curl http://127.0.0.1:8080/health/ready     # {"data":{"status":"ok"}}
$RUN $IMAGE doctor                           # còn thiếu gì trước khi đưa lên thật
```

Giữ `-v autoxide-data:/var/lib/autoxide/data` ở mọi lệnh: database, file tải lên và mail nằm
trong volume đó, thiếu nó thì mất cùng container. Bản backup phải ghi vào một thư mục bạn gắn
vào, không phải một đường dẫn bên trong container (`mkdir backups && sudo chown 10001 backups`,
rồi thêm `-v "$PWD/backups:/backups"` và chạy `backup /backups/<tên>`). Đăng nhập như ở mục
[Chạy nhanh](#chạy-nhanh) (`POST /api/v1/auth/login` tới `http://127.0.0.1:8080`). Với PostgreSQL, reverse proxy có HTTPS,
cập nhật và restore, xem [`docs/DEPLOY.vi.md`](docs/DEPLOY.vi.md).

**Không có Docker?** Build binary và chạy bằng tay (build từ mã nguồn: [`docs/BUILD-FROM-SOURCE.vi.md`](docs/BUILD-FROM-SOURCE.vi.md)): [`docs/DEPLOY.vi.md`, mục B](docs/DEPLOY.vi.md#b-một-binary-với-sqlite)
(SQLite) hay [B+](docs/DEPLOY.vi.md#b-một-binary-với-postgresql-từ-đầu) (PostgreSQL). Hai secret để trong `.env`,
`autoxide migrate up` chạy trước `autoxide serve`, và `AUTOXIDE_HTTP_ADDRESS` đổi địa chỉ nghe.

## Module của riêng bạn

Cần Rust 1.99 trở lên (`rustup update stable`).

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks && cd bookmarks && ./check.sh
```

tạo repo của một module — module, máy chủ chạy nó cạnh các module chính thức, test trên SQLite và PostgreSQL, CI,
README và luật cho AI agent — và `cargo autoxide check` kiểm nó theo luật của core. Không cần bản checkout Autoxide:
[`docs/GETTING-STARTED.vi.md`](docs/GETTING-STARTED.vi.md#3-module-của-riêng-bạn-cargo-autoxide-new).

## Bố cục dự án

| Đường dẫn        | Là gì                                                                   |
| ---------------- | ----------------------------------------------------------------------- |
| `crates/kernel`  | Nền mà mọi module dựa vào. Không biết module nào.                       |
| `crates/app`     | Binary `autoxide`: nơi duy nhất đăng ký module.                         |
| `crates/testkit` | Đồ dùng cho test: mỗi test một database riêng, trên SQLite hoặc PostgreSQL. |
| `modules/<tên>` | Mỗi module nền một crate, sở hữu bảng của mình (`auth`, `organizations`, `address`, `audit`, `files`, `mail`, `notifications`, `webhooks`, `idempotency`, `privacy`), cùng module mẫu `notes` cho người viết module. |
| `crates/cli`     | Lệnh `cargo autoxide`: tạo (`new`) và kiểm (`check`) module ở repo riêng. |
| `xtask`          | Công cụ cho người phát triển: `cargo xtask check` kiểm ranh giới workspace. |
| `gate.sh`        | Gate chất lượng. Một thay đổi chỉ xong khi lệnh này xanh.               |

Module sở hữu bảng của mình, chỉ gọi nhau qua trait đã công bố, và không bao giờ
dùng foreign key xuyên module. Gate tự động kiểm các luật này.

## Tài liệu

- [`docs/GETTING-STARTED.vi.md`](docs/GETTING-STARTED.vi.md) — demo, các request đầu tiên, CORS
- [`docs/BUILD-FROM-SOURCE.vi.md`](docs/BUILD-FROM-SOURCE.vi.md) — build từ mã nguồn, cấu hình, test
- [`docs/FEATURES.vi.md`](docs/FEATURES.vi.md) — core gồm những gì: tài khoản, phiên, file, mail, webhook, danh sách tính năng
- [`docs/STACK.md`](docs/STACK.md) — dùng thư viện nào và vì sao
- [`docs/DECISIONS.md`](docs/DECISIONS.md) — các quyết định đang áp dụng, theo chủ đề (không ghi lịch sử; git giữ)
- [`CLAUDE.md`](CLAUDE.md) — luật cho người đóng góp, là người hay AI agent
- [`CHANGELOG.md`](CHANGELOG.md) — thay đổi của từng bản phát hành (tiếng Anh); image
  Docker đã phát hành ở `ghcr.io/thuongtamduy/autoxide`
- [`docs/COMPATIBILITY.vi.md`](docs/COMPATIBILITY.vi.md) — thứ giữ ổn định từ phiên bản chính ổn định đầu tiên (API, mã lỗi, cấu hình,
  migration, Rust API cho module) và thứ có thể đổi
- [`docs/guides/`](docs/guides/README.vi.md) — hướng dẫn API theo tình huống, có ví dụ `curl` và
  TypeScript chạy như test: ứng dụng web hay điện thoại, đăng nhập, API key, gọi lại an toàn,
  pagination, lỗi, nối AI agent qua MCP, truy vấn bằng GraphQL
- [`sdk/typescript/`](sdk/typescript/README.vi.md) — client TypeScript có kiểu, sinh từ
  `docs/openapi.json` (dựng ứng dụng web với nó: [`docs/guides/web-app.vi.md`](docs/guides/web-app.vi.md)); [`docs/mcp-tools.json`](docs/mcp-tools.json) — hợp đồng của mọi tool MCP; [`docs/schema.graphql`](docs/schema.graphql) — schema GraphQL chiếu từ `docs/openapi.json`
- [`sdk/python/`](sdk/python/README.vi.md) — client Python có kiểu (chỉ thư viện chuẩn), sinh từ
  `docs/openapi.json`: mỗi operation một method
- [`docs/DEPLOY.vi.md`](docs/DEPLOY.vi.md) — cài đặt và deploy: Docker Compose với
  PostgreSQL hoặc một binary với SQLite, reverse proxy, cập nhật, backup
- [`docs/MODULES.vi.md`](docs/MODULES.vi.md) — các module đi kèm core, hạng của chúng, và cách chọn module
  nào chạy (`AUTOXIDE_MODULES`)
- [`docs/ADDRESS.vi.md`](docs/ADDRESS.vi.md) — đơn vị hành chính và địa chỉ: đọc danh mục, nhập
  danh mục chính thức
- [`docs/AUDIT.vi.md`](docs/AUDIT.vi.md) — nhật ký audit: bộ lọc, ai thấy gì, xuất file, kiểm chống sửa,
  che dữ liệu nhạy cảm và thời hạn giữ
- [`docs/PRIVACY.vi.md`](docs/PRIVACY.vi.md) — tuân thủ dữ liệu cá nhân: mục đích và đồng ý, yêu cầu của chủ
  thể dữ liệu và thời hạn luật định, sổ sự cố
- [`docs/NOTIFICATIONS.vi.md`](docs/NOTIFICATIONS.vi.md) — thông báo: loại tin bảo mật và giao dịch, kênh,
  hộp thư và tuỳ chọn, khai một loại trong module
- [`docs/ACCESS.vi.md`](docs/ACCESS.vi.md) — phân quyền: permission, role, API key và agent, step-up,
  nhân sự nền tảng vào hỗ trợ và xem như, cách module khai permission
- [`docs/MODULE_GUIDE.vi.md`](docs/MODULE_GUIDE.vi.md) — cách viết module nghiệp vụ của sản phẩm bạn,
  bắt đầu từ module mẫu [`modules/notes`](modules/notes) (mặc định không đăng ký)

Ba tài liệu điều hành dự án — `docs/STACK.md`, `docs/DECISIONS.md` và `CLAUDE.md` — viết bằng tiếng Việt, thuật ngữ
kỹ thuật giữ nguyên tiếng Anh; [`AGENTS.md`](AGENTS.md) là bản tóm tắt luật bằng tiếng Anh. Tài liệu cho người dùng
(README này, hướng dẫn cài đặt và sử dụng, mô tả API) viết bằng tiếng Anh, kèm bản dịch tiếng Việt song song.

## Đóng góp

Trong lúc làm, `./gate.sh --quick` kiểm một thay đổi ở một module trong chưa tới một phút: nó chạy test
của các crate bạn đã sửa (và của các crate phụ thuộc vào chúng), chỉ trên SQLite. Trước khi
merge, chạy `./gate.sh` đầy đủ; một thay đổi chỉ được nhận khi gate đầy đủ xanh trên cả
SQLite và PostgreSQL. Không bao giờ commit secret — chỉ `.env.example` được nằm
trong Git, `.env` thì không. [`.github/CONTRIBUTING.vi.md`](.github/CONTRIBUTING.vi.md) hướng dẫn chuẩn
bị máy, những luật quan trọng nhất và cách gửi thay đổi.

Mỗi commit có một dòng `Signed-off-by` ([DCO](docs/DCO), `git commit -s`). Câu hỏi: [`.github/SUPPORT.vi.md`](.github/SUPPORT.vi.md). Quyết
định được đưa ra thế nào và cách đề xuất thay đổi: [`.github/GOVERNANCE.vi.md`](.github/GOVERNANCE.vi.md). Xây và đăng module của riêng bạn:
[`docs/MODULE_ECOSYSTEM.vi.md`](docs/MODULE_ECOSYSTEM.vi.md). Dùng tên dự án: [`docs/TRADEMARK.vi.md`](docs/TRADEMARK.vi.md).

## Bảo mật

Tìm thấy lỗ hổng? Đừng mở issue công khai: hãy báo riêng theo
[`.github/SECURITY.vi.md`](.github/SECURITY.vi.md), nơi cũng ghi những phiên bản được vá bảo mật.
[`docs/THREAT_MODEL.vi.md`](docs/THREAT_MODEL.vi.md) mô tả các ranh giới tin cậy của core, control ở từng
ranh giới và những gì còn mở.

## License

Phát hành theo một trong hai license, bạn tự chọn:

- Apache License, phiên bản 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

Trừ khi bạn nêu rõ điều ngược lại, mọi đóng góp bạn chủ ý gửi để đưa vào dự án này,
theo định nghĩa trong license Apache-2.0, sẽ được cấp phép kép như trên, không kèm
thêm điều khoản hay điều kiện nào.

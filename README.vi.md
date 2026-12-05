# Autoxide

[English](README.md) · **Tiếng Việt**

Autoxide là một lõi backend mã nguồn mở viết bằng Rust. Core được dựng trước;
module nghiệp vụ cắm vào sau. Một bộ code chạy được trên **cả SQLite và
PostgreSQL**, có REST API mô tả bằng OpenAPI, và được thiết kế để AI agent dùng
được như con người.

Autoxide là nền cho sản phẩm mới. Nó không gắn với một công ty hay một ngành nào:
core không chứa khái niệm nghiệp vụ — những thứ đó thuộc về module.

**Có gì.** Một core đa khách (khách, cây tổ chức, gói và hạn mức), tài khoản và phân quyền (mật khẩu,
đăng nhập hai bước, passkey, API key), REST API kèm hợp đồng OpenAPI, endpoint MCP để AI agent làm việc với
cùng permission như con người, cùng job queue, event, webhook, lưu file, mail, audit, backup và restore.
Module nghiệp vụ (danh mục, đơn hàng, đặt lịch, nội dung…) là ví dụ dựng trên core: phần lớn ở hạng **thử
nghiệm**, tắt sẵn và không nằm trong cam kết tương thích 1.0 ([`docs/COMPATIBILITY.vi.md`](docs/COMPATIBILITY.vi.md)).
Có sẵn một ví dụ: gói tuân thủ cho Việt Nam (gói dữ liệu thuế có ngày hiệu lực, hoá đơn và chứng từ kế toán,
danh mục đơn vị hành chính chính thức, quy định bảo vệ dữ liệu). Nhà cung cấp thanh toán, SMS, vận chuyển và
hoá đơn điện tử nằm sau các interface; năm bộ nối đã có ở hạng thử nghiệm, chưa chạy thử với tài khoản thật.

## Chạy thử bằng một lệnh

Chỉ muốn xem thử? `autoxide demo` không cần cài đặt gì: tự tạo một thư mục, database SQLite, secret ngẫu
nhiên và một quản trị viên, nạp dữ liệu tham chiếu cùng chút dữ liệu mẫu, rồi in mật khẩu quản trị ra màn hình. Trang xem API mở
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
curl -fsSLO https://raw.githubusercontent.com/thuongtamduy/autoxide/main/compose.quickstart.yml
# Hai secret, giữ trong .env cạnh file đó (không commit)
printf 'AUTOXIDE_AUTH_TOKEN_SECRET=%s\nAUTOXIDE_SECRET_KEY=%s\n' \
  "$(openssl rand -base64 48 | tr -d '\n')" "$(openssl rand -base64 48 | tr -d '\n')" > .env

docker compose -f compose.quickstart.yml up -d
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

Image phát hành chứa mọi module của binary `autoxide` (mọi thư mục trong `modules/` trừ module mẫu
`notes`). Máy chủ mặc định chạy các module hạng core và chính thức; module hạng thử nghiệm (đánh dấu
\* bên dưới) tắt cho tới khi bạn nêu tên trong `AUTOXIDE_MODULES` — xem
[`docs/MODULES.vi.md`](docs/MODULES.vi.md) về các hạng và cách chọn. Quickstart bật sẵn các module
thương mại, `tax`, `ledger` và `invoices` (`AUTOXIDE_MODULES` trong `compose.quickstart.yml`).
`GET /api/v1/kernel/modules` liệt kê module đang chạy trên máy chủ của bạn. Mỗi module trả lời dưới
`/api/v1/<module>`.

| Mảng | Module |
| --- | --- |
| Tài khoản và quyền | `auth` (đăng nhập, role, API key, xác thực hai bước, passkey), `organizations` (khách, đơn vị, cửa hàng), `audit`, `idempotency` |
| Nền tảng | `files`, `mail`, `notifications`, `webhooks`, `ai` (tắt tới khi bạn cấu hình nhà cung cấp), `address` (đơn vị hành chính Việt Nam), `compliance`, `plans` (gói và thuê bao), `reporting`\*, `automations`\* |
| Website | `content` (bài viết, trang), `media`, `menus`, `forms`, `newsletter`\*, `comments`\*, `analytics`\* |
| Thương mại | `catalog`\*, `inventory`\*, `promotions`\*, `shipping`\*, `orders`\*, `customers`\*, `tax`\*, `ledger`\* (tiền), `invoices`\* |
| Dịch vụ | `bookings`\*, `support`\*, `conversations`\* |

Không phải bật gì để thử các module hạng core và chính thức, và module bạn không ghi dữ liệu thì
không tốn gì. Module nói chuyện với dịch vụ bên ngoài (nhà cung cấp AI, đối tác thanh toán hay vận
chuyển, SMTP) không gửi gì ra ngoài cho tới khi bạn cấu hình. Mỗi khách được dùng module nào do gói
của khách quyết ([`docs/PLANS.vi.md`](docs/PLANS.vi.md)); tập module máy chủ chạy chọn bằng
`AUTOXIDE_MODULES` ([`docs/MODULES.vi.md`](docs/MODULES.vi.md)), và xem danh sách cần permission
`kernel.modules.read` (quản trị viên có sẵn).

### Sửa một bản ghi: `If-Match`

Đọc một bản ghi trả phiên bản của nó trong header `ETag`. Gửi lại giá trị đó trong `If-Match` khi sửa
bản ghi, để hai người không ghi đè lên nhau: phiên bản cũ nhận `412`, và endpoint bắt buộc header này
trả `428` khi thiếu.

```bash
# Đọc bài viết và giữ header ETag (một số trong ngoặc kép, như "1763700000000000")
curl -sS -i http://127.0.0.1:8080/api/v1/content/entries/<id> -H 'Authorization: Bearer <access token>'
# Sửa bài viết kèm ETag đó
curl -sS -X PATCH http://127.0.0.1:8080/api/v1/content/entries/<id> \
  -H 'Authorization: Bearer <access token>' -H 'If-Match: <the ETag>' \
  -H 'Content-Type: application/json' -d '{"title":"A new title"}'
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

IMAGE=ghcr.io/thuongtamduy/autoxide:0.21.0   # một bản phát hành ở trang GitHub Releases
RUN="docker run --rm --env-file autoxide.env -v autoxide-data:/var/lib/autoxide/data"

# 1. Tạo bảng (máy chủ không khởi động được nếu chưa làm bước này; làm lại sau mỗi lần cập nhật)
$RUN $IMAGE migrate up
# 2. Quản trị viên đầu tiên: mật khẩu mạnh được in ra một lần
$RUN $IMAGE user create --email you@example.com --name "Your Name" --admin
# 3. Dữ liệu tham chiếu (địa chỉ, thuế, giới hạn khuyến mãi); chạy lại lần nữa vẫn an toàn
$RUN $IMAGE task address.import
$RUN $IMAGE task tax.import_pack
$RUN $IMAGE task promotions.load_legal_data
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
| `modules/<tên>` | Mỗi module một crate, sở hữu bảng của mình (`auth` tài khoản và đăng nhập, `audit`, `files`, `mail`, `webhooks`, `content`, `media`, `catalog`, `orders`… — khoảng ba mươi module; `ls modules` liệt kê hết, các mục ở trên nói từng module làm gì). |
| `crates/cli`     | Lệnh `cargo autoxide`: tạo (`new`) và kiểm (`check`) module ở repo riêng. |
| `xtask`          | Công cụ cho người phát triển: `cargo xtask check` kiểm ranh giới workspace. |
| `gate.sh`        | Gate chất lượng. Một thay đổi chỉ xong khi lệnh này xanh.               |

Module sở hữu bảng của mình, chỉ gọi nhau qua trait đã công bố, và không bao giờ
dùng foreign key xuyên module. Gate tự động kiểm các luật này.

## Tài liệu

- [`docs/GETTING-STARTED.vi.md`](docs/GETTING-STARTED.vi.md) — demo, các request đầu tiên, CORS
- [`docs/BUILD-FROM-SOURCE.vi.md`](docs/BUILD-FROM-SOURCE.vi.md) — build từ mã nguồn, cấu hình, test
- [`docs/FEATURES.vi.md`](docs/FEATURES.vi.md) — core gồm những gì: tài khoản, phiên, file, mail, webhook, danh sách tính năng
- [`STACK.md`](STACK.md) — dùng thư viện nào và vì sao
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — dựng gì, theo thứ tự nào
- [`docs/DECISIONS.md`](docs/DECISIONS.md) — các quyết định đang áp dụng, theo chủ đề (không ghi lịch sử; git giữ)
- [`CLAUDE.md`](CLAUDE.md) — luật cho người đóng góp, là người hay AI agent
- [`CHANGELOG.md`](CHANGELOG.md) — thay đổi của từng bản phát hành (tiếng Anh); image
  Docker đã phát hành ở `ghcr.io/<owner>/autoxide`
- [`docs/COMPATIBILITY.vi.md`](docs/COMPATIBILITY.vi.md) — thứ giữ ổn định từ 1.0 (API, mã lỗi, cấu hình,
  migration, Rust API cho module) và thứ có thể đổi
- [`docs/guides/`](docs/guides/README.vi.md) — hướng dẫn API theo tình huống, có ví dụ `curl` và
  TypeScript chạy như test: website, đăng nhập, API key, gọi lại an toàn, pagination, lỗi,
  nối AI agent qua MCP, truy vấn bằng GraphQL
- [`sdk/typescript/`](sdk/typescript/README.vi.md) — client TypeScript có kiểu, sinh từ
  `docs/openapi.json` (dựng ứng dụng web với nó: [`docs/guides/web-app.vi.md`](docs/guides/web-app.vi.md)); [`docs/mcp-tools.json`](docs/mcp-tools.json) — hợp đồng của mọi tool MCP; [`docs/schema.graphql`](docs/schema.graphql) — schema GraphQL chiếu từ `docs/openapi.json`
- [`sdk/python/`](sdk/python/README.vi.md) — client Python có kiểu (chỉ thư viện chuẩn), sinh từ
  `docs/openapi.json`: mỗi operation một method
- [`docs/DEPLOY.vi.md`](docs/DEPLOY.vi.md) — cài đặt và deploy: Docker Compose với
  PostgreSQL hoặc một binary với SQLite, reverse proxy, cập nhật, backup
- [`docs/MEDIA.vi.md`](docs/MEDIA.vi.md) — dùng thư viện media: tải lên, thư mục, link
  công khai, cache, thùng rác
- [`docs/CONTENT.vi.md`](docs/CONTENT.vi.md) — dùng module nội dung: bản nháp, đăng, trang
  và địa chỉ, ngôn ngữ, endpoint công khai cho website, xem trước
- [`docs/AI.vi.md`](docs/AI.vi.md) — tính năng AI: bật với từng nhà cung cấp, embedding, chi
  phí và giới hạn, gửi gì đi, giới hạn cho AI agent
- [`docs/FORMS.vi.md`](docs/FORMS.vi.md) — dùng module biểu mẫu: định nghĩa form, hiện
  trên website, chống spam, hộp thư, yêu cầu dữ liệu theo email
- [`docs/NEWSLETTER.vi.md`](docs/NEWSLETTER.vi.md) — dùng module bản tin: danh sách, ô đăng ký,
  trang xác nhận và trang lựa chọn của website, chiến dịch, bounce, lưu ý pháp lý
- [`docs/COMMENTS.vi.md`](docs/COMMENTS.vi.md) — dùng module bình luận: đích, luồng và ô bình
  luận của website, kiểm duyệt, báo cáo và cấm, mail báo trả lời, lưu ý pháp lý
- [`docs/MENUS.vi.md`](docs/MENUS.vi.md) — dùng module menu: mục, đối tượng của module khác, nhãn,
  endpoint công khai và cache, chuyển từ menu của module nội dung
- [`docs/BOOKINGS.vi.md`](docs/BOOKINGS.vi.md) — đặt lịch dịch vụ: dịch vụ, nhân viên và phòng, lịch
  tuần theo múi giờ của nút, giờ trống, cọc qua đối tác thanh toán, chính sách huỷ, nhắc lịch, khách
  vãng lai đặt bằng mã điện thoại
- [`docs/CUSTOMERS.vi.md`](docs/CUSTOMERS.vi.md) — khách hàng: hồ sơ theo tài khoản hay số điện thoại, lịch
  sử mua từ đơn hàng, che liên hệ và xem đủ có audit, nhóm tay và nhóm theo quy tắc
- [`docs/SUPPORT.vi.md`](docs/SUPPORT.vi.md) — phiếu hỗ trợ khách hàng: khách vãng lai dùng token phiếu,
  phạm vi nhân viên theo nút, nhóm và phân công, hạn trả lời theo giờ làm, chuyển khiếu nại, bản nháp AI
- [`docs/ANALYTICS.vi.md`](docs/ANALYTICS.vi.md) — phân tích truy cập không cookie: gửi sự kiện từ
  website, báo cáo, phễu, đồng ý cho theo dõi theo người, ghi chú pháp lý
- [`docs/ADDRESS.vi.md`](docs/ADDRESS.vi.md) — đơn vị hành chính và địa chỉ: đọc danh mục, nhập
  danh mục chính thức
- [`docs/CATALOG.vi.md`](docs/CATALOG.vi.md) — sản phẩm: biến thể, danh mục, bảng giá có lịch sử,
  sàn giá
- [`docs/PROMOTIONS.vi.md`](docs/PROMOTIONS.vi.md) — khuyến mại: giảm tự động, coupon, voucher, cộng dồn,
  giữ lượt cho đơn hàng, hạn mức pháp luật là dữ liệu có ngày hiệu lực
- [`docs/TAX.vi.md`](docs/TAX.vi.md) — thuế: gói dữ liệu thuế Việt Nam, tính thuế, hồ sơ thuế
- [`docs/MONEY.vi.md`](docs/MONEY.vi.md) — tiền: sổ cái, thanh toán và chế độ dòng tiền, VietQR, chứng từ kế
  toán, tỉ giá, in chứng từ, xuất dữ liệu kế toán, lưu chứng từ 10 năm
- [`docs/NOTIFICATIONS.vi.md`](docs/NOTIFICATIONS.vi.md) — thông báo: loại và nhóm, kênh, đồng ý và
  khung giờ của tin quảng cáo, hộp thư và tuỳ chọn, khai một loại trong module
- [`docs/ACCESS.vi.md`](docs/ACCESS.vi.md) — phân quyền: permission, role, API key và agent, step-up,
  nhân sự nền tảng vào hỗ trợ và xem như, cách module khai permission
- [`docs/MODULE_GUIDE.vi.md`](docs/MODULE_GUIDE.vi.md) — cách viết một module, bắt đầu
  từ module mẫu [`modules/notes`](modules/notes) (mặc định không đăng ký)

Bốn tài liệu đầu điều hành dự án và được viết bằng tiếng Việt, thuật ngữ kỹ thuật
giữ nguyên tiếng Anh. Tài liệu cho người dùng (README này, hướng dẫn cài đặt và sử
dụng, mô tả API) viết bằng tiếng Anh, kèm bản dịch tiếng Việt song song.

## Đóng góp

Trong lúc làm, `./gate.sh --quick` kiểm một thay đổi ở một module trong chưa tới một phút: nó chạy test
của các crate bạn đã sửa (và của các crate phụ thuộc vào chúng), chỉ trên SQLite. Trước khi
merge, chạy `./gate.sh` đầy đủ; một thay đổi chỉ được nhận khi gate đầy đủ xanh trên cả
SQLite và PostgreSQL. Không bao giờ commit secret — chỉ `.env.example` được nằm
trong Git, `.env` thì không. [`CONTRIBUTING.vi.md`](CONTRIBUTING.vi.md) hướng dẫn chuẩn
bị máy, những luật quan trọng nhất và cách gửi thay đổi.

Mỗi commit có một dòng `Signed-off-by` ([DCO](DCO), `git commit -s`). Câu hỏi: [`SUPPORT.vi.md`](SUPPORT.vi.md). Quyết
định được đưa ra thế nào và cách đề xuất thay đổi: [`GOVERNANCE.vi.md`](GOVERNANCE.vi.md). Dự án đang đi đâu (tiếng Anh):
[`docs/ROADMAP.public.md`](docs/ROADMAP.public.md). Xây và đăng module của riêng bạn:
[`docs/MODULE_ECOSYSTEM.vi.md`](docs/MODULE_ECOSYSTEM.vi.md). Dùng tên dự án: [`TRADEMARK.vi.md`](TRADEMARK.vi.md).

## Bảo mật

Tìm thấy lỗ hổng? Đừng mở issue công khai: hãy báo riêng theo
[`SECURITY.vi.md`](SECURITY.vi.md), nơi cũng ghi những phiên bản được vá bảo mật.
[`docs/THREAT_MODEL.vi.md`](docs/THREAT_MODEL.vi.md) mô tả các ranh giới tin cậy của core, control ở từng
ranh giới và những gì còn mở.

## License

Phát hành theo một trong hai license, bạn tự chọn:

- Apache License, phiên bản 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

Trừ khi bạn nêu rõ điều ngược lại, mọi đóng góp bạn chủ ý gửi để đưa vào dự án này,
theo định nghĩa trong license Apache-2.0, sẽ được cấp phép kép như trên, không kèm
thêm điều khoản hay điều kiện nào.

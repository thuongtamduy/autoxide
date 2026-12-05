# Bắt đầu

Ba cách thử Autoxide, từ ít việc nhất đến nhiều việc nhất. Cả ba cho cùng một máy chủ: REST API, tài liệu
OpenAPI, endpoint MCP cho AI agent và một tài khoản quản trị.

## 1. Demo (khoảng hai phút)

`autoxide demo` là máy chủ dùng xong bỏ để xem thử, không cần cấu hình gì. Lần đầu nó tạo thư mục
`autoxide-demo` (đổi bằng `--dir`) với database SQLite, secret ngẫu nhiên, quản trị viên
`admin@example.com`, dữ liệu tham chiếu (địa chỉ, thuế, giới hạn khuyến mãi) và dữ liệu mẫu (menu website
`main`, ở `GET /api/v1/menus`), rồi in mật khẩu ra màn
hình. Chạy lại thì tiếp tục với dữ liệu cũ. Dừng bằng Ctrl+C.

Bằng Docker:

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 ghcr.io/thuongtamduy/autoxide:latest demo
```

Container dừng là dữ liệu mất. Muốn giữ, thêm một volume và đặt thư mục demo vào đó:

```bash
docker run --rm -it -p 127.0.0.1:8080:8080 -v autoxide-demo:/var/lib/autoxide/data \
  ghcr.io/thuongtamduy/autoxide:latest demo --dir data
```

Bằng binary tải về (không cần Docker hay Rust): lấy file đúng hệ điều hành ở [trang phát hành](https://github.com/thuongtamduy/autoxide/releases/latest)
— `x86_64-unknown-linux-gnu` hay `aarch64-unknown-linux-gnu` cho Linux, `aarch64-apple-darwin` (chip Apple) hay
`x86_64-apple-darwin` (chip Intel) cho Mac, `x86_64-pc-windows-msvc` (`.zip`) cho Windows —
giải nén và chạy `./autoxide demo` (`autoxide.exe demo` trên Windows). File phát hành có checksum và chứng
thực nguồn gốc build: [`VERIFYING.vi.md`](VERIFYING.vi.md). File macOS và Windows chưa ký bằng chứng chỉ của
Apple hay Microsoft, nên hệ điều hành có thể cảnh báo lần đầu:

- macOS: `xattr -d com.apple.quarantine ./autoxide`, rồi chạy lại.
- Windows: SmartScreen, "More info", "Run anyway".

Rồi mở `http://127.0.0.1:8080/api/docs` xem tài liệu API và đăng nhập bằng tài khoản quản trị đã in
(`POST /api/v1/auth/login`).

### Các request đầu tiên

Đăng nhập, giữ token, tạo một bài viết rồi liệt kê lại (`jq` chỉ để lấy token ra; `--json` cần curl 7.82 trở lên; `uuidgen` sinh id ngẫu nhiên, Linux tối giản không có thì `cat /proc/sys/kernel/random/uuid` làm cùng việc).
Dùng mật khẩu demo đã in:

```bash
API=http://127.0.0.1:8080
TOKEN=$(curl -sS $API/api/v1/auth/login --json '{"email":"admin@example.com","password":"<mật khẩu đã in>"}' | jq -r .data.access_token)

curl -sS $API/api/v1/content/entries -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" --json '{
  "kind": "post",
  "title": "Hello from Autoxide",
  "body": {"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"My first post."}]}]}
}'

curl -sS "$API/api/v1/content/entries?kind=post" -H "Authorization: Bearer $TOKEN"
```

Bài mới là bản nháp (`status: draft`) và hiện trong danh sách. Mọi endpoint, kèm trường và permission cần có, nằm ở
trang tra cứu API `/api/docs`. Module mẫu `notes` (ví dụ dạy cho người viết module) không có trong file phát hành hay
image Docker: module cho website ở đây là `content`.

### Khi cổng đang bận

Demo kiểm cổng trước khi in bất cứ gì. Nếu `127.0.0.1:8080` đã bị chiếm, nó dừng với lỗi nêu cách sửa:
`AUTOXIDE_HTTP_ADDRESS=127.0.0.1:8081 ./autoxide demo` (tên biến đúng là vậy; không có `AUTOXIDE_PORT`). Với Docker thì
publish cổng khác của máy chủ: `-p 127.0.0.1:8081:8080`.

Demo luôn dùng file SQLite riêng trong thư mục demo: nó bỏ qua `DATABASE_URL` trong môi trường và `.env`, nên không thể chạm vào database thật. `--database-url <url>` trỏ nó tới database khác khi bạn chủ ý.

Demo cũng tắt các dịch vụ bên ngoài lấy từ môi trường (mail SMTP, kho file S3, OpenTelemetry, nhà cung cấp AI, module bộ nối): thư được ghi ra file và file tải lên nằm trong thư mục demo. `--keep-external-services` giữ chúng khi bạn chủ ý.

Không dùng cho production: secret nằm trong một file thường ở thư mục demo, và trang tài liệu API nạp
script xem từ một CDN công cộng.

### Gọi API từ trình duyệt (CORS)

Ứng dụng web ở origin khác — `http://localhost:5173` của Vite, `http://localhost:3000` của Next.js — bị trình
duyệt chặn ("blocked by CORS policy") cho tới khi máy chủ cho phép origin đó. Liệt kê các origin trong
`AUTOXIDE_HTTP_CORS_ORIGINS`, ngăn cách bằng dấu phẩy (đúng scheme, host và port, không có `/` ở cuối):

```bash
AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173,http://localhost:3000 ./autoxide demo
```

Với Docker: `docker run --rm -it -p 127.0.0.1:8080:8080 -e AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173
ghcr.io/thuongtamduy/autoxide:latest demo`. `*` cho phép mọi origin; chỉ dùng để thử.

- Trình duyệt được gửi `Authorization`, `Content-Type`, `Accept-Language`, `If-Match`, `If-None-Match`,
  `Idempotency-Key`, `Autoxide-Tenant` và `X-Request-Id`, với `GET`, `POST`, `PUT`, `PATCH` và `DELETE`.
- JavaScript đọc được các header sau của câu trả lời: `ETag`, `Location`, `Retry-After`, `X-Request-Id`,
  `Idempotent-Replayed`, `Content-Disposition`, `Content-Range`, `Accept-Ranges`, `Link`, `Deprecation`,
  `Sunset` và `Mcp-Session-Id`.
- Đăng nhập dùng bearer token trong header `Authorization`, không dùng cookie: đừng đặt
  `credentials: "include"`.

Tiếp theo: [Dựng ứng dụng web với Autoxide](guides/web-app.vi.md) — client TypeScript, đăng nhập và giữ phiên,
`ETag`, lỗi, tải ảnh và trang công khai, kèm cả file `api.ts` để chép.

## 2. Quickstart (bản cài một máy chủ thật)

Docker Compose, volume cho dữ liệu, secret của riêng bạn: xem mục Chạy nhanh trong
[README](../README.vi.md#chạy-nhanh). PostgreSQL, nhiều máy chủ và HTTPS: [`DEPLOY.vi.md`](DEPLOY.vi.md).

## 3. Module của riêng bạn (`cargo autoxide new`)

Tính năng của bạn nằm trong một module, ở repo của bạn — không cần bản sao Autoxide. Cài lệnh `cargo autoxide` một lần
(Rust từ [rustup.rs](https://rustup.rs); `vX.Y.Z` là bản bạn dựa vào, xem trang phát hành), rồi tạo và test module. Lệnh cần Rust 1.99 trở lên (`rustup update stable`; `cargo` cũ hơn dừng với
"requires rustc 1.99 or newer"). Bản phát hành chỉ có lệnh này nếu tag của nó chứa `crates/cli` (`v0.21.0` chưa có): tới
bản kế tiếp, cài từ nhánh main (`--branch main` thay cho `--tag vX.Y.Z`) và đưa cho `cargo autoxide new` đường dẫn một
bản checkout Autoxide bằng `--core-path <checkout>`.

```bash
cargo install --git https://github.com/thuongtamduy/autoxide --tag vX.Y.Z autoxide-cli
cargo autoxide new bookmarks     # module `bookmarks`, máy chủ `acme` chạy nó, test, CI, README, AGENTS.md
cd bookmarks && ./check.sh       # định dạng, lint, mọi test trên SQLite (lần build đầu mất khoảng 10–25 phút trên máy 4 core: module ngoài biên dịch lại cả core)
cargo autoxide check             # luật của core, kèm cách sửa từng lỗi
```

`--entity <tên>` đặt tên một bản ghi khi nó không phải tên module bỏ chữ `s` cuối, `--dir <thư mục>` chọn thư mục,
`--db postgres` ghi `DATABASE_URL` PostgreSQL vào `.env.example`. Từng phần sinh ra làm gì:
[Viết module ở repo riêng](guides/writing-a-module.vi.md).

## 4. Phát triển chính Autoxide

Mở repo trong Codespace (trên GitHub: Code → Codespaces → Create) hay dev container của VS Code (đã có `.devcontainer/`:
toolchain Rust đã ghim, công cụ của gate và một PostgreSQL cho test, cổng 8080 được chuyển tiếp), hoặc kiểm máy của bạn còn thiếu gì:

```bash
cargo xtask doctor      # chỉ đọc: liệt kê công cụ cần có, kèm một lệnh cài cho từng thứ
./gate.sh --quick       # "xong" nghĩa là gì trước mỗi commit
```

Khi `cargo xtask check` báo vi phạm, nó in thêm một dòng `how to fix:` dưới đó. Luật cho người đóng góp và
AI agent: [`AGENTS.md`](../AGENTS.md) và [`CONTRIBUTING.vi.md`](../CONTRIBUTING.vi.md).

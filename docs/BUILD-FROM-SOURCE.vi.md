# Build và chạy từ mã nguồn

[English](BUILD-FROM-SOURCE.md) · Tiếng Việt

Chỉ muốn chạy Autoxide thì dùng demo hay image đã phát hành ([`GETTING-STARTED.vi.md`](GETTING-STARTED.vi.md), [README](../README.vi.md)). Trang này dành cho người sửa code hay tự build binary.

## Yêu cầu

Chỉ cần khi build từ mã nguồn (muốn chạy image đã phát hành thì xem [README](../README.vi.md#chạy-thử-bằng-docker-không-cần-build)).

- [Rust](https://rustup.rs) — `rustup` tự cài đúng toolchain ghim trong
  `rust-toolchain.toml` ở lần đầu bạn chạy `cargo`
- Một trình biên dịch C (SQLite và libwebp được biên dịch từ mã nguồn và đóng gói kèm binary;
  trên Debian hay Ubuntu: `sudo apt install build-essential`)
- Để chạy gate chất lượng đầy đủ: [Docker](https://docs.docker.com/get-docker/) và
  [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny)
  (`cargo install cargo-deny --locked`)

**Build mất khá lâu.** Lần build đầu (`cargo build --release`, hay `docker build`) biên dịch vài trăm
crate: tính khoảng 20 phút tới hơn một giờ, tuỳ số nhân CPU và bộ nhớ (RAM ít nhất 4 GB, 8 GB thì
thoải mái; build bị dừng giữa chừng trên Docker Desktop thì nâng giới hạn bộ nhớ của nó). Các lần sau
dùng lại phần đã biên dịch. Muốn chạy Autoxide chứ không sửa nó thì dùng image đã phát hành ở trên:
không phải biên dịch gì.

**Sau proxy của công ty.** `cargo` và `rustup` đọc `HTTPS_PROXY` (và `HTTP_PROXY`, `NO_PROXY`) từ biến
môi trường. `docker build` không chuyển biến của shell vào bước build: truyền chúng thành build
argument — Docker biết sẵn các tên này và không giữ chúng trong image —

```bash
docker build --build-arg HTTPS_PROXY=http://proxy.example.com:3128 \
  --build-arg HTTP_PROXY=http://proxy.example.com:3128 --build-arg NO_PROXY=localhost,127.0.0.1 \
  -t autoxide .
```

— hoặc đặt một lần trong mục `proxies` của `~/.docker/config.json`, Docker sẽ truyền cho mọi lần build,
kể cả `docker compose build`. Proxy soi HTTPS bằng chứng chỉ riêng làm việc tải thư viện trong lúc build
lỗi chứng chỉ; khi đó hãy dùng image đã phát hành.

## Build và chạy

```bash
git clone https://github.com/thuongtamduy/autoxide.git autoxide
cd autoxide

# Biên dịch và chạy giao diện dòng lệnh
cargo run -p autoxide -- --help

# Chạy test trên SQLite (không cần cài đặt gì thêm)
cargo test --workspace

# Chạy gate chất lượng đầy đủ: định dạng, lint, kiểm ranh giới, kiểm thư viện,
# test trên SQLite, test trên PostgreSQL (dựng trong một container Docker dùng xong bỏ)
./gate.sh
```

Nếu bạn sẽ commit, bật Git hook một lần. Hook quét secret trong phần thay đổi sắp
commit (khi đã cài [`gitleaks`](https://github.com/gitleaks/gitleaks)) và kiểm định
dạng code:

```bash
git config core.hooksPath .githooks
```

## Cấu hình

Mọi biến cấu hình đều có giá trị mặc định dùng được, nên bản clone mới chạy được
ngay mà không cần cấu hình gì. Cấu hình đọc từ biến môi trường và từ file `.env`
trong thư mục hiện tại; biến môi trường thắng.

```bash
# Kiểm cấu hình và xem mọi biến kèm giá trị đang có hiệu lực
cargo run -p autoxide -- config

# Bắt đầu cấu hình của riêng bạn từ các giá trị mặc định đã ghi sẵn
cp .env.example .env
```

Cấu trúc database do migration quản lý, mỗi module một bộ. Migration không bao giờ
tự chạy — hãy chạy một lần mỗi lần deploy:

```bash
cargo run -p autoxide -- migrate status          # cái gì đã áp dụng, cái gì còn chờ
cargo run -p autoxide -- migrate up              # áp dụng mọi thứ còn chờ
cargo run -p autoxide -- migrate down <module>   # gỡ migration mới nhất của một module
```

Tạo quản trị viên đầu tiên. Lệnh tự sinh một mật khẩu mạnh và in ra đúng một lần;
muốn tự chọn mật khẩu thì đưa nó vào standard input và thêm `--password-stdin`:

```bash
cargo run -p autoxide -- user create --email you@example.com --name "Your Name" --admin
```

Nhập dữ liệu tham chiếu đi kèm máy chủ. Các bước này không đổi dữ liệu của bạn, và chạy
lại thì không đổi gì:

```bash
# Danh mục đơn vị hành chính Việt Nam (tỉnh, xã), dùng để kiểm địa chỉ.
# Không có gì tự nhập thay bạn: chạy một lần cho mỗi bản cài, và chạy lại khi bản cập nhật
# mang danh mục mới hơn (`doctor` sẽ nhắc). Xem docs/ADDRESS.vi.md.
cargo run -p autoxide -- task address.import

# Gói dữ liệu thuế (thuế suất, quy tắc khấu trừ). Máy chủ đang chạy tự nhập trong vòng
# một giờ; chạy lệnh này để có ngay. Xem docs/TAX.vi.md.
cargo run -p autoxide -- task tax.import_pack

# Giới hạn pháp lý về khuyến mãi (Việt Nam). Thiếu nó thì không bật được khuyến mãi
# (`doctor` sẽ cảnh báo). Xem docs/PROMOTIONS.vi.md.
cargo run -p autoxide -- task promotions.load_legal_data
```

Kiểm bản cài đặt. `doctor` đi qua cấu hình, database, migration, khoá ký, nơi lưu file,
máy chủ SMTP, tài khoản quản trị và dữ liệu tham chiếu đã nhập, và nói cách sửa từng lỗi (`--json` cho script và AI agent;
thoát với mã 1 khi có bước kiểm hỏng):

```bash
cargo run -p autoxide -- doctor
```

Module có thể thêm lệnh quản trị; `autoxide task` liệt kê chúng kèm tham số
(`cargo run -p autoxide -- task`).

Sau đó chạy máy chủ. Máy chủ từ chối chạy khi còn migration chưa áp dụng, và dừng êm
khi nhận Ctrl-C hoặc `SIGTERM` (request đang chạy có `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`
giây để xong; sau bộ cân bằng tải thì xem
[cập nhật không làm rơi request](DEPLOY.vi.md#cập-nhật-không-làm-rơi-request)):

```bash
cargo run -p autoxide -- serve
```

Mặc định máy chủ nghe ở `127.0.0.1:8080`: kiểm bằng
`curl http://127.0.0.1:8080/health/ready`. Log ghi ra standard error. Đăng nhập và
xem tài khoản của mình:

```bash
curl -s http://127.0.0.1:8080/api/v1/auth/login -H 'Content-Type: application/json' \
  -d '{"email": "you@example.com", "password": "<mật khẩu>"}'
curl -s http://127.0.0.1:8080/api/v1/auth/me -H 'Authorization: Bearer <access_token>'
```

Hợp đồng của API là một tài liệu OpenAPI sinh ra từ code. Nó nằm trong repo ở
[`docs/openapi.json`](openapi.json), in ra được bằng `autoxide openapi`, và máy
chủ đang chạy phục vụ nó ở `/api/v1/openapi.json`. Phần mô tả của tài liệu liệt kê
các quy ước mọi endpoint tuân theo (envelope của response, lỗi theo RFC 9457 với
`code` ổn định, pagination theo con trỏ, request id).

AI agent dùng cùng các chức năng đó như công cụ (tool) qua
[Model Context Protocol](https://modelcontextprotocol.io) ở `/mcp` (Streamable HTTP),
xác thực như API — thường dùng API key. Agent chỉ thấy và gọi được tool mà permission
của nó cho phép; mỗi tool chạy đúng code của endpoint REST tương ứng, nên lệnh ghi vào
audit log. Ví dụ với Claude Code:

```bash
claude mcp add --transport http autoxide http://127.0.0.1:8080/mcp --header "Authorization: Bearer <api key>"
```

[`docs/guides/mcp.vi.md`](guides/mcp.vi.md) hướng dẫn từng bước: key với ít permission
nhất, client MCP khác, mọi tool kèm permission cần có, và các giới hạn.

Backup mọi thứ — dữ liệu của mọi module và mọi file đã lưu — vào một thư mục, rồi về
sau khôi phục vào một database mới, trống (với nơi lưu file bất kỳ). Database được đọc
trong một snapshot nhất quán, nên máy chủ vẫn chạy được trong lúc backup:

```bash
cargo run -p autoxide -- backup backups/2026-11-11
cargo run -p autoxide -- restore backups/2026-11-11
```

Chỉ khôi phục bản backup do chính bạn tạo: một bản backup là toàn bộ nội dung của máy
chủ.

Muốn chuyển sang PostgreSQL về sau (hay mang dữ liệu về SQLite), dừng máy chủ rồi chép
mọi thứ sang một database mới, trống; database đó được áp dụng mọi migration trước:

```bash
printf '%s' 'postgres://user:password@host:5432/autoxide' | cargo run -p autoxide -- copy --to-stdin
```

[`.env.example`](../.env.example) liệt kê mọi biến kèm mô tả và giá trị mặc định. File
này sinh ra từ code nên không thể lỗi thời. Cấu hình sai được báo đầy đủ — mọi vấn
đề cùng một lượt, mỗi vấn đề nói rõ phải sửa gì — và lệnh thoát với mã 2. Secret
không bao giờ bị in ra.

Khi chạy thật (production), đặt `AUTOXIDE_AUTH_TOKEN_SECRET` (khoá ký access token)
bằng một chuỗi ngẫu nhiên dài, giống nhau trên mọi máy chủ:

```bash
openssl rand -base64 48
```

Không đặt thì máy chủ tự sinh khoá lúc khởi động và ghi một cảnh báo vào log: đủ để
dùng thử Autoxide, nhưng client đã đăng nhập phải đổi access token sau mỗi lần khởi
động lại.

### Chạy test trên PostgreSQL của riêng bạn

Test chọn database theo biến `TEST_DATABASE_URL`. Không đặt nghĩa là SQLite. Để dùng
PostgreSQL (khuyến nghị 19; vẫn hỗ trợ 16 và 18), trỏ biến này tới một database bất kỳ trên máy chủ mà người
dùng có quyền `CREATE DATABASE` — mỗi test tự tạo một database trống riêng và xoá
nó sau khi chạy xong:

```bash
TEST_DATABASE_URL=postgres://user:password@localhost:5432/postgres cargo test --workspace
```

`./gate.sh` làm việc này giúp bạn bằng Docker. Muốn gate dùng một máy chủ có sẵn
thì đặt `GATE_POSTGRES_URL` bằng một URL cùng dạng.

Test dựng cả ứng dụng chép một database mẫu đã chạy sẵn mọi migration, thay vì
migrate lại từng database trống. Mẫu nằm trong thư mục tạm của hệ thống
(`autoxide-templates/`) và, trên PostgreSQL, là các database tên `autoxide_tpl_…`;
cả hai được dựng lại khi chương trình test hay migration đổi, và bị xoá sau một giờ.
Đặt `TEST_DATABASE_TEMPLATE=off` để mọi database test migrate từ đầu.

Test lưu file chạy thêm trên S3 khi `TEST_S3_ENDPOINT` trỏ tới một dịch vụ tương thích
S3 có bucket tên `autoxide-test`. Gate tự dựng một máy chủ S3 giả lập dùng xong bỏ
([moto](https://github.com/getmoto/moto)) bằng Docker; muốn dùng dịch vụ có sẵn thì
đặt `GATE_S3_ENDPOINT`.

# CLAUDE.md

Luật cho AI agent trong repo này (nội bộ, tiếng Việt), nạp vào mọi lượt — chỉ giữ LUẬT và CON TRỎ. `AGENTS.md` là bản
tiếng Anh ngắn cho người ngoài / agent của công cụ khác; hai file không mâu thuẫn (luật mới ghi ở đây, luật người ngoài
cần biết thì chép tóm tắt sang `AGENTS.md`).

## Dự án

Autoxide: lõi backend Rust, core trước, module cắm vào sau. Dùng gì, vì sao → [`docs/STACK.md`](docs/STACK.md). Đã chốt
gì → [`docs/DECISIONS.md`](docs/DECISIONS.md) (chỉ điều đang áp dụng, theo chủ đề; đổi thì sửa tại chỗ bằng skill
`record-decision`; không mã số, không lịch sử — git giữ). Làm gì tiếp → việc chủ dự án giao qua phiên điều phối; repo
công khai không giữ lộ trình, danh sách việc hay báo cáo rà soát nội bộ, ở mọi nhánh.

## Mục tiêu

- Lõi backend Rust **tiêu chuẩn, đầy đủ, nhanh, tối ưu, dễ phát triển, hiện đại, phù hợp AI agent**; dễ nâng cấp, bảo
  trì; chạy trên **cả SQLite và Postgres**; có REST + OpenAPI và MCP. Core xong khi mọi việc chủ dự án giao xanh trên cả
  hai database.
- Nghĩa là: chuẩn ngành (REST, OpenAPI, JWT, TOTP, Argon2id, UUIDv7, OTLP); mỗi tính năng có test, tài liệu, xử lý lỗi;
  đường nóng không query thừa, list có index và pagination; đo trước rồi mới tối ưu; thêm module không sửa core, mỗi
  việc một cách làm; thư viện bản ổn định mới nhất, không API deprecated.
- Trước khi làm và trước khi báo xong, tự hỏi: có đưa core tới gần "xong"; có làm core khó nâng cấp / bảo trì / cắm
  module hơn; có chạy trên cả hai database. Lạc thì dừng, quay về việc được giao, nói rõ với chủ dự án.
- Nền cho một **sản phẩm mới**, ai cũng dùng được (không gắn công ty hay ngành), **mã nguồn mở, công khai toàn bộ**;
  giao diện là repo riêng. Hệ quả:
  - Core **trung lập nghiệp vụ**: khái niệm của một ngành (đơn hàng, kho, bài viết, bệnh nhân…) thuộc module.
  - Người lạ tự cài và dùng được: mặc định hợp lý, lỗi rõ, tài liệu cài đặt đủ.
  - Viết mọi thứ như người lạ sẽ đọc: không tên máy chủ, IP, đường dẫn riêng, thông tin cá nhân. **Secret không bao giờ
    vào git.**
- **Mục tiêu** (chủ dự án, 09/12/2026): core + 11 module nền (`auth`, `organizations`, `address`, `audit`,
  `idempotency`, `webhooks`, `files`, `mail`, `notifications`, `privacy`, `notes` là module mẫu) hoàn chỉnh từ cơ bản
  đến nâng cao. Không module nghiệp vụ hay bộ nối nhà cung cấp trong repo; danh sách module đóng
  (`crates/app/src/modules.rs`), thêm module cần chủ dự án giao.
- Module nghiệp vụ do người dùng tự viết (repo riêng hay `modules/`); không định hướng module theo một sản phẩm.
- **Phạm vi:** làm việc được giao; không dựng thứ ở bảng "Chưa làm, đã cân nhắc" của `docs/STACK.md` (microservice,
  MySQL, MongoDB) khi chủ dự án chưa mở.
- Thay đổi chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly dữ liệu giữa khách phải qua **kiểm độc lập** (agent
  khác đọc code và hợp đồng, không đọc kết luận của người viết), lặp tới khi một lượt không còn lỗi chặn / cao; lỗi vừa /
  thấp còn lại báo phiên điều phối, không ghi vào repo; phần sửa sau lượt cuối vẫn có người xem. Còn lại dựa CI xanh.
- **0.x không giữ tương thích:** đổi API, hợp đồng Rust, migration chưa phát hành, tên cấu hình tự do — không cần
  `#[deprecated]`, không giữ endpoint cũ, không cần ghi chú nâng cấp. `api-diff`, `semver`, `migration-safety` chỉ cảnh báo ở
  0.x, chặn từ 1.x (`docs/COMPATIBILITY.md`).

## Luật số một: chạy được trên CẢ SQLite và Postgres

Áp cho mọi thứ chạm database (migration, entity, query, transaction, index, job queue, test, lệnh CLI, tài liệu).

- Chỉ chạy trên một database là **chưa xong**. Không dùng kiểu, hàm, cú pháp chỉ một bên có; buộc rẽ nhánh thì giấu sau
  một trait và test cả hai nhánh.
- Test mới chạy được trên cả hai; không bỏ qua test cho một database.
- **Cách kiểm** (chủ dự án): trên máy chỉ chạy test SQLite; PostgreSQL do CI kiểm (dispatch `ci.yml` với
  `inputs[databases]=all` trên nhánh trước khi báo xong, và PR lô vào `main`). Chạy PostgreSQL trên máy chỉ để gỡ lỗi mà
  chỉ PostgreSQL mới có. Lệnh: skill `ship`.
- Không thấy cách chạy trên cả hai thì đổi thiết kế; muốn bỏ yêu cầu cho một trường hợp thì hỏi chủ dự án.

## Luật số hai: tuân thủ pháp luật Việt Nam

Áp cho thương mại điện tử, bảo vệ dữ liệu cá nhân, an ninh mạng, xác thực tài khoản đăng nội dung, thuế, thanh toán, sở
hữu trí tuệ.

- Tính năng tuân thủ ghi căn cứ (văn bản, điều, ngày hiệu lực) trong `docs/DECISIONS.md`.
- Quy định hay đổi (biểu thuế, hồ sơ, thời hạn) là dữ liệu có ngày hiệu lực, không viết cứng.
- Core không bao giờ tự giữ tiền người mua: tiền đi qua đối tác có giấy phép.
- Không chờ người có chuyên môn pháp lý (chủ dự án): agent tự quyết theo luật hiện hành, tra bản mới nhất, ưu tiên văn bản gốc (Công báo, vbpl.vn,
  chinhphu.vn), xem văn bản sửa đổi / thay thế; nguồn vênh thì theo văn bản gốc có hiệu lực mới nhất và ghi lý do; ghi
  nhãn "do AI rà <ngày>" kèm nguồn đã đọc. Không làm tính năng giúp né luật.

## Agent tự quyết

- **Tự quyết, không hỏi:** nhiều cách thì chọn cách đơn giản nhất giải quyết trọn vấn đề, làm, sang bước kế.
- Quyết định ảnh hưởng lâu dài (thư viện, quy ước, ngoại lệ cho luật ở đây) ghi `docs/DECISIONS.md` bằng skill
  `record-decision`. Mục ghi "(chủ dự án)" không tự đổi — muốn đổi thì hỏi.
- **Chỉ dừng hỏi khi:** cần secret thật, cần trỏ tên miền, sắp làm việc không hoàn tác được bên ngoài máy (deploy
  production, xoá dữ liệu thật, push lần đầu), hay muốn đảo quyết định của chủ dự án.
- **Chủ dự án mới học Rust:** báo cáo tiếng Việt, lời thường — kết quả và việc họ cần làm, không giả định họ đọc được
  diff. Comment trong code giải thích VÌ SAO ở chỗ Rust khác thói quen TypeScript (ownership, lifetime, trait, `async`).
- **Chia agent** được, bao nhiêu tuỳ máy và độ khó — chạy skill `split-work` trước. Phần chạm bảo mật / tiền / thuế /
  cách ly khách / migration và kiểm độc lập giao effort cao; còn lại trung bình.
- **Không đoán API thư viện:** thư viện ở đây mới hơn kiến thức của model (SeaORM 2, utoipa 6, sqlx 0.9…). API chưa dùng
  trong repo thì tra đúng bản đang ghim bằng skill `check-library-api` và để trình biên dịch xác nhận.

## Thân thiện với AI

- **Agent phát triển được repo:** luật ở đây, việc do điều phối giao, quyết định ở `docs/DECISIONS.md`, quy trình ở
  skill, đúng sai do gate phán; tên rõ, file ngắn, mỗi việc một cách làm.
- **Agent dùng được sản phẩm:** OpenAPI đầy đủ và khớp code (`docs/openapi.json`, phục vụ ở `/api/v1/openapi.json`; mỗi
  handler một dòng `///` làm summary, `description` cho từng response); lỗi có `code` ổn định và `message` nói rõ phải
  sửa gì; cùng envelope, pagination, cách lọc ở mọi endpoint; lệnh ghi an toàn khi gọi lại (idempotency key); có API key;
  có MCP endpoint (tool gắn permission, gọi cùng service layer như REST).
- Core không gọi nhà cung cấp AI (chủ dự án, 09/12/2026); thân thiện với AI nghĩa là MCP + OpenAPI cho agent gọi vào.

## Gate — định nghĩa "xong"

Quy trình (công tắc `GATE_LOCAL`, nhánh, gộp `develop` → `main`, phát hành): skill `ship`.

- `./gate.sh --quick` xanh trước mỗi commit (hay CI xanh khi `GATE_LOCAL=off`).
- Trước phát hành: CI của PR lô vào `main` (PostgreSQL + test nâng cấp) và gate trên máy với SQLite (`./gate.sh --only lint`,
  `--only sqlite`) cùng xanh.
- Lệnh gõ tay luôn kèm `--all-targets`: `cargo clippy -p <crate> --all-targets -- -D warnings`; không chạy `cargo check`
  trước nó. Luật `feature-set` đỏ thì thêm feature vào `crates/features/Cargo.toml`.
- Gate đỏ thì sửa code — không nới gate, không tắt lint, không bỏ qua test. Ngoại lệ thật cần thì ghi `docs/DECISIONS.md`.
- Code mới phải có test. Thứ ghi đồng thời (job, idempotency, refresh token) có test đồng thời trên cả hai database.
- Test chạm database dùng `TestDatabase::run(async |database| { … })` (`autoxide-testkit`); test qua REST / MCP dựng app
  bằng `TestApp::builder(test)`. Không tự mở kết nối cố định.
- Test tích hợp của một crate là **một** chương trình: file trong `tests/integration/`, khai `mod <tên>;` ở
  `tests/integration/main.rs`; không tạo `tests/<tên>.rs` rời.
- Đổi cấu hình hay API: `cargo xtask regen`. Thay đổi người dùng thấy: `changelog.d/<tên>.<mục>.md`.

## Bố cục workspace

| Thư mục          | Crate              | Vai                                                        |
| ---------------- | ------------------ | ---------------------------------------------------------- |
| `crates/kernel`  | `autoxide-kernel`  | Nền mọi module dựa vào; không phụ thuộc module nào         |
| `crates/features` | `autoxide-features` | Không có mã: bộ feature chung của thư viện ngoài, để mọi lệnh `-p` dùng lại bản đã dựng |
| `crates/testkit` | `autoxide-testkit` | Đồ dùng cho test; chỉ khai ở `[dev-dependencies]`          |
| `crates/host`    | `autoxide-host`    | Phần chỉ binary dùng (log, số đo, trace); chỉ `autoxide` khai |
| `crates/app`     | `autoxide`         | Binary; nơi duy nhất đăng ký module                        |
| `crates/cli`     | `autoxide-cli`     | `cargo autoxide` (`new`, `check`) cho module ở repo riêng; không phụ thuộc core, thư viện chỉ `xtask` dùng |
| `modules/<tên>`  | `autoxide-<tên>`   | Mỗi module một crate                                       |
| `xtask`          | `xtask`            | Công cụ người phát triển (`cargo xtask check`)             |

- Phiên bản và feature flag ở `[workspace.dependencies]` của `Cargo.toml` gốc; crate con viết `<tên>.workspace = true`,
  có `license.workspace = true` và `[lints] workspace = true`.
- Crate module chỉ mở `pub mod api;` (trait và kiểu cho module khác; không tham chiếu phần bên trong) và `pub fn
  module(…)`; còn lại riêng tư. Module khác chỉ dùng `autoxide_<tên>::api::…`.
- Crate `autoxide` còn là thư viện, phần công khai chỉ `autoxide::Autoxide`; module repo khác ghép bằng `.module(…)`.
- Module cài trait `Module` (`autoxide_kernel::module`), đăng ký ở đúng một chỗ: `crates/app/src/modules.rs`. Thứ tĩnh
  khai trong `Module::manifest` (`Manifest::new(…)…`), thứ cần service đăng ký trên `StartContext` trong `start`. Core cần
  module khai thêm gì thì thêm hàm vào `Manifest` / `StartContext`, không bắt module cũ sửa. `cargo xtask check` kiểm.

## Luật kiến trúc

1. **Module sở hữu bảng của mình.** Không đọc, ghi, join bảng của module khác.
2. **Gọi module khác qua trait nó công bố:** `context.provide::<dyn Trait>(…)` trong `start`, bên dùng
   `context.require::<dyn Trait>()`; bên cần đăng ký sau bên cung cấp.
3. **Việc phụ đi qua event** (audit, thông báo), ghi cùng transaction với thay đổi: khai `Manifest::events`, tạo bảng
   event trong migration (`migration::helper_tables(plan, …, &[HelperTable::Events])`), ghi bằng
   `Outbox::record(&transaction, …)`; nhận qua `StartContext::subscribe`. Bên nhận chịu được nhận lại.
4. **Không foreign key xuyên module** — chỉ giữ ID, kể cả với bảng người dùng.
5. **Logic ở service layer.** Handler: lấy dữ liệu vào → gọi service → trả envelope; không truy vấn database. Thân JSON
   nhận bằng `ValidJson<T>`; trường service kiểm thì chỉ service kiểm, gom mọi lỗi báo **một lần**. Tạo mới trả
   `Created` (201 + `Location`).
6. **Mọi route có OpenAPI:** handler mang `#[endpoint(…)]` (khai `permission = "…"`, `signed_in` hay `public`), liệt kê
   trong `routes![…]`, đăng ký bằng `StartContext::routes` trong `start`; không `.route(…)` trần. Route của module `x`
   dưới `/api/v1/x`, module khai phần đuôi.
7. **Kiểm quyền bằng permission, không bằng tên role.** Module khai `Manifest::permissions` (`<module>.<việc>`); handler
   nhận `principal: Principal` rồi `principal.require(&NOTES_WRITE)?`; tài liệu handler nêu permission. Module nghiệp vụ
   không phụ thuộc module `auth`.
8. **REST, MCP dùng chung service.** Tool MCP không có logic riêng, không làm được điều REST cùng permission
   không làm được; permission REST giới hạn theo phạm vi thì tool truyền `principal` vào service (gate `mcp-principal`).
9. **Mỗi module bắt buộc có MCP** (chủ dự án): tool tương ứng endpoint (gate `mcp-parity`). Khai trường cho AI quét, thông
   báo, nhập / xuất file, tìm kiếm chung, số liệu tổng quan làm khi có nhu cầu; không làm thì không phải ghi lý do. Core
   không gọi AI: module ngoài gọi. Chỗ cắm của từng thứ: `docs/DECISIONS.md`, "MCP bắt buộc, năm thứ làm khi cần".
10. **Core chỉ có API** — không giao diện web hay trang quản trị (trang tài liệu API sinh tự động thì được).

## Luật dữ liệu

- **ID** UUIDv7 sinh trong ứng dụng. **Tiền** số nguyên đơn vị nhỏ nhất + mã tiền tệ, không float, không decimal của
  database. **Thời gian** lưu UTC.
- **Đa khách:** bảng cấp khách có `tenant_id`; mọi truy vấn lọc qua công cụ kernel (`.scoped(&tenant)`; gate
  `tenant-scope`; cố ý quét mọi khách thì ghi `// tenant-scope: <lý do>`). Dữ liệu theo tổ chức có `org_id`. Không bao
  giờ trả dữ liệu của khách hay nhánh người gọi không có quyền.
- **Tách đọc / ghi** trên handle của `db` (`tenant.db()`…): `read()`, đọc bản vừa commit `read_latest()`, ghi
  `begin_write()`; handle đọc bị cấm ghi. Transaction ghi ngắn: không gọi mạng, không hash mật khẩu bên trong. `read()`
  có thể là bản sao trễ, chỉ cho dữ liệu trả về; dữ liệu dẫn tới một lần ghi (`If-Match`, đổi trạng thái, job quyết "hết
  việc") đọc `read_latest()` hay trong transaction ghi; test bằng `TestDatabase::freeze_reads`.
- **Migration:** khai qua `ModuleMigrations`, viết theo `migration::{Migration, Plan}` (bước dữ liệu `DataStep`), không
  `MigrationTrait` / `SchemaManager` (đã gỡ; gate `migration-legacy`); bảng của module `x` tên `x_…` (cả `x_migrations`); có
  `down`. Migration **đã phát hành** không sửa — thêm migration mới. Từ 1.x không phá bản đang chạy (mở rộng rồi thu
  hẹp; gate `migration-safety`).
- **Truy vấn qua `autoxide_kernel::db`:** `#[derive(Record)]` + `tenant.db()`; module không khai `sea-orm` / `sea-query`
  (gate `wrapped-libraries`; module chưa chuyển nằm trong `xtask/library-baseline.txt`, chỉ giảm — sửa kiểu cũ tới khi
  chuyển cả module). SQL viết tay (`db.sql(…)` của handle, hạng thử nghiệm: `use autoxide_kernel::unstable::db::SqlQueries
  as _;`) chỉ ở chỗ đã đo là chậm, chạy trên cả hai database, ghi lý do vào `docs/DECISIONS.md`.

## Luật code

- Cấm `unsafe`. Không `unwrap()` / `expect()` / `panic!` ngoài test (`#[cfg(test)] mod tests`, hay `tests/` với
  `#![allow(…)]` đầu file) — trả lỗi.
- File `.rs` trên 800 dòng: cảnh báo; trên 1200: chặn (không có danh sách miễn). Tách theo trách nhiệm, chỉ di chuyển
  code.
- Một kiểu lỗi: `autoxide_kernel::error::Error`. `code` `snake_case`, lỗi module có tiền tố `<module>.`. **`code` là
  i18n key**: câu tiếng Anh ở chỗ tạo lỗi là mặc định, bản tiếng Việt ở `locales/vi.json` của crate (khai
  `Manifest::translation`); `xtask check` chặn `code` thiếu bản dịch. Client không nêu ngôn ngữ thì trả tiếng Anh.
- Response chỉ `Data<T>`, `Page<T>`, lỗi `Problem` (RFC 9457). **Mọi danh sách là `Page<T>`** (chủ dự án; gate
  `api-unpaged-list`, `xtask/api-shape-allow.txt` chỉ giảm). Keyset (`limit` / `cursor` / `order`): `Find::page` +
  `PageQuery`; `Find::page_by` + `NaturalOrderPageQuery` cho thứ tự tự nhiên; có `sort` thì `SortChoicePageQuery`. Cột
  sắp NOT NULL, có index khớp (lọc + sắp + id); không `OFFSET`. `page_of` chỉ cho danh sách không nằm trong database.
  Tool MCP danh sách dùng cùng tham số và trả `pagination`.
- Log bằng `tracing` với trường có tên; không `println!`; không log secret, token, mật khẩu, thân request. Số đo bằng
  `metrics`, tên tiền tố `<module>_`, nhãn thuộc tập nhỏ cố định.
- Cấu hình: mỗi biến khai một lần bằng `Setting`, đọc qua `ConfigReader`; không `std::env::var`. Tên chuẩn ngành nếu có
  (`DATABASE_URL`), còn lại tiền tố `AUTOXIDE_`. Chỉ có `.env.example`, không có `.env`.
- Không thêm thư viện khi vài chục dòng tự viết là đủ; thêm thì ghi `docs/STACK.md`.
- **Kernel sạch nhất có thể** (chủ dự án): đổi cách làm thì gỡ cách cũ trong cùng đợt — không hai đường song song, code
  chết hay cầu nối tạm; chỗ chưa gỡ kịp nằm trong baseline `xtask/` (chỉ giảm) kèm lý do tại dòng baseline hay comment. Đụng file trên 800 dòng thì tách theo trách nhiệm.
- Không viết mã quyết định (`D-…`) trong code hay tài liệu: lý do viết thẳng ra.

## Ngôn ngữ tài liệu

- Tên trong code và OpenAPI bằng tiếng Anh; comment `//`, tên test viết tiếng Việt được.
- **Cho người ngoài** (README, hướng dẫn, mô tả OpenAPI / MCP, `///` trên kiểu `ToSchema` / `IntoParams` và handler, doc
  comment phần công khai — kernel, testkit, `crates/app/src/lib.rs`, `api` của module; gate `doc-language`): **chỉ tiếng
  Anh**, viết cho AI agent đọc: ngắn, có cấu trúc, không lặp, mỗi điều một nguồn (chỗ khác link tới). Giải thích cho
  chủ dự án ở đó dùng `//` tiếng Việt. Ngoại lệ duy nhất: `README.md` có bản tiếng Việt `README.vi.md`, sửa bản này
  thì sửa bản kia trong cùng commit (gate `docs-english-only`, `docs-translation`).
- **Nội bộ** (file này, `docs/STACK.md`, `docs/DECISIONS.md`, skill, comment `//`, báo cáo): **tiếng Việt**. Thuật ngữ
  kỹ thuật giữ tiếng Anh, không dịch (gate, port, key, lock, thread, transaction, migration, index, event, job queue,
  retry, role, permission, token, trait, handler, endpoint, secret, deprecated…), cùng mọi tên thư viện, lệnh, kiểu dữ
  liệu. Thuật ngữ khó lần đầu xuất hiện trong tài liệu cho chủ dự án thì giải thích ngắn trong ngoặc.

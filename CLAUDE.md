# CLAUDE.md

Luật cho AI agent làm việc trong repo này (nội bộ, tiếng Việt), nạp vào mọi lượt — chỉ giữ LUẬT và CON TRỎ. `AGENTS.md` là
bản tiếng Anh ngắn cho người ngoài và agent của công cụ khác; hai file không được mâu thuẫn (luật mới ghi ở đây, luật người
ngoài cần biết thì chép tóm tắt sang `AGENTS.md`).

## Dự án

Autoxide: lõi backend Rust, core trước, module cắm vào sau.

- **Dùng gì, vì sao** → [`docs/STACK.md`](docs/STACK.md)
- **Làm gì tiếp** → việc do chủ dự án giao (qua phiên điều phối). Không có lộ trình: repo công khai không giữ lộ trình,
  danh sách việc hay báo cáo rà soát nội bộ, ở mọi nhánh.
- **Đã chốt gì** → [`docs/DECISIONS.md`](docs/DECISIONS.md): chỉ quyết định đang áp dụng, theo chủ đề. Đổi thì sửa thẳng
  tại chỗ (skill `record-decision`); không có mã số quyết định, không ghi lịch sử — git giữ lịch sử.

## Mục tiêu

Dựng một lõi backend Rust **tiêu chuẩn, đầy đủ, nhanh, tối ưu, dễ phát triển, hiện đại, phù hợp AI agent**; dễ nâng cấp, dễ
bảo trì; chạy trên **cả SQLite và Postgres**; có REST + OpenAPI và MCP. Core xong khi mọi việc chủ dự án giao xanh trên cả
hai database.

Nghĩa cụ thể: theo chuẩn ngành (REST, OpenAPI, JWT, TOTP, Argon2id, UUIDv7, OTLP); mỗi tính năng có test, tài liệu, xử
lý lỗi; đường nóng không query thừa, list có index và pagination; đo trước rồi mới tối ưu; thêm module không sửa core, mỗi
việc một cách làm; bản ổn định mới nhất của thư viện, không API deprecated.

Trước khi làm và trước khi báo xong, tự hỏi: việc này có đưa core tới gần "xong" không; có làm core khó nâng cấp, khó bảo
trì, khó cắm module hơn không; có chạy trên cả SQLite và Postgres không. Thấy lạc thì dừng, quay về việc được giao, nói rõ với
chủ dự án.

Autoxide làm nền cho một **sản phẩm mới**, ai cũng dùng được (không gắn một công ty hay một ngành), **mã nguồn mở, công
khai toàn bộ**; giao diện là repo riêng. Repo chỉ giữ **core và module nền** (người dùng, tổ chức, địa chỉ, audit,
idempotency, webhook, file, mail, thông báo, tuân thủ dữ liệu cá nhân, module mẫu `notes`); module nghiệp vụ do người dùng tự viết (repo riêng hay
`modules/`), không định hướng module theo một sản phẩm. Hệ quả:

- Core **trung lập với nghiệp vụ**: khái niệm của một ngành (đơn hàng, kho, bài viết, bệnh nhân…) thuộc module.
- Người lạ tự cài và dùng được: mặc định hợp lý, lỗi rõ, tài liệu cài đặt đủ.
- Repo công khai: viết mọi thứ như người lạ sẽ đọc; không tên máy chủ, IP, đường dẫn riêng, thông tin cá nhân. **Secret
  không bao giờ vào git.**
- **Phạm vi:** làm việc được giao; không dựng thứ ở bảng "Chưa làm, đã cân nhắc" của `docs/STACK.md`
  (microservice, MySQL, MongoDB) khi chủ dự án chưa mở.
- **Mục tiêu** (chủ dự án, 09/12/2026): core + 11 module nền (`auth`, `organizations`, `address`,
  `audit`, `idempotency`, `webhooks`, `files`, `mail`, `notifications`, `privacy`, `notes`) hoàn chỉnh từ cơ bản đến nâng cao.
  Không dựng module nghiệp vụ hay bộ nối nhà cung cấp trong repo này; danh sách module là danh sách đóng (xem `crates/app/src/modules.rs`), thêm module cần chủ dự
  án giao. Module nghiệp vụ cũ lưu ở nhánh `claude/archive-modules-2026-12-09`.
- Thay đổi chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly dữ liệu giữa khách phải qua **kiểm độc lập** (agent
  khác đọc code và hợp đồng, không đọc kết luận của người viết); còn lại dựa CI xanh.
- **Phiên bản 0.x không giữ tương thích:** đổi API, hợp đồng Rust, migration chưa phát hành, tên cấu hình tự do — không
  cần `#[deprecated]`, không giữ endpoint cũ, không cần ghi chú nâng cấp. `api-diff`, `semver`, `migration-safety` chỉ
  cảnh báo khi phiên bản chính là 0; từ phiên bản ổn định đầu tiên (1.x) tự chặn. Chính sách: `docs/COMPATIBILITY.md`.

## Luật số một: chạy được trên CẢ SQLite và Postgres

Áp cho mọi thứ chạm database: migration, entity, query, transaction, index, job queue, test, lệnh CLI, tài liệu.

- Chỉ chạy trên một database là **chưa xong**. Không dùng kiểu, hàm, cú pháp chỉ một bên có; buộc phải rẽ nhánh thì giấu
  sau một trait và test cả hai nhánh.
- Test mới chạy trên cả hai; không bỏ qua test cho một database.
- Không thấy cách chạy trên cả hai thì đổi thiết kế. Muốn bỏ yêu cầu cho một trường hợp thì dừng lại hỏi chủ dự án.

## Luật số hai: tuân thủ pháp luật Việt Nam

AI quyết nhưng theo luật hiện hành: thương mại điện tử, bảo vệ dữ liệu cá nhân, an ninh mạng, xác thực tài khoản đăng nội
dung, thuế, thanh toán, sở hữu trí tuệ.

- Tính năng tuân thủ ghi căn cứ (văn bản, điều, ngày hiệu lực) trong `docs/DECISIONS.md`.
- Quy định hay đổi (biểu thuế, hồ sơ, thời hạn) là dữ liệu có ngày hiệu lực, không viết cứng.
- Core không bao giờ tự giữ tiền của người mua: tiền đi qua đối tác có giấy phép.
- Không chờ người có chuyên môn pháp lý (chủ dự án): agent tự quyết, ghi nhãn "do AI rà <ngày>" kèm nguồn đã đọc. Phải tra
  bản mới nhất, ưu tiên văn bản gốc (Công báo, vbpl.vn, chinhphu.vn), xem văn bản sửa đổi / thay thế; nguồn vênh nhau thì
  chọn theo văn bản gốc có hiệu lực mới nhất và ghi lý do. Không làm tính năng giúp né luật.

## Agent tự quyết

- **Tự quyết, không hỏi.** Nhiều cách thì chọn cách đơn giản nhất giải quyết trọn vấn đề, làm, sang bước kế.
- Quyết định có ảnh hưởng lâu dài (thư viện, quy ước, ngoại lệ cho luật ở đây) ghi vào `docs/DECISIONS.md` bằng skill
  `record-decision`. Mục ghi "(chủ dự án)" không tự đổi — muốn đổi thì hỏi.
- **Chỉ dừng lại hỏi khi:** cần secret thật, cần trỏ tên miền, sắp làm việc không hoàn tác được bên ngoài máy (deploy
  production, xoá dữ liệu thật, push lần đầu), hay muốn đảo quyết định của chủ dự án.
- **Chủ dự án mới học Rust.** Báo cáo tiếng Việt, lời thường: kết quả và việc họ cần làm, không giả định họ đọc được diff.
  Trong code, comment giải thích VÌ SAO ở chỗ Rust khác thói quen TypeScript (ownership, lifetime, trait, `async`).

## Thân thiện với AI

- **Agent phát triển được repo:** luật ở đây, việc do điều phối giao, quyết định ở `docs/DECISIONS.md`, quy trình ở skill, đúng sai
  do gate phán; tên rõ, file ngắn, mỗi việc một cách làm.
- **Agent dùng được sản phẩm:** OpenAPI đầy đủ và khớp code (`docs/openapi.json`, phục vụ ở `/api/v1/openapi.json`; mỗi
  handler một dòng `///` làm summary và `description` cho từng response); lỗi có `code` ổn định và `message` nói rõ phải
  sửa gì; cùng envelope, pagination, cách lọc ở mọi endpoint; lệnh ghi an toàn khi gọi lại (idempotency key); có API key;
  có MCP endpoint (tool gắn permission, gọi cùng service layer như REST).

## Chia agent

Được chia, bao nhiêu tuỳ máy và độ khó — chạy skill `split-work` trước. Phần chạm bảo mật / tiền / thuế / cách ly khách /
migration và kiểm độc lập giao effort cao; còn lại trung bình.

## Không đoán API thư viện

Thư viện ở đây mới hơn kiến thức của model (SeaORM 2, utoipa 6, sqlx 0.9…). Dùng API chưa từng dùng trong repo thì tra đúng
phiên bản đang ghim bằng skill `check-library-api` và để `cargo check` xác nhận.

## Gate — định nghĩa "xong"

Quy trình chi tiết (công tắc `GATE_LOCAL`, nhánh, gộp `develop` → `main` bằng auto-merge, phát hành): skill `ship`.

- `./gate.sh --quick` xanh trước mỗi commit (hay CI xanh khi `GATE_LOCAL=off`); `./gate.sh` đầy đủ xanh trước phát hành.
- Gate đỏ thì sửa code — không nới gate, không tắt lint, không bỏ qua test. Ngoại lệ thật cần thì ghi `docs/DECISIONS.md`.
- Code mới phải có test. Thứ ghi đồng thời (job, idempotency, refresh token) có test đồng thời trên cả hai database.
- Test chạm database dùng `TestDatabase::run(async |database| { … })` của `autoxide-testkit`; test qua REST / MCP dựng app
  bằng `TestApp::builder(test)`. Không tự mở kết nối cố định.
- `unwrap` / `expect` chỉ trong test (`#[cfg(test)] mod tests`, hay `tests/` với `#![allow(…)]` đầu file).
- Test tích hợp của một crate là **một** chương trình: file trong `tests/integration/`, khai `mod <tên>;` ở
  `tests/integration/main.rs`; không tạo `tests/<tên>.rs` rời.
- Đổi cấu hình hay API: `cargo xtask regen`. Thay đổi người dùng thấy: `changelog.d/<tên>.<mục>.md`.

## Bố cục workspace

| Thư mục          | Crate              | Vai                                                        |
| ---------------- | ------------------ | ---------------------------------------------------------- |
| `crates/kernel`  | `autoxide-kernel`  | Nền mọi module dựa vào; không phụ thuộc module nào         |
| `crates/testkit` | `autoxide-testkit` | Đồ dùng cho test; chỉ khai ở `[dev-dependencies]`          |
| `crates/host`    | `autoxide-host`    | Phần chỉ binary dùng (log, số đo, trace); chỉ `autoxide` khai |
| `crates/app`     | `autoxide`         | Binary; nơi duy nhất đăng ký module                        |
| `crates/cli`     | `autoxide-cli`     | Lệnh `cargo autoxide` (`new`, `check`) cho module ở repo riêng; không phụ thuộc core, thư viện chỉ `xtask` dùng |
| `modules/<tên>`  | `autoxide-<tên>`   | Mỗi module một crate                                       |
| `xtask`          | `xtask`            | Công cụ cho người phát triển (`cargo xtask check`)         |

- Phiên bản và feature flag ở `[workspace.dependencies]` của `Cargo.toml` gốc; crate con viết `<tên>.workspace = true`.
  Mỗi crate có `license.workspace = true` và `[lints] workspace = true`.
- Crate module chỉ mở `pub mod api;` (trait và kiểu cho module khác) và `pub fn module(…)`; còn lại riêng tư. Module khác
  chỉ dùng `autoxide_<tên>::api::…`; `api` không tham chiếu phần bên trong.
- Crate `autoxide` còn là thư viện: phần công khai chỉ có `autoxide::Autoxide`; module ở repo khác ghép bằng `.module(…)`.
- Module cài trait `Module` (`autoxide_kernel::module`), đăng ký ở đúng một chỗ: `crates/app/src/modules.rs`. Thứ tĩnh khai
  trong `Module::manifest` (`Manifest::new(…)…`), thứ cần service đăng ký trên `StartContext` trong `start`. Core cần module
  khai thêm gì thì thêm hàm vào `Manifest` / `StartContext`, không bắt module cũ sửa. `cargo xtask check` kiểm các luật trên.

## Luật kiến trúc

1. **Module sở hữu bảng của mình.** Không đọc, ghi, join bảng của module khác.
2. **Gọi module khác qua trait nó công bố:** `context.provide::<dyn Trait>(…)` trong `start`, bên dùng
   `context.require::<dyn Trait>()`; bên cần đăng ký sau bên cung cấp.
3. **Việc phụ đi qua event** (audit, thông báo), ghi cùng transaction với thay đổi: khai qua `Manifest::events`, tạo bảng
   event trong migration của module (`migration::helper_tables(plan, …, &[HelperTable::Events])`), ghi bằng `Outbox::record(&transaction, …)`; nhận qua `StartContext::subscribe`. Bên nhận chịu
   được nhận lại.
4. **Không foreign key xuyên module** — chỉ giữ ID, kể cả với bảng người dùng.
5. **Logic ở service layer.** Handler: lấy dữ liệu vào → gọi service → trả envelope; không truy vấn database. Thân JSON nhận
   bằng `ValidJson<T>`; trường service kiểm thì chỉ service kiểm, gom mọi lỗi báo **một lần**. Tạo mới trả `Created` (201 +
   `Location`).
6. **Mọi route có OpenAPI:** handler mang `#[endpoint(…)]` (khai `permission = "…"`, `signed_in` hay `public`), liệt kê
   trong `routes![…]`, đăng ký bằng `StartContext::routes` trong `start`.
   Không `.route(…)` trần. Route của module `x` dưới `/api/v1/x`; module khai phần đuôi.
7. **Kiểm quyền bằng permission, không bằng tên role.** Module khai `Manifest::permissions` (`<module>.<việc>`); handler nhận
   `principal: Principal` rồi `principal.require(&NOTES_WRITE)?`; tài liệu handler nêu permission. Module nghiệp vụ không
   phụ thuộc module `auth`.
8. **REST và MCP dùng chung service.** Tool MCP không có logic riêng, không làm được điều REST cùng permission không làm
   được; permission REST giới hạn theo phạm vi thì tool truyền `principal` vào service (gate `mcp-principal`).
   GraphQL (`/api/v1/graphql`) không có resolver riêng: mỗi field chạy chính handler REST trong tiến trình (kernel tự
   chiếu từ OpenAPI); module chỉ khai thêm quan hệ nạp theo lô nếu muốn (`Manifest::graphql`).
9. **Core chỉ có API** — không giao diện web hay trang quản trị (trang tài liệu API sinh tự động thì được).

## Luật dữ liệu

- **ID:** UUIDv7 sinh trong ứng dụng. **Tiền:** số nguyên đơn vị nhỏ nhất + mã tiền tệ, không float, không decimal của
  database. **Thời gian:** lưu UTC.
- **Đa khách:** bảng cấp khách có `tenant_id`; mọi truy vấn lọc qua công cụ kernel (`.scoped(&tenant)`; gate `tenant-scope`;
  cố ý quét mọi khách thì ghi `// tenant-scope: <lý do>`). Dữ liệu theo tổ chức có `org_id`. Không bao giờ trả dữ liệu của
  khách hay nhánh người gọi không có quyền.
- **Đọc / ghi tách kết nối:** trên handle của `db` (`tenant.db()`…): `read()`, đọc bản vừa commit `read_latest()`, ghi
  `begin_write()`. Handle đọc bị cấm ghi. Transaction ghi ngắn: không gọi mạng, không hash mật khẩu bên trong. `read()` có
  thể là bản sao trễ: chỉ cho dữ liệu trả về; dữ liệu dẫn tới một lần ghi (`If-Match`, đổi trạng thái, job quyết "hết
  việc") đọc `read_latest()` hay trong transaction ghi; test bằng `TestDatabase::freeze_reads`.
- **Migration:** khai qua `ModuleMigrations`; viết mới theo `migration::{Migration, Plan}` (bước dữ liệu `DataStep`), không
  `MigrationTrait` / `SchemaManager` (đã gỡ; gate `migration-legacy`); bảng của module `x` tên `x_…` (cả `x_migrations`); có `down`. Migration **đã
  phát hành** không sửa — thêm migration mới. Từ phiên bản ổn định đầu tiên (1.x): không phá bản đang chạy (mở rộng rồi thu hẹp; gate `migration-safety`).
- **Truy vấn qua `autoxide_kernel::db`:** `#[derive(Record)]` + `tenant.db()`; module không khai `sea-orm` / `sea-query`
  (gate `wrapped-libraries`; module chưa chuyển nằm trong `xtask/library-baseline.txt`, chỉ giảm — sửa kiểu cũ tới khi chuyển
  cả module). SQL viết tay (`db.sql`, hạng thử nghiệm: `use autoxide_kernel::unstable::db::SqlQueries as _;`) chỉ ở chỗ
  đã đo là chậm, chạy trên cả hai database, ghi lý do vào `docs/DECISIONS.md`; dựng bằng `db.sql(…)` của handle.

## Luật code

- Cấm `unsafe`. Không `unwrap()` / `expect()` / `panic!` ngoài test — trả lỗi.
- File `.rs` trên 800 dòng: cảnh báo; trên 1200: chặn (trừ `xtask/file-length-baseline.txt`, không được dài thêm). Tách
  theo trách nhiệm, chỉ di chuyển code.
- Một kiểu lỗi chung: `autoxide_kernel::error::Error`. `code` viết `snake_case`, lỗi của module có tiền tố `<module>.`.
  **`code` là i18n key**: câu tiếng Anh ở chỗ tạo lỗi là mặc định, bản tiếng Việt ở `locales/vi.json` của crate (khai qua
  `Manifest::translation`); `xtask check` chặn `code` thiếu bản dịch. Client không nêu ngôn ngữ thì trả tiếng Anh.
- Response chỉ có `Data<T>`, `Page<T>`, lỗi `Problem` (RFC 9457). **Mọi danh sách là `Page<T>`** (chủ dự án; gate
  `api-unpaged-list`, `xtask/api-shape-allow.txt` chỉ giảm). Chia trang keyset (`limit` / `cursor` / `order`): `Find::page` +
  `PageQuery`; `Find::page_by` + `NaturalOrderPageQuery` cho thứ tự tự nhiên; có `sort` thì `SortChoicePageQuery`. Cột sắp
  NOT NULL, có index khớp (lọc + sắp + id); không `OFFSET`. `page_of` chỉ cho danh sách không nằm trong database. Tool MCP
  danh sách dùng cùng tham số và trả `pagination`.
- `///` trên kiểu `ToSchema` / `IntoParams` và trên handler vào OpenAPI: viết **tiếng Anh**, cho người gọi API. Doc
  comment của phần công khai (kernel, testkit, `crates/app/src/lib.rs`, `api` của module) cũng tiếng Anh (gate
  `doc-language`); giải thích cho chủ dự án ở đó dùng `//` tiếng Việt.
- Log bằng `tracing` với trường có tên; không `println!`; không log secret, token, mật khẩu, thân request. Số đo bằng
  `metrics`, tên tiền tố `<module>_`, nhãn thuộc tập nhỏ cố định.
- Tên trong code và OpenAPI bằng tiếng Anh; comment `//`, tài liệu nội bộ, tên test viết tiếng Việt được.
- Cấu hình: mỗi biến khai một lần bằng `Setting`, đọc qua `ConfigReader`; không `std::env::var`. Tên chuẩn ngành nếu có
  (`DATABASE_URL`), còn lại tiền tố `AUTOXIDE_`. Chỉ có `.env.example`, không có `.env`.
- Không thêm thư viện khi vài chục dòng tự viết là đủ; thêm thì ghi `docs/STACK.md`.
- **Kernel sạch nhất có thể** (chủ dự án): đổi cách làm thì gỡ cách cũ trong cùng đợt — không để hai đường song song,
  code chết hay cầu nối tạm; chỗ chưa gỡ kịp nằm trong baseline `xtask/` (chỉ giảm) kèm lý do ghi ngay tại dòng baseline hay comment. Đụng file trên 800
  dòng thì tách theo trách nhiệm.
- Core không gọi nhà cung cấp AI (chủ dự án, 09/12/2026); thân thiện với AI nghĩa là MCP + OpenAPI cho agent gọi vào.
- Không viết mã quyết định (`D-…`) trong code hay tài liệu: lý do viết thẳng ra.

## Ngôn ngữ tài liệu

- **Cho người ngoài** (README, hướng dẫn, mô tả OpenAPI / MCP, doc comment công khai): **chỉ tiếng Anh**, viết cho AI agent
  đọc: ngắn, có cấu trúc, không lặp, mỗi điều một nguồn duy nhất (chỗ khác link tới). Ngoại lệ duy nhất: `README.md` có bản
  tiếng Việt `README.vi.md` (cửa vào cho người Việt), sửa bản này thì sửa bản kia trong cùng commit (gate
  `docs-english-only`, `docs-translation`).
- **Nội bộ** (file này, `docs/STACK.md`, `docs/DECISIONS.md`, skill, comment `//`, báo cáo): **tiếng Việt**.
- Trong tiếng Việt, thuật ngữ kỹ thuật giữ tiếng Anh, không dịch (gate, port, key, lock, thread, transaction, migration,
  index, event, job queue, retry, role, permission, token, trait, handler, endpoint, secret, deprecated…), cùng mọi tên thư
  viện, lệnh, kiểu dữ liệu. Thuật ngữ khó lần đầu xuất hiện trong tài liệu cho chủ dự án thì giải thích ngắn trong ngoặc.

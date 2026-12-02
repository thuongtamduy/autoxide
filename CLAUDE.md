# CLAUDE.md

Luật cho AI agent làm việc trong repo này (nội bộ, tiếng Việt), nạp vào mọi lượt — chỉ giữ LUẬT và CON TRỎ. `AGENTS.md` là
bản tiếng Anh ngắn cho người ngoài và agent của công cụ khác; hai file không được mâu thuẫn (luật mới ghi ở đây, luật người
ngoài cần biết thì chép tóm tắt sang `AGENTS.md`).

## Dự án

Autoxide: lõi backend Rust, core trước, module cắm vào sau.

- **Dùng gì, vì sao** → [`STACK.md`](STACK.md)
- **Làm gì tiếp** → [`docs/ROADMAP.md`](docs/ROADMAP.md); đặc tả từng bước → [`docs/steps/`](docs/steps/README.md)
- **Đã chốt gì** → [`docs/DECISIONS.md`](docs/DECISIONS.md): chỉ quyết định đang áp dụng, theo chủ đề. Đổi thì sửa thẳng
  tại chỗ (skill `record-decision`); không có mã số quyết định, không ghi lịch sử — git giữ lịch sử.

## Mục tiêu

Dựng một lõi backend Rust **tiêu chuẩn, đầy đủ, nhanh, tối ưu, dễ phát triển, hiện đại, phù hợp AI agent**; dễ nâng cấp, dễ
bảo trì; chạy trên **cả SQLite và Postgres**; có REST + OpenAPI và MCP. Core xong khi mọi bước của lộ trình xanh trên cả
hai database.

| Tiêu chí        | Nghĩa là                                                                                   |
| --------------- | ------------------------------------------------------------------------------------------ |
| Tiêu chuẩn      | Theo chuẩn ngành: REST, OpenAPI, JWT, TOTP, Argon2id, UUIDv7, OTLP                         |
| Đầy đủ          | Mỗi tính năng có test, tài liệu, xử lý lỗi; chạy trên cả hai database                      |
| Nhanh           | Đường nóng không query thừa, list có index và pagination, không chặn thread async          |
| Tối ưu          | Đo trước rồi mới tối ưu; không đổi tính đúng lấy tốc độ; không thêm thư viện thừa          |
| Dễ phát triển   | Thêm module không phải sửa core; ranh giới rõ; một cách làm cho mỗi việc                   |
| Hiện đại        | Bản ổn định mới nhất của Rust và thư viện; không dùng API deprecated                       |
| Phù hợp AI      | Xem mục "Thân thiện với AI"                                                                |

Trước khi làm và trước khi báo xong, tự hỏi: việc này có đưa core tới gần "xong" không; có làm core khó nâng cấp, khó bảo
trì, khó cắm module hơn không; có chạy trên cả SQLite và Postgres không. Thấy lạc thì dừng, quay về lộ trình, nói rõ với
chủ dự án.

Autoxide làm nền cho một **sản phẩm mới**, ai cũng dùng được (không gắn một công ty hay một ngành), **mã nguồn mở, công
khai toàn bộ**; giao diện là repo riêng. Phục vụ mọi mô hình kinh doanh bằng cấu hình theo từng khách (khách độc lập, nhiều
cửa hàng, SaaS theo tính năng, chuỗi cha-con, sàn). Hệ quả:

- Core **trung lập với nghiệp vụ**: khái niệm của một ngành (đơn hàng, kho, bài viết, bệnh nhân…) thuộc module.
- Người lạ tự cài và dùng được: mặc định hợp lý, lỗi rõ, tài liệu cài đặt đủ.
- Repo công khai: viết mọi thứ như người lạ sẽ đọc; không tên máy chủ, IP, đường dẫn riêng, thông tin cá nhân. **Secret
  không bao giờ vào git.**
- **Đường tới 1.0** (chủ dự án): đóng băng tính năng nghiệp vụ mới, làm bước 71 của lộ trình theo hướng dài hạn. Không
  dựng module mới trước 1.0, trừ bộ nối nhà cung cấp thật (SePay, MoMo, Giao Hàng Nhanh, eSMS, SePay eInvoice). Module
  nghiệp vụ hiện có là danh sách đóng (xem `crates/app/src/modules.rs`); thêm module cần chủ dự án giao.
- Thay đổi chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly dữ liệu giữa khách phải qua **kiểm độc lập** (agent
  khác đọc code và hợp đồng, không đọc kết luận của người viết); còn lại dựa CI xanh.
- **Trước 1.0 không giữ tương thích:** đổi API, hợp đồng Rust, migration chưa phát hành, tên cấu hình tự do — không cần
  `#[deprecated]`, không giữ endpoint cũ, không cần ghi chú nâng cấp. `api-diff`, `semver`, `migration-safety` chỉ cảnh
  báo; từ 1.0 tự chặn.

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
- Nguồn chưa thống nhất thì ghi "cần đối chiếu văn bản gốc / người có chuyên môn pháp lý", không chặn việc. Không làm tính
  năng giúp né luật.

## Agent tự quyết

- **Tự quyết, không hỏi.** Nhiều cách thì chọn cách đơn giản nhất giải quyết trọn vấn đề, làm, sang bước kế.
- Quyết định có ảnh hưởng lâu dài (thư viện, quy ước, ngoại lệ cho luật ở đây) ghi vào `docs/DECISIONS.md` bằng skill
  `record-decision`. Mục ghi "(chủ dự án)" không tự đổi — muốn đổi thì hỏi.
- **Chỉ dừng lại hỏi khi:** cần secret thật, cần trỏ tên miền, sắp làm việc không hoàn tác được bên ngoài máy (deploy
  production, xoá dữ liệu thật, push lần đầu), hay muốn đảo quyết định của chủ dự án.
- **Chủ dự án mới học Rust.** Báo cáo tiếng Việt, lời thường: kết quả và việc họ cần làm, không giả định họ đọc được diff.
  Trong code, comment giải thích VÌ SAO ở chỗ Rust khác thói quen TypeScript (ownership, lifetime, trait, `async`).

## Thân thiện với AI

**Agent phát triển được repo:** luật ở đây, việc tiếp ở lộ trình, quyết định ở `docs/DECISIONS.md`, quy trình ở skill, đúng
sai do gate phán; tên rõ, file không quá dài, mỗi việc một cách làm.

**Agent dùng được sản phẩm:**

- OpenAPI là hợp đồng đầy đủ, luôn khớp code (`docs/openapi.json`, sinh bằng `autoxide openapi`, phục vụ ở
  `/api/v1/openapi.json`). Mỗi handler: một dòng `///` (summary) và `description` cho từng response.
- Lỗi có `code` ổn định và `message` nói rõ phải sửa gì. Cùng envelope, pagination, cách lọc ở mọi endpoint.
- Lệnh ghi an toàn khi gọi lại (idempotency key). Có API key cho máy. Có MCP endpoint: module khai tool gắn permission, gọi
  cùng service layer như REST.

## Chia agent

Được chia, bao nhiêu tuỳ máy và độ khó — chạy skill `split-work` trước. Giao việc dùng Opus, effort trung bình mặc định,
cao cho bảo mật, tiền, thuế, cách ly khách, migration và kiểm độc lập; giữ phiên con sống và giao nhiều việc liên tiếp cùng
vùng code. Mỗi việc nhỏ, phạm vi rõ, một push; kernel làm trước module, phần chạm bảo mật / tiền / cách ly khách là việc
riêng. Agent biên dịch mỗi agent một worktree; file dùng chung do agent chính giữ; agent chính kiểm lại báo cáo và chạy gate
trên bản đã gộp. Không ghi số đo của máy nào vào repo.

## Không đoán API thư viện

Thư viện ở đây mới hơn kiến thức của model (SeaORM 2, utoipa 6, sqlx 0.9…). Dùng API chưa từng dùng trong repo thì tra đúng
phiên bản đang ghim bằng skill `check-library-api` và để `cargo check` xác nhận.

## Gate — định nghĩa "xong"

Lệnh: **`./gate.sh --quick`** trước mỗi commit; **`./gate.sh`** (đầy đủ, cả hai database) bắt buộc xanh trước khi phát hành.
Các bước và biến môi trường ghi ở đầu `gate.sh`.

- Công tắc **`GATE_LOCAL`** = `on` (mặc định) | `off` (chủ dự án chọn; agent không tự tắt, nghe "tắt gate" / "bật gate"
  thì đổi và chuyển lời cho phiên con). `off`: gate chạy fmt, `xtask check`, SDK, clippy, api-diff, deny, gitleaks, không
  test; agent chạy thêm `cargo xtask regen --check` khi đổi API hay cấu hình, và chỉ các bài test vừa viết hay sửa. Không
  chạy bộ test tổng trên máy — CI chạy. Khi `off`, **CI xanh thay "gate nhanh xanh"** ở mọi luật.
- Tới 1.0: trên máy chỉ chạy test của crate đang sửa, trên SQLite; Postgres do CI kiểm.
- Gate đỏ thì sửa code — không nới gate, không tắt lint, không bỏ qua test. Ngoại lệ thật cần thì ghi vào
  `docs/DECISIONS.md`.
- Đổi cấu hình hay API: `cargo xtask regen` (sinh lại `openapi.json`, `mcp-tools.json`, `.env.example`, SDK). Ba bài test giữ
  tài liệu khớp code: `.env.example`, `docs/openapi.json` (kèm mô tả đủ), luật sở hữu bảng.
- Code mới phải có test. Thứ ghi đồng thời (job, idempotency, refresh token) có test đồng thời trên cả hai database.
- Test chạm database dùng `TestDatabase::run(async |database| { … })` của `autoxide-testkit` (database trống mỗi test, chọn
  theo `TEST_DATABASE_URL`); test qua REST / MCP dựng app bằng `TestApp::builder(test)`. Không tự mở kết nối cố định.
- `unwrap` / `expect` trong test: trong `#[cfg(test)] mod tests`, hay trong `tests/` với `#![allow(…)]` đầu file. Trong
  `src/` không tắt các lint này.
- Test tích hợp của một crate là **một** chương trình: file trong `tests/integration/`, khai `mod <tên>;` ở
  `tests/integration/main.rs`; không tạo `tests/<tên>.rs` rời.
- Thay đổi người dùng thấy: thêm `changelog.d/<tên>.<mục>.md`, không sửa `CHANGELOG.md`.
- Lời nhắc "có thay đổi chưa commit / chưa push" lúc dừng lượt đến từ nền tảng, không vượt luật gate: chưa xanh thì chưa push
  (commit cục bộ thì được).

### Nhánh, merge, phát hành

- Việc gom vào nhánh `develop` (push vào đó không chạy CI). Phiên con: nhánh riêng tách từ `develop`, gate theo
  `GATE_LOCAL`, push nhánh, **không mở PR**, báo phiên điều phối. Chỉ phiên điều phối push `develop` (kiểm báo cáo, gộp,
  `cargo xtask regen`, `cargo xtask check`, `cargo xtask sdk --check`).
- Gộp `develop` → `main` bằng một PR **bật auto-merge** (`gh api -X PUT repos/<owner>/<repo>/pulls/<số>/ccr/auto_merge -f
  merge_method=merge`; `main` bắt `ci-ok` xanh) rồi làm tiếp, **không ngồi chờ CI**. Đỏ thì sửa trên `develop`, push lại;
  push mới có thể tắt auto-merge — đọc `auto_merge` của PR, `null` thì bật lại. Gom 1–2 lần mỗi ngày.
- PR thường chạy CI bản nhanh; job chỉ cần trước phát hành chạy ở push `main`; nhãn `full-ci` ép chạy đủ.
- Xong một mục: đánh dấu trong `docs/ROADMAP.md`, commit. Xong trọn một bước thì gộp vào `main`, **không** phát hành; phát
  hành khi xong một giai đoạn của lộ trình hay khi chủ dự án bảo, theo `docs/RELEASING.md` (merge PR phát hành là đủ, tag
  và Release tự chạy, dùng lại CI xanh của commit trên `main`).

## Bố cục workspace

| Thư mục          | Crate              | Vai                                                        |
| ---------------- | ------------------ | ---------------------------------------------------------- |
| `crates/kernel`  | `autoxide-kernel`  | Nền mọi module dựa vào; không phụ thuộc module nào         |
| `crates/testkit` | `autoxide-testkit` | Đồ dùng cho test; chỉ khai ở `[dev-dependencies]`          |
| `crates/host`    | `autoxide-host`    | Phần chỉ binary dùng (log, số đo, trace); chỉ `autoxide` khai |
| `crates/app`     | `autoxide`         | Binary; nơi duy nhất đăng ký module                        |
| `modules/<tên>`  | `autoxide-<tên>`   | Mỗi module một crate                                       |
| `xtask`          | `xtask`            | Công cụ cho người phát triển (`cargo xtask check`)         |

- Phiên bản và feature flag ở `[workspace.dependencies]` của `Cargo.toml` gốc; crate con viết `<tên>.workspace = true`.
  Mỗi crate có `license.workspace = true` và `[lints] workspace = true`.
- Crate module chỉ mở `pub mod api;` (trait và kiểu cho module khác) và `pub fn module(…)`; còn lại riêng tư. Module khác
  chỉ dùng `autoxide_<tên>::api::…`; `api` không tham chiếu phần bên trong.
- Crate `autoxide` còn là thư viện: phần công khai chỉ có `autoxide::Autoxide` (`Autoxide::new().run()`); module ở repo
  khác ghép bằng `.module(…)`. `examples/external-module/` là workspace Cargo riêng (`./gate.sh --only example`).
- Module cài trait `Module` (`autoxide_kernel::module`), đăng ký ở đúng một chỗ: `crates/app/src/modules.rs`. Thứ tĩnh khai
  trong `Module::manifest` (`Manifest::new(…)…`), thứ cần service đăng ký trên `StartContext` trong `start`. Core cần module
  khai thêm gì thì thêm hàm vào `Manifest` / `StartContext`, không bắt module cũ sửa. Hàm khai báo cũ của `Module` chỉ còn
  cho module trong `xtask/module-contract-legacy.txt` (chỉ giảm).
- `cargo xtask check` kiểm các luật trên.

## Luật kiến trúc

1. **Module sở hữu bảng của mình.** Không đọc, ghi, join bảng của module khác.
2. **Gọi module khác qua trait nó công bố:** `context.provide::<dyn Trait>(…)` trong `start`, bên dùng
   `context.require::<dyn Trait>()`; bên cần đăng ký sau bên cung cấp.
3. **Việc phụ đi qua event** (audit, thông báo), ghi cùng transaction với thay đổi: khai qua `Module::events`, thêm
   `event::outbox_migration`, ghi bằng `Outbox::record(&transaction, …)`; nhận qua `Module::subscriptions`. Bên nhận chịu
   được nhận lại.
4. **Không foreign key xuyên module** — chỉ giữ ID, kể cả với bảng người dùng.
5. **Logic ở service layer.** Handler: lấy dữ liệu vào → gọi service → trả envelope; không truy vấn database. Thân JSON nhận
   bằng `ValidJson<T>`; trường service kiểm thì chỉ service kiểm, gom mọi lỗi báo **một lần**. Tạo mới trả `Created` (201 +
   `Location`).
6. **Mọi route có OpenAPI:** handler mang `#[endpoint(…)]` (khai `permission = "…"`, `signed_in` hay `public`), liệt kê
   trong `routes![…]`, trả qua `Module::endpoints` (module chưa chuyển còn `#[utoipa::path]` + `OpenApiRouter::routes`).
   Không `.route(…)` trần. Route của module `x` dưới `/api/v1/x`; module khai phần đuôi.
7. **Kiểm quyền bằng permission, không bằng tên role.** Module khai `Module::permissions` (`<module>.<việc>`); handler nhận
   `principal: Principal` rồi `principal.require(&NOTES_WRITE)?`; tài liệu handler nêu permission. Module nghiệp vụ không
   phụ thuộc module `auth`.
8. **REST và MCP dùng chung service.** Tool MCP không có logic riêng, không làm được điều REST cùng permission không làm
   được; permission REST giới hạn theo phạm vi thì tool truyền `principal` vào service (gate `mcp-principal`).
9. **Core chỉ có API** — không giao diện web hay trang quản trị (trang tài liệu API sinh tự động thì được).

## Luật dữ liệu

- **ID:** UUIDv7 sinh trong ứng dụng. **Tiền:** số nguyên đơn vị nhỏ nhất + mã tiền tệ, không float, không decimal của
  database. **Thời gian:** lưu UTC.
- **Đa khách:** bảng cấp khách có `tenant_id`; mọi truy vấn lọc qua công cụ kernel (`.scoped(&tenant)`; gate `tenant-scope`;
  cố ý quét mọi khách thì ghi `// tenant-scope: <lý do>`). Dữ liệu theo tổ chức có `org_id`. Không bao giờ trả dữ liệu của
  khách hay nhánh người gọi không có quyền.
- **Đọc / ghi tách kết nối:** `Database::read()`, `Database::write()`, nhiều lệnh ghi thì `Database::begin_write()`. Kết nối
  đọc bị cấm ghi. Transaction ghi ngắn: không gọi mạng, không hash mật khẩu bên trong.
- **Migration:** khai qua `ModuleMigrations`; bảng của module `x` tên `x_…` (cả `x_migrations`); có `down`. Migration **đã
  phát hành** không sửa — thêm migration mới. Từ 1.0: không phá bản đang chạy (mở rộng rồi thu hẹp; gate `migration-safety`).
- **Truy vấn qua `autoxide_kernel::db`:** `#[derive(Record)]` + `tenant.db()`; module không khai `sea-orm` / `sea-query`
  (gate `wrapped-libraries`; module chưa chuyển nằm trong `xtask/library-baseline.txt`, chỉ giảm — sửa kiểu cũ tới khi chuyển
  cả module). SQL viết tay (`db.sql`) chỉ ở chỗ đã đo là chậm, chạy trên cả hai database, ghi lý do vào `docs/DECISIONS.md`;
  dựng bằng `autoxide_kernel::database::statement`.

## Luật code

- Cấm `unsafe`. Không `unwrap()` / `expect()` / `panic!` ngoài test — trả lỗi.
- File `.rs` trên 800 dòng: cảnh báo; trên 1200: chặn (trừ `xtask/file-length-baseline.txt`, không được dài thêm). Tách
  theo trách nhiệm, chỉ di chuyển code.
- Một kiểu lỗi chung: `autoxide_kernel::error::Error`. `code` viết `snake_case`, lỗi của module có tiền tố `<module>.`.
  **`code` là i18n key**: câu tiếng Anh ở chỗ tạo lỗi là mặc định, bản tiếng Việt ở `locales/vi.json` của crate (khai qua
  `Module::translations`); `xtask check` chặn `code` thiếu bản dịch. Client không nêu ngôn ngữ thì trả tiếng Anh.
- Response chỉ có `Data<T>`, `Page<T>`, lỗi `Problem` (RFC 9457). **Mọi danh sách là `Page<T>`** (chủ dự án; gate
  `api-unpaged-list`, `xtask/api-shape-allow.txt` chỉ giảm). Chia trang keyset (`limit` / `cursor` / `order`): `fetch_page` +
  `PageQuery`; `fetch_page_by` + `NaturalOrderPageQuery` cho thứ tự tự nhiên; có `sort` thì `SortChoicePageQuery`. Cột sắp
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
- Không thêm thư viện khi vài chục dòng tự viết là đủ; thêm thì ghi `STACK.md`.
- AI: chỉ qua trait `TextModel` / `Embedder` (`autoxide_kernel::ai`), không gọi nhà cung cấp trực tiếp, không gọi trong
  transaction ghi. Luật cho mô hình ở `instructions`, dữ liệu người dùng ở `input`; kết quả theo JSON Schema, chỉ thành gợi
  ý hay bản nháp — không tự đăng. Test dùng `FakeTextModel` / `FakeEmbedder`.
- Không viết mã quyết định (`D-…`) trong code hay tài liệu: lý do viết thẳng ra.

## Ngôn ngữ tài liệu

- **Cho người ngoài** (README, hướng dẫn, mô tả OpenAPI / MCP, doc comment công khai): **tiếng Anh**; README và hướng dẫn
  có bản **tiếng Việt song song** (`*.vi.md`), sửa bản này thì sửa bản kia trong cùng commit.
- **Nội bộ** (file này, `STACK.md`, `docs/ROADMAP.md`, `docs/DECISIONS.md`, skill, comment `//`, báo cáo): **tiếng Việt**.
- Trong tiếng Việt, thuật ngữ kỹ thuật giữ tiếng Anh, không dịch (gate, port, key, lock, thread, transaction, migration,
  index, event, job queue, retry, role, permission, token, trait, handler, endpoint, secret, deprecated…), cùng mọi tên thư
  viện, lệnh, kiểu dữ liệu. Thuật ngữ khó lần đầu xuất hiện trong tài liệu cho chủ dự án thì giải thích ngắn trong ngoặc.

## Phạm vi

Làm theo thứ tự `docs/ROADMAP.md`. Không dựng thứ ở bảng "Chưa làm, đã cân nhắc" của `STACK.md` (microservice, MySQL,
MongoDB) khi chủ dự án chưa mở. GraphQL đã mở, làm trước 1.0 (mục G7 của lộ trình).

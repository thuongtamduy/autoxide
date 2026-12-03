# Quyết định hiện hành

Chỉ ghi điều **đang đúng**, theo chủ đề. Không ghi lịch sử: điều gì đổi thì sửa thẳng mục đó (lịch sử nằm trong git; nhật ký cũ đầy đủ: `git show 4446aae6:docs/DECISIONS.md` và `git show 4446aae6:docs/decisions/`).
"(chủ dự án)" = chủ dự án quyết — agent không tự đảo, muốn đổi thì hỏi. Luật làm việc hằng ngày ở `CLAUDE.md`, quy trình gate / nhánh / phát hành ở skill `ship` (`.claude/skills/ship/SKILL.md`); file này chỉ giữ chi tiết và quyết định hai chỗ đó không nêu. Trước 1.0 không giữ tương thích: đổi tự do, không cần ghi chú nâng cấp.

Mục lục: [Phạm vi và mục tiêu](#phạm-vi-và-mục-tiêu) · [Kiến trúc module và kernel](#kiến-trúc-module-và-kernel) · [Database, dữ liệu, job, event](#database-dữ-liệu-job-event) · [HTTP, REST, OpenAPI](#http-rest-openapi) · [MCP, AI, agent dùng API](#mcp-ai-agent-dùng-api) · [Xác thực, phân quyền, bảo mật](#xác-thực-phân-quyền-bảo-mật) · [Đa khách, tổ chức, gói](#đa-khách-tổ-chức-gói) · [Hợp đồng cho giao diện](#hợp-đồng-cho-giao-diện) · [Module nội dung, file, liên lạc](#module-nội-dung-file-liên-lạc) · [Tiền, thuế, chứng từ](#tiền-thuế-chứng-từ) · [Pháp luật và tuân thủ](#pháp-luật-và-tuân-thủ) · [Thương mại](#thương-mại) · [Vận hành và hiệu năng](#vận-hành-và-hiệu-năng) · [Quy trình, gate, lộ trình](#quy-trình-gate-lộ-trình)

## Phạm vi và mục tiêu

### Sản phẩm
- Đích dài hạn: nền để nhà phát triển dựng mini app / website trên tài khoản, phân quyền, thanh toán, thông báo của core. Hai tầng mở rộng: module Rust biên dịch chung (tin cậy, toàn quyền) và ứng dụng ngoài bất kỳ ngôn ngữ chỉ gọi API trong quyền khách đồng ý (bước 65). Mọi giao diện, kể cả mini app, ở repo riêng (chủ dự án).
- Không tính năng nào giả định một kiểu vận hành (tự vận hành hay dịch vụ nhiều khách); chợ ứng dụng thuộc từng bản cài, không có danh bạ trung tâm (chủ dự án).
- Giới thiệu sản phẩm: backend thương mại sẵn cho Việt Nam (thuế, hoá đơn, địa chỉ hành chính, tuân thủ) và AI agent dùng được; core vẫn trung lập nghiệp vụ (chủ dự án).
- Core gồm: cấu hình, migration theo module, lỗi, đăng nhập, role / permission, pagination, OpenAPI, phiên bản API, health, log, metrics, tracing, audit, job queue, lưu file, i18n, MFA, rate limiting, login throttling, idempotency key, backup / restore (chủ dự án).
- Đa mô hình kinh doanh (thiết kế ở `docs/research/business-foundation.md`): dữ liệu `shared` / `dedicated` theo khách, `single` mặc định; cây tổ chức với độ sâu quyền `own`/`unit`/`subtree`/`tenant`, dữ liệu mang `org_id`, cài đặt kế thừa; gói là dữ liệu, kernel cưỡng chế module / tính năng / hạn mức (chủ dự án).
- Bước tạm dừng giữ đặc tả nhưng không bao giờ là bước kế; sau 1.0 mở bước 65 (chợ ứng dụng + mini app) đầu tiên (chủ dự án).

### Đường tới 1.0
- Thứ tự trước 1.0: sửa lỗi, trả nợ, hoàn thiện; bước 71, mục còn mở của bước 70, rồi bước 54 và 52 (sau 71 G1–G2) (chủ dự án).
- Mục lớn có quyết định thiết kế trước khi code, test hai database, tài liệu EN + VI (chủ dự án).
- G5 (plugin WebAssembly, đường không viết code) làm ngay sau 1.0; SDK Python vẫn trong 1.0 (chủ dự án).
- Dời sau 1.0 (chủ dự án, 03/12): mã hoá dữ liệu cá nhân theo trường (cây khoá và nhật ký kiểm toán khó sửa lén đã có, giữ); bước 54 phần giải thích / mô phỏng quyền, endpoint AuthZEN, cache quyền. Hướng dẫn `docs/ACCESS.md` vẫn làm trước 1.0.
- Gọn phạm vi 1.0 (chủ dự án giao điều phối quyết, 03/12): việc tiện ích, đo đạc tối ưu, nợ mức thấp và tính năng chưa ai dùng dời sau 1.0, đánh dấu **(Sau 1.0)** trong `docs/ROADMAP.md` — gồm trợ lý AI / sức khoẻ người bán / tóm tắt cuối ngày của bước 52, `cargo autoxide make`, mutation testing, CI nhanh hơn, tách kernel, hoá đơn người xuất khẩu, mục mail / passkey RP của "Cấu hình theo từng khách". Giữ trước 1.0: phần định hình hợp đồng ổn định (G1, G2, G14), bảo mật, đúng luật thuế / dữ liệu cá nhân.
- Không thêm bộ nối nhà cung cấp mới trước 1.0, kể cả nhà cung cấp Việt Nam; năm bộ nối đã có (SePay, MoMo, Giao Hàng Nhanh, eSMS, SePay eInvoice) giữ hạng thử nghiệm, chạy thử bằng tài khoản thật sau 1.0. Thị trường nước ngoài (gói thuế, quy tắc tuân thủ, bộ nối theo nước) cũng sau 1.0 (chủ dự án, 03/12).
- Hai hạng hợp đồng: ổn định (SemVer từ 1.0) và thử nghiệm (đổi ở minor). Bộ nối nhà cung cấp, hoá đơn điện tử, ZNS, thoại, khối trang, phân tích, module chưa chín là thử nghiệm (chủ dự án).
- Từ 1.0 cam kết: REST, mã lỗi, cấu hình, migration, kernel cho module ngoài, event, webhook, tool MCP, phần mở rộng OpenAPI, CLI, định dạng file sao lưu / xuất (có phiên bản, 1.x đọc được mọi 1.y trước) (chủ dự án).
- Điều kiện ra 1.0: mục mở của 71, P4/P6/P9/P16/P17 của 70, bước 54, 52 xong; gate đầy đủ xanh hai database; vòng cuối pentest kiểu bên ngoài không lỗi mức cao, rà pháp lý không điểm chặn, dùng thử RC không lỗi hợp đồng mở; chỉ số G9 đạt (chủ dự án).
- Pentest, rà pháp lý, dùng thử RC do phiên AI đóng vai, độc lập với phiên viết code, mỗi vòng một phiên mới, vòng cuối trên `1.0.0-rc.N`; tài liệu (`SECURITY.md`…) nói rõ đây không phải ý kiến pháp lý hay chứng nhận bảo mật. Lỗi mức cao báo kín cho phiên điều phối, công bố sau khi sửa; người ngoài báo lỗ hổng qua GitHub private vulnerability reporting, mốc công bố 90 ngày (chủ dự án).
- Phạm vi 1.0 còn gồm G13 (RC, hỗ trợ dài hạn, tài liệu có phiên bản, nhiều máy chủ, mối đe doạ, mã hoá trường, RPO / RTO, giấy phép thư viện) và G14 (chính sách nền tảng, sổ tay vận hành, thử hỏng trong CI, công cụ chuyển 0.x → 1.0); ngoài đó không thêm (chủ dự án).
- Lộ trình công khai, luật đóng góp, đường đề xuất thay đổi có bản tiếng Anh (chủ dự án).
- Bước 54 (phân quyền nâng cao) bắt buộc trước 1.0. Phần "chưa rà" của P6 không chặn 1.0: tính năng đã có thì hỗ trợ chạy và dùng, chưa có thì coi như chưa bật (chủ dự án).
- Không chặn 1.0: bộ test agent thật (`AGENT_EVAL_AI_API_KEY`), chạy thử bằng tài khoản thật của bộ nối nhà cung cấp (người dùng tự thêm tài khoản thử khi cần) (chủ dự án).
- Cắt `1.0.0-rc.1` sau khi mọi mục của điều kiện ra 1.0 xong; vòng cuối pentest, rà pháp lý, dùng thử chạy trên RC (chủ dự án).
- Pháp lý chưa có văn bản gốc / chuyên gia: agent tự quyết theo quy định hiện hành, giữ nhãn "do AI rà, cần đối chiếu văn bản gốc / người có chuyên môn pháp lý" trong tài liệu và dữ liệu (chủ dự án).
- Trước `rc.1`: tối ưu lại toàn bộ — gỡ khỏi mã nguồn mọi thứ đã đánh dấu không dùng nữa (legacy, deprecated, baseline tạm, cầu nối), rút gọn `docs/DECISIONS.md`, tài liệu, lộ trình; lịch sử phát triển (`CHANGELOG.md` trước 1.0, `docs/roadmap/done.md`, báo cáo rà, nghiên cứu) chỉ giữ bản tóm lược cho người dùng (chủ dự án).
- Phát hành gói: npm (`@autoxide/sdk`), crates.io (`autoxide-cli` và crate công khai), PyPI (`autoxide-sdk`) chạy từ `release.yml`; ưu tiên Trusted Publishing (OIDC, không secret), không được thì token trong GitHub secret, không bao giờ trong repo hay chat (chủ dự án).

### Agent và người mới
- `.cursor/rules/autoxide.mdc` và `.github/copilot-instructions.md` trỏ `AGENTS.md`, kèm bảy luật chính.
- `autoxide demo` = `serve` với cấu hình điền sẵn (người dùng đặt thì thắng), bí mật lưu `demo-state` (`0600`), mật khẩu quản trị in ra màn hình (chỉ demo); dữ liệu mẫu chỉ là dữ liệu tham chiếu, không bản ghi nghiệp vụ giả.
- `cargo xtask doctor` kiểm máy người phát triển (khác `autoxide doctor` kiểm bản cài); mỗi luật của `xtask check` có dòng "cách sửa" trong `crates/cli/src/hints.rs`.
- Agent không tự đổi chế độ công khai của repo; bước 50 chỉ làm khi chủ dự án nói đã công khai, trước đó quét gitleaks toàn lịch sử (chủ dự án).

## Kiến trúc module và kernel

### Ranh giới và bố cục
- Kernel sạch nhất có thể, kể cả khi đổi giữa chừng (chủ dự án, 03/12/2026): thay cách làm thì gỡ cách cũ trong cùng đợt — không để hai đường song song, không giữ code chết, hàm "tạm" hay cầu nối quá một lô gộp vào `main`. Chỗ cũ chưa gỡ kịp phải nằm trong một baseline của `xtask/` (chỉ giảm) kèm mục lộ trình có người làm; file trên 800 dòng tách theo trách nhiệm khi đụng tới. Mỗi lô gộp `main` không được làm baseline nào dài ra.
- Không foreign key xuyên module: service tự kiểm ID tồn tại (chủ dự án).
- Crate module không xuất macro. Kernel và testkit không phụ thuộc module nào.
- Tên module: chữ thường, số, `_`; không trùng, không là tiền tố `<tên>_` của module khác, không `sqlite`/`pg`. Tên là tiền tố của bảng, biến `AUTOXIDE_<TÊN>_`, permission, event, mã lỗi.
- Module chính thức (mọi hạng, kể cả bộ nối) ở repo này tới 1.0; sau 1.0 xem lại việc tách repo (chủ dự án).
- `notes` là module mẫu, không đăng ký trong binary, là khuôn của `cargo xtask new-module <module> <entity>` (chép rồi đổi tên, không tự đăng ký); hướng dẫn ở `docs/MODULE_GUIDE.md` (+ `.vi.md`).
- `autoxide-host` giữ log tiến trình, bộ thu Prometheus + `/metrics`, xuất trace OTLP. Phần chỉ binary dùng nhưng chính kernel còn chạy (`backup` cả backup theo lịch, `transfer`, rollback của migration: `RollbackPlan`, `DryRunLimits`, `LostData`, `RollbackStep`, `pending_error`, và `rollback_plan` / `rollback` là hàm tự do nhận `&Migrator` chứ không phải phương thức, vì phương thức của kiểu ổn định gọi được mà không viết đường nội bộ, gate không bắt được) ở hạng **nội bộ** `autoxide_kernel::host::…` sau feature `host`: chỉ `autoxide-host` bật (kernel tự test qua feature `host` của testkit), host `pub use` lại thành `autoxide_host::{backup, transfer, migration}`, binary chỉ dùng đường của host (gate `host-tier`). Vì phần đa khách của kernel (dời / tách / xuất / xoá khách, lựa chọn module) gọi `transfer` và `Migrator`, backup theo lịch chạy trên hàng đợi và sổ `kernel_backups` của module `kernel`: chuyển code sang crate host buộc mở rộng hợp đồng kernel hay chép bảng / hàng đợi sang module mới; hạng nội bộ cho cùng kết quả hợp đồng, và dời code sang crate host sau này không đổi đường `autoxide_host::…` của binary. `Modules` không nhận module nội bộ từ ngoài (không còn bên dùng). `Migrator` (kể cả `MigrationState`), `Database::connect`, `setup`, `tls` giữ hạng ổn định vì module dùng (test migration của module, `SetupStep`, `install_crypto_provider`); `MigrationLock` còn ở `migration` tới khi phân hạng phần đa khách chỉ binary dùng (`tenancy::Placements` nhận nó, mục lộ trình G1); `builtin`, `module_catalog`, `user_flags` vốn `pub(crate)`, không thuộc hợp đồng.
- Kernel chia nhóm riêng tư (`contracts/ data/ security/ ops/ values/`); đường dẫn công khai không mang tên nhóm (`tests/public_paths.rs` giữ). Tách kernel thành nhiều crate theo lớp dời sau 1.0, vì lợi < 20% và vướng orphan rule.
- Thứ tự đăng ký: `address` → `organizations` → `auth`…; `tax` → `ledger` → `invoices` → `compliance` → `notifications` → `newsletter`, `comments`, `content` → `plans` → thương mại → `reporting`. Module trước cần module sau thì công bố điểm cắm đảo chiều trong `api` (`CatalogExtensions`, `OrderExtensions`, mỗi điểm cắm một lần).

### Trait `Module` và `StartContext`
- `Module` dùng `manifest() -> Manifest` (mọi thứ tĩnh: tên, migration, permission, event, cài đặt, bản dịch, hạn mức, phụ thuộc, hạng, record), `configure`, `start(&mut self)`, `dormant(&self)` — trait chỉ có bốn hàm đó (`manifest` bắt buộc); thứ cần service (route, tool MCP, subscription, job, task, check, prompt, resource, client config) đăng ký trên `StartContext` trong `start`. `Manifest::migrations` / `upgrades` nhận closure (manifest dựng lại mỗi lần kernel hỏi, migration chỉ dựng khi cần). `StartContext::routes` gọi lần hai mà trùng route / webhook → lỗi khởi động.
- Kernel lấy handle (`Outbox`, `JobQueue`, `SyncLog`…) chỉ qua `context.kernel::<H>()`; getter riêng của `StartContext` là nội bộ kernel. Phần đăng ký của module nội bộ `kernel` cần mọi module đã khởi động (route / tool / job xuất dữ liệu cần kho file, tài liệu `client-config`) đi qua `StartContext::when_storage_known` (nội bộ kernel, chạy ngay sau khi biết kho file, giữ đúng vị trí trong danh sách).
- `contribute::<dyn T>` là đường duy nhất đăng ký điểm mở rộng (`PersonalData`, `WorkSource`, `ExportSource`, `TenantSeed`, `SampleData`, `SandboxCopy`, `SwitchHook`…); thiếu `dyn` → lỗi khởi động. Đăng ký có khoá (`resource_type`, `search_*`…) giữ là hàm có tên.
- `later::<dyn T>()` chỉ khi thứ tự đăng ký buộc ngược với `require`; `get()` = `None` nghĩa là tính năng không có. Module đăng ký sau cắm gì vào module đăng ký trước thì `provide` + `later`, không tự làm ô `OnceLock<Arc<…>>` trong service (thành vòng tham chiếu).
- Không vòng `Arc` giữa service module và kernel: ô kernel trỏ tới trait module công bố giữ `Weak` (`Later`, `WeakSlot`; `apis` của `Modules` giữ bản mạnh), và `Drop` của `Modules` dọn các sổ chung kernel trao cho module (khối, gợi ý tìm, số liệu tóm tắt, loại đối tượng, tool tự động hoá, dữ liệu cá nhân, xác minh tài khoản). Ô / sổ đã dọn mà còn bị đọc (handle giữ quá chương trình) thì báo lỗi `shutting_down`, không coi như "không giới hạn" / "đã xác minh" / bản xuất thiếu. Test `e2e::runtime_close` giữ luật này trên cả hai database.
- `Subscription::optional` nghe event của module có thể chưa cài; `Subscription::new` với event không ai khai vẫn lỗi (bắt gõ sai).
- `SwitchHook::switch(&self, control: &db::AllTenantsTx, …)` chạy trong transaction chuyển tách / gộp ở database điều khiển, không commit, không mở transaction khác; module nghỉ không có hook.
- Hàm tạo kiểu kernel: `new(…)` nhận trường bắt buộc, setter mang đúng tên trường (không `with_`), trả `Self`.
- Bản giả trait của module ở `autoxide_<tên>::api::testing` sau feature `testing`, tên `Fake<Trait>` / `Fake<Trait>Module`. `bench_seed` ở testkit: module khai testkit `optional` sau feature `bench-seed` — ngoại lệ duy nhất của "testkit chỉ ở dev-dependencies".

### Chọn module, hạng, chế độ nghỉ
- Bật / tắt module bằng `AUTOXIDE_MODULES` (`core`, `official` mặc định, `all`, `tên`, `-tên`), lọc trước khi đăng ký: module tắt không có route, tool MCP, job, migration trên database mới; dữ liệu cũ giữ nguyên. Phụ thuộc bắt buộc tự bật kèm; lỗi chỉ khi người cài tự mâu thuẫn (chủ dự án).
- Manifest khai `stability`, `essential`, `depends_on` (mỗi `require(...)?`; thứ lấy bằng `.ok()` không khai).
- Hai hạng module, danh sách ở `docs/MODULES.md` (chủ dự án): official (bật sẵn, bản mới đọc được dữ liệu cũ) và experimental (tắt sẵn, ghi "có thể đổi", API có thể phá vỡ, không bao giờ tự xoá dữ liệu). Module chính thức không phụ thuộc module thử nghiệm.
- Hạng lúc 1.0: core `mail`, `auth`, `idempotency`; official `ai`, `files`, `address`, `organizations`, `audit`, `webhooks`, `compliance`, `notifications`, `plans`, `media`, `content`, `forms`, `menus`; còn lại experimental. Lên official khi lộ trình hết mục mở, có người dùng thật, API ổn định; `tax` / `ledger` / `invoices` thêm luật sư rà xong.
- Không lặng lẽ tắt module có dữ liệu: bảng nghiệp vụ có dòng mà module không được chọn → `serve` không khởi động, `doctor` báo `modules_turned_off` kèm dòng cấu hình; tắt có chủ ý = nêu `-<module>`. Không đọc được database lúc `serve` → không khởi động. Lối thoát theo từng placement: placement không kết nối được mà có tên trong `AUTOXIDE_UNCHECKED_PLACEMENTS` thì `serve` khởi động không xem nó (ghi cảnh báo, gợi ý chạy `doctor` khi nó về); placement có tên mà kết nối được vẫn bị xem — vì một placement hỏng không được chặn cả máy chủ, còn bỏ qua phải là việc người cài khai rõ, đúng tên.
- `SAMPLE_MODULES` (official + `tax,ledger,invoices,catalog,inventory,shipping,promotions,orders,customers`) chỉ cho `demo` và compose; mặc định chương trình vẫn `official`. Hợp đồng sinh trong repo (openapi, mcp-manifest, `.env.example`) luôn gồm mọi module.
- `plans` thiếu `invoices` / `ledger`: không nhận tiền kỳ, không huỷ kỳ đã có hoá đơn, job lập hoá đơn lỗi; mã `plans.invoicing_unavailable` 409 (không 503, để agent không retry mãi).
- Chế độ nghỉ: module bị tắt chạy `dormant` thay `start`, chỉ đăng ký xuất dữ liệu cá nhân và bên nghe `USER_DELETED`, vì nghĩa vụ dữ liệu cá nhân áp cả tính năng đã tắt (Luật 91/2025, NĐ 13/2023 — cần đối chiếu văn bản gốc). Event của module nghỉ không ghi; xoá chưa trọn thì thử lại, không báo xong.
- "Đã cài" = `<module>_migrations` có ít nhất một dòng (`migration::module_installed`); module nghỉ chỉ migrate / xuất / xoá / dời ở database đã cài. Vòng đời khách (xoá, xuất, dời, tách, gộp) gom bảng của module bật + nghỉ; `copy` / `backup` từ chối khi còn dữ liệu của module tắt.

### Hợp đồng công khai và cô lập thư viện
- Module chỉ dùng thư viện bên thứ ba qua lớp kernel; kiểu thư viện không xuất hiện ở chữ ký ổn định. Gate `wrapped-libraries` chặn cả trong `cargo autoxide check` cho module ngoài (chủ dự án).
- Lớp bọc của kernel: `db` (`Record`, `Col`, `Expr`, `Cond`, handle `TenantDb`/`TenantTx`/`ControlPlane`/`AllTenants`, `Sql`); `http` (`#[endpoint]`, `routes!`, `#[derive(Schema/Params/Validate)]`, `Headers`…); `migration::{Plan, Table, Index, col, DataStep}`; `time::{Timestamp, Date, Duration, TimeZone, …}`; testkit có `StatusCode`, `Method`, bộ dựng request. Module dùng thẳng được: `serde`, `serde_json`, `uuid`, `tokio`, `tracing`, `futures-core`, `bytes`.
- `time::Duration` có dấu, micro giây, không `serde`; `Timestamp ± Duration` kẹp biên, đầu vào người dùng dùng `checked_*`.
- Hàm kernel tự dựng câu và nhập vào transaction của module (`Outbox::record`, `require_at`, `OrgTree`…) nhận `&impl db::Executor`; `Executor` niêm phong, chỉ handle của `db` cài (kết nối SeaORM thô không phải `Executor`; trong kernel bọc bằng `Raw` nội bộ, test dùng `db::executor_for_tests` sau feature `testing`). Kết nối thô của `Database` (`read`/`write`/`begin_write`/`begin_snapshot`, `database::statement`) ngoài kernel chỉ có khi bật `unstable`, ở ngay đường cũ chứ không dưới `unstable::…`: ngoại lệ cho quy ước ba hạng, vì đó là hàm của một kiểu ổn định (`Database`) mà binary và testkit cần cho SQL viết tay; bản dựng mặc định (hợp đồng ổn định) không có chúng.
- `cargo xtask migrate-module` (sẽ vào `cargo autoxide` cho module ngoài) sửa code module sang hợp đồng mới, giữ comment, chèn `// TODO(autoxide-migrate)` chỗ không chắc.
- Ba hạng API kernel: ổn định (`autoxide_kernel::<mô-đun>`), thử nghiệm sau feature `unstable` ở `autoxide_kernel::unstable::…` (hợp đồng bộ nối, `blocks`, `analytics`, `report`, `automation`, `custom_fields`, `sync`, `sandbox`, `distribution`, `moves`, `domains`…), nội bộ ở `autoxide-host` và `autoxide_kernel::host::…` (feature `host`, chỉ host bật). `api` của module ổn định không lộ kiểu thử nghiệm (gate `stable-signatures`, `module-api-tier`).
- Kiểu sẽ lớn thêm gắn `#[non_exhaustive]`; `match` ngoài crate có `_` mặc định an toàn (bỏ qua + `warn`, hay từ chối). Enum quyết định cho / không cho, tiền, thuế, trạng thái chứng từ / thanh toán giữ exhaustive (ghi ở `xtask/exhaustive-allow.txt`, `match` không có `_`), vì biến thể mới phải làm vỡ biên dịch ở chỗ quyết định.
- Module ở repo riêng ghép bằng `Autoxide::new().module(<hàm tạo>).run()`, đăng ký sau module chính thức, qua cùng bộ lọc `AUTOXIDE_MODULES`, mặc định bật (chủ dự án).
- Công cụ cho module ngoài là lệnh `cargo autoxide` (crate `crates/cli` = `autoxide-cli`, binary `cargo-autoxide`): `new <module> [--entity] [--dir] [--db sqlite|postgres] [--core-path]` sinh repo module (module, máy chủ `acme`, test hai database, `check.sh`, CI, README EN/VI, `AGENTS.md`), `check [<dir>]` chạy luật module của `cargo xtask check` kèm cách sửa. Tên `cargo autoxide` vì binary `autoxide` đã là máy chủ; crate không phụ thuộc crate nào của core (luật `dependency`) để `cargo install` nhanh, không cần mã nguồn core. Cài bằng git tag (`cargo install --git … --tag vX.Y.Z autoxide-cli`) tới khi lên crates.io.
- Một nguồn khuôn: `examples/external-module` (gate build + test nó). `cargo xtask regen` gói nó cùng tên `modules/*` vào `crates/cli/src/template.bundle` (nhúng bằng `include_str!`, vì `cargo package` chỉ lấy file trong thư mục crate); `cargo xtask check` đỏ khi gói lệch (`generated-file`). Repo sinh ra phụ thuộc core bằng git tag `v<phiên bản của chính CLI>` — CLI và core phát hành cùng phiên bản nên khuôn luôn khớp core. Luật module và phần đổi tên khuôn nằm trong thư viện của `autoxide-cli`, `xtask` gọi lại (không chép); thư viện đó không hứa ổn định, chỉ binary là sản phẩm.
- Chưa làm: `cargo autoxide doctor`, `migrate-module`, `make <loại>` (thêm thực thể / endpoint / migration) — mục G6 của lộ trình.
- Đăng crates.io mọi crate trừ `xtask` và module mẫu `notes` (hai crate này tự khai `publish = false`, luật `publish-ready` kiểm; workspace `publish = true`): `autoxide` là thư viện module ngoài ghép vào và phụ thuộc mọi module, nên "crate công khai cần cho module ngoài" là cả bộ. `cargo xtask publish-check` thử đóng gói (chủ dự án chốt đăng 03/12).

### Tiện ích kernel
- `TemplateEngine` (`minijinja` hộp cát: không include / macro / `safe`, cấm `{% autoescape %}`, giới hạn fuel / độ sâu / `AUTOXIDE_TEMPLATE_MAX_BYTES`) là ngôn ngữ mẫu duy nhất của dự án, vì mẫu khách sửa là dữ liệu không tin cậy; không có module `email` riêng (chủ dự án).
- `PublicUrl` (`AUTOXIDE_HTTP_PUBLIC_URL`): `link(path)`; chưa đặt → 503 `public_url_missing`.
- Sổ khối: `BlockType` tên `<module>.<khối>`, schema props là phần con JSON Schema kernel tự kiểm (`additionalProperties: false`); `GET /kernel/blocks` cho mọi người đăng nhập.

### Bộ nối nhà cung cấp
- Mỗi bộ nối một crate `modules/<tên>`, hạng thử nghiệm, sau trait sẵn có; core không đổi hợp đồng vì một nhà cung cấp. Viết theo tài liệu công khai (ghi URL + ngày đọc), test bằng `FakeProviderServer` (hai khách, webhook gửi lại), ghi rõ "chưa kiểm với dịch vụ thật"; hướng dẫn `docs/guides/provider-adapters.md` (chủ dự án).
- Tài khoản nhà cung cấp là của từng khách, khách tự cấu hình qua API cài đặt: nhóm `connection` (`<module>.connection.<loại>.<trường>`, secret `.secret()`, mã hoá, không ra API hay log), cần `kernel.settings.manage` + step-up (chủ dự án). Địa chỉ API nhà cung cấp là cấu hình người vận hành (`AUTOXIDE_<TÊN>_API_URL`, `…_SANDBOX_API_URL`); khách chỉ chọn `environment` = `production` | `sandbox`.
- `autoxide_kernel::provider`: `ProviderAccounts` (thiếu → 422 `provider.not_configured`, không rơi về tài khoản khác), `http_client` / `send` (hạn giờ, không redirect, không log secret, địa chỉ khách chọn chỉ IP public), `hmac_sha256`, `constant_time_eq`. Lỗi của nhà cung cấp ánh xạ sang `code` ổn định `<module>.*`.
- Webhook theo khách: URL kết thúc bằng định danh HMAC dẫn xuất (không lưu), ghép từ `AUTOXIDE_HTTP_PUBLIC_URL` (không đoán từ `Host`); `resolve_webhook` tìm khách trước, bộ nối kiểm chữ ký bằng secret của khách đó (`verify_signed(tenant, &Headers, body)`). Không nhận webhook không xác thực, không đặt key trong URL.
- Secret không đi qua MCP: `kernel.set_setting` từ chối secret (`kernel.setting_secret_rest_only`).

## Database, dữ liệu, job, event

### Database và kết nối
- SQLite (dev, test, bản cài nhỏ một máy, đóng gói kèm binary) và PostgreSQL 16, 18, 19 (production), đổi bằng `DATABASE_URL`; khuyến nghị PostgreSQL 19 hoặc SQLite (chủ dự án). MySQL không cam kết, MongoDB ngoài phạm vi (chủ dự án).
- UUIDv7 nên thứ tự ID = thứ tự tạo, dùng được cho pagination; đổi lại ID lộ thời điểm tạo (chủ dự án).
- Phía ghi SQLite đúng một kết nối, WAL, `synchronous=NORMAL`, bật foreign key mọi kết nối. Kết nối đọc bị cấm ghi bằng SQLite read-only và Postgres `default_transaction_read_only=on`. `begin_write()` trên SQLite là `BEGIN IMMEDIATE`, vì `DEFERRED` gây "database is locked" (chủ dự án).
- SQLite trong bộ nhớ bị từ chối ở cấu hình. `DATABASE_READ_URL` (read replica) chỉ cho Postgres. `AUTOXIDE_DATABASE_WAIT_SECONDS` vừa là thời gian chờ kết nối rảnh vừa là thời gian chờ lock ghi.
- Đọc "phải thấy dữ liệu vừa commit" trong kernel đi qua `Database::fresh_connection`: pool ghi khi có replica (replica có thể trễ), pool đọc khi không.
- Kết nối trong pool chỉ được thử (ping) trước khi dùng khi đã rảnh từ 30 giây (`test_before_acquire_if_idle_for`), không ở mọi lần lấy — vì ping mỗi lần thêm một vòng hỏi-đáp cho mỗi câu (đo: list 50 dòng trên Postgres +23% request/s).
- Module đọc "bản vừa commit" bằng `read_latest()` (`db::Latest`), không bằng `begin_write()` rồi rollback: cùng kết nối `fresh_connection`, không transaction ghi (SQLite không lấy kết nối ghi duy nhất — đo: dưới tải ghi, `begin_write` + rollback p50 ~6,6 ms, `read_latest` ~0,15 ms). Cấm ghi ba lớp: không có `insert`/`update`/`delete`, không là `Executor`; `Connection::execute` từ chối; database từ chối (kết nối đọc chỉ đọc, và trên pool ghi của Postgres có replica mỗi câu bọc transaction `READ ONLY`). Mỗi câu một lượt đọc, không snapshot giữa các câu.
- Xung đột tạm thời (Postgres `40001`/`40P01`, SQLite `BUSY`/`LOCKED`) chạy lại bằng `write_with_retry` (tối đa 5 lần, 10–80 ms + jitter; closure tự `begin_write` / `commit`); lỗi khác, kể cả vi phạm unique, trả ngay.

### Lớp dữ liệu `autoxide_kernel::db`
- `#[derive(Record)]` bắt buộc `scope = tenant|global`; cột là hằng có kiểu; tiền tố bảng = tên module, kiểm lúc biên dịch; không có `ActiveModel`. Vì bản lớn của thư viện không được buộc module sửa.
- Handle quyết khách: `tenant.db()` tự lọc record `tenant`; `database.db()` không nhận record `tenant` (lỗi biên dịch); quét mọi khách bằng `all_tenants("lý do")`. `Db` / `AllTenants` chỉ lấy từ `StartContext`. Vi phạm unique đọc bằng `error.conflict()`.
- `insert_many` chia lô 10 000 giá trị gắn mỗi câu (dưới trần tham số của cả hai database); từ hai câu trở lên bọc `SAVEPOINT` để lỗi thì không còn dòng nào; không chạy hai `exec` song song trên cùng `Tx`.
- Đọc có trần thời gian: `within(limit)` (cả `Sql::within`); database tự dừng câu (Postgres `statement_timeout` + `pg_cancel_backend` khi future bị drop; SQLite progress handler) → `503 db.query_timeout`. Thời gian chờ pool tính vào trần; `within` trên transaction ghi là lỗi.
- SQL viết tay: `db.sql(…)` + `#[derive(FromRow)]`; trên `TenantDb` bắt buộc tham số `:tenant`. Gate `raw-statement` chặn `Statement::from_sql_and_values`.

### Thời gian
- Mọi thời gian dùng `autoxide_kernel::time::{Timestamp, Date}` (bọc `jiff` 1.0, múi giờ IANA nhúng trong binary); module không khai `jiff` / `chrono`. SQLite lưu chuỗi RFC 3339 đuôi `+00:00`, Postgres `timestamptz`; JSON là RFC 3339 đuôi `Z`.
- `Timestamp::now()` cắt về micro giây để giá trị trong bộ nhớ bằng giá trị đọc lại trên cả hai database.

### Khoá và ghi đồng thời
- Khoá dòng: `find::<R>().for_update()` trên transaction ghi của `db` (Postgres `FOR UPDATE`, SQLite câu thường vì đã `BEGIN IMMEDIATE`), `for_share()` (`FOR SHARE`). Không dùng mẹo `UPDATE` không đổi gì để khoá.
- Cộng trừ có cận: `Update::adjust` — một câu `UPDATE … SET c = c + Δ WHERE … floor ≤ c+Δ ≤ ceiling`, vì SQLite âm thầm đổi tràn số thành số thực.
- Khoá theo tên tới hết transaction: `Tx::lock_key("<module>.…")` (Postgres advisory xact lock, SQLite không làm gì) cho việc không có dòng ổn định để khoá, vd trần đếm-rồi-chèn; nhiều khoá thì lấy cùng thứ tự.
- Đánh số tuần tự: `numbering::next` trên `kernel_sequences`, một câu `INSERT … ON CONFLICT DO UPDATE … RETURNING` trong transaction của bên gọi (rollback không tiêu số). Không dùng `SEQUENCE`.
- Đối soát số liệu ở database khác (vd hạn mức `plans`): chụp sổ, đếm ngoài transaction, khoá dòng rồi chụp lại; chỉ ghi khi sổ không đổi, thử lại tối đa 3 lần.
- Dời số liệu giữa hai kho: cùng database thì xoá + chèn trong một transaction; khác database thì chèn (bỏ trùng) rồi xoá.

### Migration
- Mỗi migration schema chạy cùng dòng lịch sử trong MỘT transaction trên cả hai database; data upgrade (`Manifest::upgrades`, `DataUpgrade::after`) chạy ngoài transaction, chạy lại được, có `down`. Kernel tự giữ bộ chạy (không `sea-orm-migration`).
- Luật sở hữu bảng kiểm bằng cách hỏi database sau khi migrate (`schema_ownership_violations`): bảng thiếu tiền tố, foreign key sang module khác.
- Migration đã commit chỉ được viết lại mã Rust (vd sang API `Plan`) khi file chụp schema `xtask/migration-schema/<module>.<sqlite|postgres>.txt` không đổi; test `e2e::migration_schema` chụp schema sau từng bước (cả `down`) trên hai database, sinh lại bằng `cargo xtask migration-schema`. Tên migration không bao giờ đổi.
- "Chưa phát hành" của gate `migration-safety` = chưa có trong `crates/app/migration-releases.json`. Trước 1.0 gate này chỉ cảnh báo, từ 1.0 chặn.
- Khoá migration `MigrationLock` (Postgres advisory lock, SQLite file `<db>.migrate-lock`) cho mọi đường migrate. Migrate placement có khoá riêng (advisory lock mức session trên kết nối tách khỏi pool) + một chỗ `active` duy nhất trong `kernel_migration_runs`; người giữ khoá tự dọn lượt bỏ dở.
- `migrate up --all` (và job API) chạy `main` rồi từng placement; placement hỏng thành `behind` mà không chặn placement sau, mã thoát 1; chạy lại tiếp từ chỗ dừng.
- `AUTOXIDE_MIGRATE_ON_START=true` (tắt mặc định): migrate database chính trước khi mở port, rồi xếp job nền `kernel.migrate_placements`. Đi cùng `AUTOXIDE_STARTUP_TASKS` và `AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL`: tạo quản trị viên đầu tiên, mật khẩu sinh ngẫu nhiên ghi vào `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_OUT` (mặc định `data/initial-admin-password`, `0600`; không ghi được thì lỗi khởi động), log chỉ có email và đường dẫn; đọc / xoá bằng `autoxide initial-password [--remove]` (image distroless không có shell). Production nên chạy `autoxide upgrade` một lần mỗi deploy.

### Nâng cấp, lùi bản, backup
- `crates/app/migration-releases.json` (nhúng binary) ghi mỗi migration thuộc bản phát hành đầu tiên nào; lúc phát hành chạy `cargo xtask migration-releases record X.Y.Z`. Bản đang cài suy từ migration đã áp, không có cột phiên bản.
- `autoxide upgrade`: kiểm bảng tương thích (`OLDEST_UPGRADE_FROM`, `MANUAL_STEPS` + `--confirm <id>`) cho database chính và từng placement; backup (`--backup now` mặc định: chỉ database còn migration chờ, vào `--backup-dir`; `--backup recent` dùng bản định kỳ còn manifest và ghim nó 30 ngày; `--no-backup`); migrate database chính rồi placement (`--parallel` 1–16, mặc định 2; SQLite luôn 1); ghi lượt `kind = upgrade`; chạy `doctor`. Chạy lại tự làm tiếp. Mã thoát 0/1/2/3 (xong / hỏng / cấu hình sai / xong một phần); báo cáo không bao giờ chứa URL database.
- `autoxide upgrade` dùng pool cỡ lệnh (tối đa 2 ghi + 2 đọc mỗi database, cho chính nó, bản sao lưu và `doctor`), đóng pool lập kế hoạch trước khi sao lưu: pool cỡ máy chủ phình khi máy bận (sqlx trả kết nối bằng task nền) và ba chương trình trong một lệnh từng làm Postgres hết chỗ (`too many clients` → "pool timed out").
- Mọi lệnh CLI xong với một chương trình thì gọi `Runtime::close()` (hay `DatabaseRegistry::close_placements()` rồi đóng database chính), không chỉ `runtime.database.close()`: bỏ chương trình cũng giải phóng pool nhưng kết nối đóng ở nền, không ai chờ. Không gọi trong `serve` khi đang phục vụ request; `serve` đóng pool placement sau khi máy chủ dừng.
- `autoxide rollback --to X.Y.Z` chạy bằng binary MỚI: gỡ migration không có trong bản X (placement trước, database chính sau); `--dry-run` đo bảng / cột / dòng sẽ mất; cần `--yes`, mất dữ liệu cần `--accept-data-loss`; migration `irreversible()` thì từ chối → khôi phục backup. Chờ `events_pending` về 0 trước khi lùi qua bảng thử lại event.
- Compose chạy service `upgrade` trước `app`; Kubernetes chạy `Job` `upgrade --backup recent --backup-max-age-hours 30`.
- `autoxide backup|restore <thư mục>`: một định dạng trung lập (SQLite + file, quyền `0700`) cho mọi cách cài, không cần công cụ ngoài. Backup đọc nguồn trong snapshot, ghi `backup.json` sau cùng (thiếu thì restore từ chối), không bao giờ chép `kernel/backups/`; restore từ chối backup chứa symbolic link.
- Chép dữ liệu giữa hai database: `autoxide copy --to <URL>` / `--to-stdin`, đích phải trống, một transaction ở đích, đếm lại từng bảng.
- `doctor` báo có bản mới bằng cách đọc `Location` của `/releases/latest` (không theo redirect, 3 giây); tắt bằng `AUTOXIDE_UPDATE_CHECK=false`.

### Event (transactional outbox)
- Bảng `<module>_events` dựng bằng `event::outbox_migration` + `outbox_actor_migration`; tên event `<module>.<việc>`, payload là JSON chữ; đăng ký nghe event không ai khai là lỗi khởi động.
- `Dispatcher` giao từng bên nhận theo thứ tự đăng ký, bên lỗi không chặn bên sau; trạng thái bên lỗi ở `kernel_event_deliveries`, thử lại riêng bên đó với backoff 2, 4, 8… giây (tối đa 1 giờ), quá `MAX_ATTEMPTS` thì dead-letter riêng bên đó. Một lượt tối đa 50 giây. Nhiều máy chủ không giao trùng nhờ `UPDATE … claimed_until`.
- Event trong `NEVER_GIVE_UP` (`privacy::USER_DELETED`, `auth.access_revoked`) không bao giờ vào dead-letter, thử lại mỗi giờ.
- Event đã giao xoá sau 7 ngày (trừ khi còn dòng thử lại). Số đo `events_pending`, `events_dead`, `events_oldest_pending_seconds`, `events_failed_total` (nhãn `database`, `module`).
- Event mang `actor` + `actor_kind` (`user`, `agent`, `service`, `system`, `support`, `app`, `scim`; `public` cho người lạ qua `Actor::public()`), `subject` = `<loại>:<id>`, `Actor.access` (`direct` / `delegation` / `support` + id). API key có `kind`. Payload không bao giờ chứa mật khẩu, hash, secret, token, API key.
- Tổ chức của event đọc duy nhất qua `Delivered::org_id()` (`org_id` đầu payload → `after.org_id` → `before.org_id`); event về dữ liệu của một đơn vị phải ghi `org_id` ở một trong ba chỗ.
- Audit là module `audit` nhận mọi event, khoá chính = ID event (giao lại thì bỏ qua), payload `{"before", "after"}`, chỉ thêm. Mỗi khách một chuỗi băm `(tenant_id, sequence)` (`audit-v1`, SHA-256, `payload_hash` + `chain_hash`, không băm `tenant_id` nên chuỗi đi theo khách khi dời). Xoá dữ liệu cá nhân bỏ dữ liệu nhưng giữ `payload_hash`; dòng mất dữ liệu chỉ hợp lệ khi chuỗi có `USER_DELETED` cùng `subject`. Doctor `audit.chain` báo dòng bị sửa / xoá / chèn. Cách băm `v1` không sửa; cần đổi thì thêm `v2`.
- Chuỗi audit có khoá `audit-v2` (G16): dòng mới = HMAC-SHA256 (hex) dưới khoá chuỗi của khách (`kernel_data_keys`, loại `chain`, purpose `kernel.audit_chain`, bọc bằng khoá bản cài để xoá khách vẫn kiểm được), băm thêm khách + id khoá; dòng ghi `chain_key_id`. Đầu chuỗi ký (khách, số thứ tự, mã băm, `v2_from`) và **mọi** đầu chuỗi phải có chữ ký — data upgrade `u0001_sign_chain_heads` ký đầu chuỗi có sẵn (lùi: một transaction, kiểm chuỗi trước, chuỗi bị sửa thì từ chối, băm lại `v1` và để dấu "đã lùi" có chữ ký nên chạy lại được); bộ ghi và tách / gộp chỉ nối vào đầu chuỗi ký đúng — đầu chuỗi chưa ký chỉ data upgrade được ký, và từ chối khi khách còn khoá chuỗi đang hoạt động (lùi thì cho nghỉ khoá). Sau một lần lùi, chuỗi chạy ở dạng `v1` không khoá: lần nâng cấp kế tiếp tin dữ liệu `v1` lúc đó (giới hạn cố hữu, chấp nhận), nên hạ chuỗi về `v1` hay xoá khoá đều bị báo; doctor còn đối chiếu sổ khách (khách mất đầu chuỗi bị báo), tách / gộp kiểm chuỗi nguồn trước khi ký lại ở đích. Nối chuỗi ngay trong bộ ghi (đã chạy ngoài request, qua event), không qua job niêm phong như thiết kế §3.4 — job đó chỉ cần khi có audit đồng bộ của `reveal`. Neo ra ngoài: job `audit.anchor` mỗi 15 phút ký checkpoint `{khách, số thứ tự, mã băm, lúc}` bằng Ed25519 (`ring`; hạt giống = khoá `sign` purpose `kernel.audit_anchor`, bọc bằng khoá bản cài), gửi qua trait `AuditAnchor` (kernel `unstable::security`; module bộ nối công bố, không có thì thư mục `AUTOXIDE_AUDIT_ANCHOR_DIR`, mỗi checkpoint một file tạo một lần; không có nơi lưu thì tắt). Doctor so checkpoint mới nhất và báo dòng quá 45 phút chưa có checkpoint (tuổi theo `recorded_at` nằm trong HMAC); task `audit.verify_anchors` so mọi checkpoint và báo khách có checkpoint mà mất chuỗi; job không ký cho đầu chuỗi ký sai hay khi checkpoint trước không còn khớp chuỗi. Còn hở: các dòng ghi sau checkpoint mới nhất (≤ 15 phút), và mọi thứ khi không cấu hình nơi lưu.

### Stream event (SSE, WebSocket)
- Chỉ stream event module chủ động khai `EventInfo::streamable(permission)`, không stream thay đổi theo bảng. Tắt mặc định (`AUTOXIDE_EVENTS_STREAM`). Không có tool MCP tương ứng.
- Mỗi tiến trình một `StreamHub` hỏi vòng bảng outbox (`AUTOXIDE_EVENTS_STREAM_POLL_MS`, lùi 5 giây rồi khử trùng để không sót transaction commit muộn); không LISTEN/NOTIFY. Nối lại bằng `Last-Event-ID`; quá 7 ngày hay bù quá 10 000 event → `event: reset`.
- Quyền: permission của event; phạm vi cả khách thấy mọi event, hẹp hơn chỉ thấy event mình gây ra hay mình là người nhận; event khai `to_audience()` tới thêm người trong `audience` của payload (trường này bị bỏ trước khi gửi). Kết nối sống tối đa 30 phút; mỗi user 5, mỗi khách 200, tổng 1000 → 429 `kernel.stream_too_many`.
- WebSocket `GET /api/v1/kernel/events/ws` dùng chung `StreamHub` và bộ lọc quyền của SSE, chỉ nhận lệnh điều khiển JSON (không ghi dữ liệu), thân ≤ 16 KiB; xét lại xác thực mỗi `AUTOXIDE_EVENTS_WS_RECHECK_SECONDS` (hỏng → đóng 4401, mất quyền → 4403). Tín hiệu tạm ("đang gõ", online) chỉ trong một tiến trình; module góp `SignalTopics` quyết ai được vào.

### Job queue
- Job lưu trong database (không Redis), bảng `<module>_jobs` (`job::jobs_migration`), đưa vào bằng `JobQueue::enqueue` trong transaction của thay đổi; loại job `<module>.<việc>` (chủ dự án).
- Claim sau trait `Claim`: Postgres `FOR UPDATE SKIP LOCKED`, SQLite cùng câu không khoá; test claim đồng thời trên cả hai.
- Claim giữ 5 phút, bộ chạy mặc định quá 4 phút 30 là lỗi; job dài khai `JobRegistration::timeout(limit)`, được gia hạn mỗi 1/3 hạn. Tối đa `AUTOXIDE_JOBS_CONCURRENCY` (4) mỗi module. Lỗi thử lại 2, 4, 8… giây (tối đa 1 giờ); quá `max_attempts` (10) thì `failed_at` = dead-letter trong bảng (`autoxide jobs failed|retry`, `POST /api/v1/kernel/jobs/{id}/retry`). Job xong xoá sau 7 ngày, payload ghi `null` ngay khi xong (link chứa token không nằm lại); dead-letter giữ payload. Chạy ít nhất một lần.
- Lịch định kỳ "mỗi N giây", `unique_key = schedule:<tên>:<số khoảng>` để nhiều worker chỉ sinh một job; không dùng cron.
- `AUTOXIDE_PROCESS_ROLE`: `all` (mặc định), `api`, `worker`.
- Job có người yêu cầu xong hay hỏng hẳn thì kernel phát `kernel.job_finished`; `notifications` gửi tin trong ứng dụng (không email). Kernel có job API chung `/api/v1/kernel/jobs` và xuất danh sách ra CSV qua job (module chỉ khai cột xuất được).

### Tìm kiếm
- Tìm không phân biệt dấu: cột khoá tìm lưu dạng `search::fold` (thường, bỏ dấu, `đ`→`d`), tính trong Rust để hai database cho cùng kết quả; `search::normalize` (chỉ viết thường) làm khoá chặn trùng. Không dùng `LOWER` của SQL.
- Mọi mẫu `LIKE` từ dữ liệu người dùng đi qua `autoxide_kernel::search::{starts_with, contains, escape_like}`. Lọc chuỗi phân biệt hoa thường dùng `SUBSTR(…) = …`, không `LIKE` (SQLite `LIKE` không phân biệt hoa thường).
- Chỉ mục tìm thay được: trait `SearchBackend`, mặc định `DatabaseSearch` (`kernel_search_docs`, `kernel_search_filters`), chọn bằng `AUTOXIDE_SEARCH_BACKEND`. Module khai nguồn bằng `context.search_documents(kind, source)`, đồng bộ bằng `SearchIndex::enqueue(&tx, …)` → job `kernel.search_sync`; dựng lại bằng `autoxide task kernel.reindex`.
- "Chứa" trên bảng lớn có chỉ mục trigram sau trait `TextIndex` (`kernel/src/data/search/text_index.rs`), chỉ trên cột dạng `fold` (khớp có dấu kéo theo khớp không dấu; `pg_trgm` với `LC_CTYPE` không hiểu UTF-8 cắt từ ở chữ có dấu nên index cột có dấu gần như vô dụng): SQLite FTS5 `tokenize='trigram'`, contentless (`content=''`, `contentless_delete=1`) theo `rowid` bảng nguồn, trigger giữ khớp mọi đường ghi; Postgres GIN `gin_trgm_ops` (`pg_trgm` trusted, tự cài nếu role có quyền `CREATE`, không thì cảnh báo và quét như cũ). Chỉ mục chỉ thu hẹp, `LIKE` vẫn quyết định nên kết quả hai database không đổi ("ca phe" tìm "cà phê", `%` `_` là chữ thường). Vì: giữ "chứa chuỗi con" hiện có — `tsvector` / FTS5 `unicode61` chỉ khớp nguyên từ / tiền tố, Postgres không có cấu hình tiếng Việt. Đang dùng cho `kernel_search_docs` (`DatabaseSearch`); ô tìm của module vẫn `LIKE` trên cột `fold` (đã đo, `docs/BENCHMARKS.md`); khi bảng module lớn thì mở `TextIndex` cho chính cột đó, không chuyển sang `SearchIndex` (phá phạm vi, thứ tự, bộ lọc của danh sách).
- Bộ lập kế hoạch của cả hai database không phân biệt được chữ phổ biến với chữ hiếm (SQLite build STAT4 + QPSG luôn đi theo index `(tenant_id, kind)`; Postgres ước ~10 dòng cho mọi `LIKE '%…%'`), nên `TextIndex::narrow` tự chọn đường **chỉ theo dữ liệu của chính khách**: đọc 1 000 dòng đầu của khách + loại theo khoá chính (một câu, ~1 ms), đếm chuỗi và từng từ. Khách dưới 1 000 dòng: đường cũ (quét chừng ấy dòng rẻ hơn đọc chỉ mục chung). Chuỗi gặp ≥ 5 lần (Postgres ≥ 2, vì trigram lossy) hoặc mọi từ đều gặp ≥ 25% → chữ phổ biến, đi đường cũ (Postgres viết điều kiện dạng `(fold_key || '') LIKE` để không chọn nhầm GIN); còn lại đi qua chỉ mục (SQLite: bảng con `CROSS JOIN` từ FTS5; Postgres: `LIKE` trên cột có index ở mọi hạng). Không đếm trong bảng chỉ mục (chung mọi khách — đếm thì khách khác quyết đường đi); đọc chỉ mục tốn theo số dòng khớp cả database, như mọi index dùng chung — rủi ro còn lại: khách lớn tìm chữ hiếm với mình nhưng phổ biến ở khách khác cùng database thì chậm hơn, và thời gian trả lời phần nào phản ánh dữ liệu khách khác; hướng lâu dài trên Postgres là index ghép `(tenant_id, fold_key)` (`btree_gin`). Chuỗi dưới 3 ký tự hay có NUL: quét. Index tạo không `CONCURRENTLY` (khoá ghi bảng lúc migrate) — chấp nhận trước 1.0.
- Bảng ảo FTS5 `<bảng>_<cột>_text` của `TextIndex` và bảng phụ của nó (`pragma_table_list` loại `virtual` / `shadow`) không phải dữ liệu (bảng ảo khác vẫn được chép; bảng phụ của mọi bảng ảo không bao giờ chép riêng; module không đặt tên bảng ảo giữ dữ liệu kết thúc bằng `_text`, không đặt bảng thường tên `<bảng ảo>_<hậu tố bảng phụ>` như `_content`, `_data`, `_idx`, `_docsize`, `_config`, `_node` — SQLite coi nó là bảng phụ và nó không được chép): chép khách / tách gộp / kiểm mất dữ liệu khi rollback bỏ qua chúng; chỉ mục tự dựng lại từ bảng nguồn qua trigger. `VACUUM` của SQLite giữ `rowid` trong thực tế nhưng tài liệu không hứa: lệch thì `autoxide task kernel.reindex`.
- Bảng kiểm schema theo khách (`schema_tenancy_violations`) bỏ qua bảng của chỉ mục "chứa" theo danh sách tên **chính xác** do kernel giữ (`search::index_source_table`: bảng FTS5 `<bảng>_<cột>_text` của mỗi cột trong `TEXT_INDEXES` cùng đúng năm bảng phụ `_data`, `_idx`, `_content`, `_docsize`, `_config`), chỉ khi bảng nguồn có mặt; trên Postgres bỏ qua đúng index GIN cùng tên trên đúng bảng nguồn (`search::is_text_index`), index này không bắt đầu bằng `tenant_id` vì nó index chữ chứ không index khách. Không bỏ qua theo mẫu tên. Lý do: bảng phụ FTS5 có lược đồ cố định, không thêm được `tenant_id` (cột `tenant_id UNINDEXED` trong FTS5 cũng không làm bảng phụ có nó); chỉ mục không giữ dữ liệu riêng, mọi câu tìm đọc nó chỉ qua nối `rowid` về bảng nguồn dưới điều kiện khách của người gọi.
- Tìm xuyên module (`GET /kernel/find`) hỏi tối đa 2 nguồn cùng lúc, một hạn chung `AUTOXIDE_SOURCE_TIMEOUT_MS` cho cả request; gói và quyền kiểm một lần mỗi request (mỗi permission một lần) — vì hỏi mọi nguồn song song làm vài chục request tìm rút cạn pool đọc của request khác (đo: `auth/me` chạy cùng lúc 500 → 780 request/s trên Postgres).

### Kiểm thử chịu lỗi
- Thử hỏng (mất kết nối, failover, đầy đĩa, giết tiến trình giữa job / giao event / migrate / backup) là test tích hợp trong gate trên cả hai database, tạo sự cố bằng cơ chế thật của từng database; không thêm job CI.
- Test "nhiều máy chủ" là ba bản (pool, module, worker riêng) trong một tiến trình test, trong gate trên cả hai database.

## HTTP, REST, OpenAPI

### Lỗi và đầu vào
- Lỗi nội bộ ra ngoài luôn là `internal_error` + câu chung; nguyên nhân chỉ vào log.
- Problem (RFC 9457, `application/problem+json`): `type` = URI cố định sinh từ `code` (`<repository>/blob/main/docs/error-codes.md#<code>`, `response::problem_type`), `title`, `status`, `detail`, cộng `code`, `errors` (`field` / `code` / `detail`) và `reason` tuỳ chọn (token: `used` / `expired` / `unknown`). Không đọc được request → 400; đọc được mà giá trị sai → 422; query sai / thiếu tham số → `422 validation_failed` kèm ô sai.
- Danh mục lỗi `docs/error-codes.md` sinh từ mã nguồn bằng `cargo xtask regen` (xtask đọc chỗ tạo lỗi như luật `i18n`: mã, trạng thái, câu tiếng Anh, bản dịch tiếng Việt), kèm "việc nên làm" theo trạng thái — đó là phần gợi ý sửa; câu riêng của từng mã nói chi tiết. URI trỏ GitHub nhánh `main` chứ không trỏ máy chủ đang chạy: giống nhau trên mọi bản cài (agent nhận ra cùng lỗi), không cần `AUTOXIDE_HTTP_PUBLIC_URL`, và RFC 9457 khuyên URI tuyệt đối. Mã của module ngoài repo không có dòng (thêm `Manifest` khai trang lỗi riêng khi có module ngoài cần). Không thêm trường `hint` vào thân: `detail` đã nói phải sửa gì.
- Mọi lỗi, kể cả lỗi thư viện sinh (404, 405, 413…), được lớp ngoài cùng đổi về Problem; không chép thân lỗi 5xx. Timeout → 503 `request_timeout`; panic → 500 `internal_error`.
- `detail` viết cho người dùng; endpoint cần gọi tiếp ghi trong mô tả response OpenAPI.
- Mã lỗi đầu vào: `invalid_json`, `invalid_body`, `validation_failed`, `unsupported_media_type`. Mọi thân request là object đóng (`#[serde(deny_unknown_fields)]`): trường lạ → 422 `invalid_body` nêu tên trường, vì gõ sai tên mà bị bỏ qua thì agent không thấy. Ngoại lệ: SCIM 2.0, thân dùng `#[serde(flatten)]`, JSON Merge Patch.
- Ngoại lệ có chủ đích của ba hình dạng response: EDI B2B nhận / trả XML UBL ở `/api/v1/wholesale/edi/*` (lỗi giao thức vẫn là Problem); SCIM và endpoint giao thức OAuth (xem phần bảo mật).

### i18n
- Hỗ trợ `en`, `vi` (chủ dự án). Dịch ở lớp HTTP theo `Accept-Language` (có `q`), gắn `Content-Language`; thiếu giá trị chỗ điền thì rơi về tiếng Anh, không lộ `{tên}`. `title` và `errors[].detail` luôn tiếng Anh — giao diện tự dịch theo cặp `field` + `code`.
- Module chỉ dịch `code` có tiền tố của mình; file dịch sai là lỗi khởi động; `xtask check` báo cả bản dịch thừa và `code` module thiếu tiền tố.
- `FieldError::new` nhận câu mẫu tiếng Anh viết sẵn (`{tên}` + `.with_param`); khoá dịch là chính câu, tiền tố `field:`; mô tả permission / event, câu kiểm SEO dùng tiền tố `text:`. Gate `i18n-field` chặn câu dựng bằng `format!` và thiếu / thừa bản dịch.

### Route, endpoint, OpenAPI
- `#[endpoint(…)]`: `permission = "…"` sinh `x-permissions`, `security`, 401/403; `operation_id` mặc định là tên hàm; `etag`.
- Module không khai `axum`, `utoipa`, `validator`, `jiff`, `async-trait`: dùng `#[derive(Schema)]` / `Params`, extractor `Path` / `Query` / `State` / `Headers` / `Body`, response `NoContent` / `Download` / `Redirect`, `time::*` và `autoxide_kernel::async_trait`. Nâng utoipa không được làm đổi `openapi.json`.
- Tài liệu là OpenAPI 3.2; lỗi mặc định `$ref` tới `components.responses.Problem`, 429 tới `TooManyRequests`. Scheme `apiKey` (bearer `axk1`) có ở mọi thao tác có `bearer`, trừ thao tác nêu mã từ chối API key (`<module>.session_required`, `auth.api_key_cannot_…`, `kernel.approval_forbidden`; hằng `API_KEY_REFUSED`).
- Thân event gửi webhook khai ở mục `webhooks` của OpenAPI qua `Routes::webhook::<Kiểu>(…)`.
- Tên schema trùng mà khác nội dung giữa các module là lỗi (`autoxide openapi` đỏ); module đặt tên riêng bằng `#[schema(as = <Module>…)]`.
- Trường `#[schema(inline)]` mà kiểu là thẳng một struct / enum thì không viết `///` hay `default` ở trường (utoipa sinh `allOf` hỏng); mô tả đặt ở kiểu chứa nó. Gate `api-inline-field-doc` chặn.
- Gate đọc `docs/openapi.json`: `api-param-description` (mọi tham số có `description`), `api-closed-body`, `api-problem` (4xx/5xx là Problem), `api-unpaged-list`, `api-page-params`; ngoại lệ ở `xtask/api-shape-allow.txt` kèm lý do. `http::lint` kiểm thêm summary, tag, `operationId` không trùng, `$ref` có thật, không chữ tiếng Việt, mỗi operation khai `x-permissions` hay `x-public` và permission được nêu trong mô tả / 403.
- Module thử nghiệm: kernel gắn `x-stability: experimental` và câu "**Experimental**" cho mọi operation và tool MCP của nó.
- Thiết kế đánh phiên bản hợp đồng (bước 70, chưa làm): event khai schema payload (`EventInfo::payload::<T>()`, sinh `docs/events.json`); webhook mang `data.schema` + `data.envelope_version` trong thân đã ký; phần mở rộng `x-*` có danh mục ở kernel, tên mới dạng `x-autoxide-<tên>`.

### Danh sách và pagination
- Chỉ ba ngoại lệ của "mọi danh sách là `Page<T>`", đều là tra cứu theo khoá client gửi: `GET /api/v1/catalog/variants?code=`, `GET /api/v1/comments/public/counts`, `GET /api/v1/inventory/public/availability` (chủ dự án).
- Một cách chia trang cho code mới: `Find::page` / `page_by` / `page_by_keyed` / `page_tiers` của lớp `db`. `fetch_page*` (SeaORM) chỉ còn cho phần control-plane của kernel chưa chuyển sang `Record`, không công bố ra ngoài kernel (module không gọi được); gỡ khi caller cuối chuyển.
- Tham số: `limit` (1–200, mặc định 50), `cursor`, `order`, `count`; `next_cursor` `null` là trang cuối. Chỉ đếm khi `count=true`, chỉ ở trang đầu (`pagination.total`), không có ước lượng.
- `SortChoicePageQuery`: thời gian mặc định `desc`, tên / vị trí / mã / kích thước mặc định `asc`; handler gọi `into_request(enum.default_order())`; mô tả `sort` nêu mặc định và thứ tự của từng giá trị.
- `sort=created_at` keyset theo id khi `created_at` luôn đặt lúc sinh id; bảng có `created_at` đặt khác (nhập, dời khách) thì keyset theo `created_at`.
- Index cũ là tiền tố của index mới thì xoá trong cùng migration. Điều kiện keyset có cận trước (`col >= v AND (col > v OR id > id0)`) để database nhảy thẳng trong index. Bảng khoá ghép thêm cột `id` UUIDv7 làm khoá phá hoà.
- Việc nội bộ chỉ cần N dòng đầu thì `ORDER BY` + `LIMIT` trong SQL và không trả ra API như danh sách đầy đủ.
- Thứ tự theo chữ do collation của database quyết; chỉ cam kết không trùng / sót trong một lần duyệt. Cursor của danh sách khác hay bị sửa → 422 ở ô `cursor`. Cursor không gắn khách (chỉ là vị trí trong truy vấn đã lọc).
- Bảng xếp hạng theo tổng dùng keyset trên `HAVING` + `text_key_cursor`; danh sách gộp nhiều nguồn cùng khoá UUIDv7 dùng `merge_id_pages`; danh sách lọc quyền từng dòng quét tối đa 10 lô mỗi request (trang ngắn mà vẫn có `next_cursor` là hợp lệ), mọi quy tắc xem phải nằm trong SQL.
- `page_of` cũng dùng cho danh sách bị chặn trên theo cấu trúc (dựng từ code, dữ liệu nền cố định, gộp từ nhà cung cấp); khoá chữ duy nhất, trùng khoá là lỗi nội bộ.
- Trait công khai thêm hàm trang có cài đặt mặc định (`RecordHistory::history_page`, `ReferenceSource::referrers_page`); mặc định chỉ để tương thích (đọc tối đa 10 000 rồi cắt), bên cài ghi đè bằng keyset.
- Trường thêm lấy theo lô cho cả trang, không gọi từng dòng; `include=…` chọn trường thêm.

### Phân quyền ở lớp HTTP
- Kernel đặt lớp kiểm `x-permissions` quanh route của mỗi module, trước mọi extractor, gói và service: thiếu mọi permission trong danh sách → 403 `permission_denied`; chưa xác thực → 401. `x-permissions` là hợp đồng được thi hành, kể cả với module ngoài repo. `HEAD` kiểm như `GET`. Phạm vi nút, bản ghi, step-up do service kiểm.
- Thứ tự lớp của module: giới hạn theo khách → permission → gói → duyệt của agent → handler.
- Endpoint người mua mà nhân sự cũng gọi khai thêm `x-buyers: true`.
- Handler danh sách kiểm quyền trước khi đọc tham số trang (403 trước 422); gate `permission-first`, miễn bằng `// permission-first: <lý do>`.
- Router không có lớp permission chỉ tồn tại sau feature `permission-audit`, chỉ testkit bật; bài dò PT-13 đỏ khi không thử được operation nào.

### Idempotency và chống ghi đè
- `Idempotency-Key` (bản nháp IETF) cho `POST/PUT/PATCH/DELETE` mọi endpoint, ở lớp HTTP, chỉ cho request đã xác thực: phạm vi = khách + SHA-256 của người gọi (user, API key) + key — lớp này xác thực qua đúng đường của extractor `Principal` (giới hạn API key, dải IP, audience OAuth, kiểm khách) rồi cất kết quả cho các lớp sau và handler dùng lại, mỗi request xác thực một lần; dấu vân tay gồm method, đường dẫn + query, content-type, thân (thân lớn hơn `AUTOXIDE_HTTP_BODY_LIMIT_BYTES` thì dùng độ dài). Khác dấu → 422 `idempotency_key_reused`; đang chạy → 409 `idempotency_key_in_progress` + `Retry-After: 1`; xong → phát lại + `Idempotent-Replayed: true`. 5xx và response `Cache-Control: no-store` không lưu (gửi lại → 409 `idempotency_result_not_kept`); tool MCP trả secret khai `Tool::returns_secret()`. Giữ 24 giờ, lưu qua trait `IdempotencyStore` của module `idempotency`.
- `Idempotency-Key` **bắt buộc** với `POST` của người đã đăng nhập (`400 idempotency_key_required`, theo bản nháp IETF): `POST` là method duy nhất không idempotent theo RFC 9110 §9.2.2; `PUT` / `DELETE` idempotent sẵn, `PATCH` ở đây đặt giá trị trường và nhận `If-Match`, nên key tuỳ chọn. Kiểm ở lớp permission (sau 401 / 403, trước duyệt của agent — agent gửi lại đúng key khi đã được duyệt), chỉ khi app có kho key; điều kiện chung một hàm với tài liệu (`permission_gate::key_required`: tham số header bắt buộc trong OpenAPI). Chỉ thao tác có `x-permissions` (lớp permission canh); endpoint công khai — kể cả công khai nhận đăng nhập tuỳ chọn, SCIM, OAuth, webhook — giữ key tuỳ chọn. Thao tác tự khai header `Idempotency-Key` thì module tự quyết (checkout trả `428` riêng). MCP không đổi (đặc tả không có key; tool tạo mới dùng `reference` bắt buộc mới được `idempotent`). SDK tự sinh key cho mỗi `POST` và giữ nó khi gửi lại sau làm mới token.
- Lệnh có hậu quả lâu dài (vd thanh toán) chống trùng vĩnh viễn bằng `reference` của client (`autoxide_kernel::reference::submit_once`): cùng nội dung → 200 replay, khác → 422 `reference_reused`, mới → 201.
- `ETag` mạnh = `"<micro giây của updated_at>"`; lệnh sửa nhận `If-Match`, điều kiện nằm ngay trong câu `UPDATE` → 412 `precondition_failed`. Không gửi `If-Match` thì sửa bình thường; `*` không kiểm; ETag yếu không khớp; `If-Match` nhận danh sách. Bản nén mang hậu tố `-gzip` / `-br` trong ETag.

### Máy chủ HTTP
- Request id `x-request-id`: nhận của client nếu ≤ 128 ký tự và chỉ `[A-Za-z0-9-_.:]`, còn lại sinh UUIDv7; luôn trả lại.
- CORS mặc định không cho origin nào (`AUTOXIDE_HTTP_CORS_ORIGINS`). Graceful shutdown chờ tối đa `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`; kết nối im lặng không giữ shutdown.
- Kernel tự phục vụ kết nối bằng `hyper-util` có timer: header HTTP/1 xong trong 30 giây, byte đầu trong 30 giây, ping HTTP/2 mỗi 60 giây — chống slowloris. `TCP_NODELAY` bật trên mọi kết nối.
- `AUTOXIDE_HTTP_MAX_CONNECTIONS` (4096, 0 = không giới hạn): hết chỗ thì chờ trước `accept`, không từ chối; WebSocket được đếm; lúc khởi động cảnh báo nếu không thấp hơn `ulimit -n`.
- Health check ngoài `/api/v1`: `/health/live` không chạm database; `/health/ready` 503 `not_ready` khi database không trả lời trong 2 giây.

### Đồng bộ, tải thẳng, việc chung của kernel
- Đồng bộ khi mất mạng: module khai `sync_resources()`, bảng `<module>_changes` (`sync::changes_migration`) chỉ giữ ID, ghi bằng `SyncLog` cùng transaction. `GET …/changes?cursor=` trả `Page<SyncChange<T>>` mang bản hiện tại; cursor không vượt "bây giờ − 10 giây"; cursor cũ hơn `AUTOXIDE_SYNC_RETENTION_DAYS` → 410 `sync_cursor_expired`. Xung đột → 412 kèm `current` và `ETag`, không tự gộp.
- Lô ghi `POST /api/v1/kernel/sync/batch` (1–100 lệnh, `idempotency_key` bắt buộc) chạy từng lệnh như request REST thật qua đúng handler và service.
- Tải thẳng lên S3: `Storage::presign_upload` (ổ đĩa trả `None`) ký `content-type` + `x-amz-checksum-sha256`; lệnh xác nhận luôn đọc lại cả object, đo cỡ và băm, không tin nơi lưu. Khung chung `autoxide_kernel::upload` (bảng `<module>_uploads`); lượt `pending` quá hạn bị dọn mỗi giờ.

### GraphQL (thiết kế, G7 làm trước 1.0)
- GraphQL có trước 1.0, là lớp thứ hai gọi cùng service như MCP; REST + OpenAPI vẫn là hợp đồng chính và nguồn sinh SDK (chủ dự án).
- Schema chiếu từ OpenAPI lúc chạy bằng `async-graphql` (API `dynamic`, chỉ kernel khai): mỗi operation JSON thành một field (`GET` → `Query`, ghi → `Mutation`), tên giữ `snake_case`; field chạy chính handler REST trong tiến trình nên permission, rate limit, idempotency là của REST. Module không phải khai gì; `Manifest::graphql(…)` tuỳ chọn để khai quan hệ (nạp theo lô ≤ 100).
- Relay connection trên `Page<T>`, chỉ đi tới. Lỗi mang `extensions.code` = `code` REST. Giới hạn độ sâu 10, độ phức tạp 1000, 20 field gốc, thân 64 KiB, không batch (`AUTOXIDE_GRAPHQL_*`); `docs/schema.graphql` sinh bằng `cargo xtask regen`. Không có subscriptions trước 1.0.

## MCP, AI, agent dùng API

### Bề mặt cho agent
- Agent dùng REST (OpenAPI), MCP, `/llms.txt`, `/llms-full.txt`, `/.well-known/api-catalog` (RFC 9727), `docs/arazzo.json`; chưa làm A2A / agent card (xét lại khi Autoxide tự chạy agent nhiều bước hay client chỉ nói A2A).
- `/llms.txt` công khai, sinh lúc dựng router, liệt kê module của bản cài kèm link `/api/v1/openapi/<module>.json` và `/mcp/<module>`; `/llms-full.txt` thêm mọi endpoint và tool (permission, dấu approval).
- Quy trình nhiều bước mô tả bằng Arazzo ở `docs/arazzo.json`; gate `arazzo` giữ khớp `operationId`.
- API key loại `agent` (gắn một người, permission tập con, có hạn, có duyệt) là đường cho agent không dùng OAuth.
- Eval agent thật (G4): việc mẫu là dữ liệu ở `evals/agent/tasks/`, chỉ tính xong khi request kiểm trạng thái máy chủ đúng; bộ khung chạy trong test của `autoxide` (`e2e::agent_eval`, app mới + database mới mỗi việc), mô hình chỉ qua `TextModel` — mỗi lượt một hành động JSON theo schema, không dùng tool-use riêng của nhà cung cấp. Cùng bộ khung chạy trong CI bằng mô hình giả phát lại `script` của việc (cả hai database); bản mô hình thật chạy hằng đêm (`agent-eval.yml`).

### MCP server
- Kernel tự cài MCP (không `rmcp`, vì nó kéo `chrono`) ở `/mcp` và `/mcp/<module>`: không giữ phiên, trả một JSON, phục vụ cả bản `2026-07-28` lẫn bản cũ (`initialize`).
- Xác thực dùng chung `Authenticator` với REST (token, API key, OAuth); `Origin` kiểm theo `AUTOXIDE_HTTP_CORS_ORIGINS`.
- Test MCP dùng `autoxide_testkit::mcp::McpClient`; CI job `mcp-oauth` chạy SDK TypeScript chính thức qua trọn luồng OAuth trên cả hai database.

### Tool, resource, prompt
- Tool tên `<module>.<động_từ>_<danh_từ>`, mô tả tiếng Anh, đầu vào phẳng (`Deserialize + Validate + ToSchema`, không kiểu lồng và không `$ref`, vì client không đọc `$ref`), khai permission hoặc `for_any_signed_in()`.
- `tools/list` gửi `title` (khai `titled`, không khai thì sinh từ tên) và đủ bốn gợi ý, ghi rõ cả `false` vì mặc định của đặc tả là `destructiveHint` / `openWorldHint` = `true`: `read_only`, `destructive`, `idempotent()` (gọi lại cùng đối số không thêm tác dụng; tool chỉ đọc tự là idempotent), `open_world()` (chạm người / hệ thống ngoài: gửi mail, tin nhắn, gọi nhà cung cấp thanh toán, vận chuyển, AI, URL ngoài — gọi mô hình AI tính là open world vì dữ liệu rời máy chủ). `open_world` xét theo tác dụng cuối cùng: lời gọi dẫn tới việc người ngoài nhận tin hay đối tác / hãng bị gọi — trực tiếp, qua job (hoàn cọc khi huỷ lịch, nhắc hẹn) hay qua module khác nghe event (`orders.request_shipment`: hãng được gọi khi phương thức bật `auto_book`, người mua nhận tin "đang giao") — là open world; chỉ đổi dữ liệu trong máy chủ thì không; phân vân thì đánh open world (mặc định của đặc tả). `idempotent` nghĩa là client tự gọi lại được: tool tạo mới chỉ `idempotent` khi khoá chống trùng là bắt buộc trong đầu vào (`reference`, `client_id`); tool chuyển trạng thái là `idempotent` khi gọi lại không làm gì thêm (đã ở đích thì trả bản hiện có, hay báo lỗi mà không đổi gì). Không `idempotent` khi gọi lại vẫn ghi event / đặt lại cột (dời lịch đặt lại nhắc hẹn, sửa luật tự động tăng `version`), hay khi gọi lại sau một lỗi giữa chừng trả "thành công" mà bỏ dở phần còn lại.
- Tool được làm ít hơn REST (vd không có tool xoá form). Tool sửa nhận `version` (= `ETag`) thay `If-Match`.
- `tools/list` chỉ hiện tool người gọi dùng được và thuộc module trong gói của khách; tool khác trả như không tồn tại.
- `tools/list`, `resources/list`, `prompts/list` phân trang bằng `cursor` mờ (tên / URI mục cuối trang, base64url), trang 500 mục: nhiều client (Claude Code, Claude Desktop, Cursor từng có lỗi) chỉ đọc trang đầu, trang lớn giữ đủ tool của bản cài đầy đủ cho họ. Cursor hỏng hay mục đã mất → `-32602`.
- Kết quả cùng envelope REST (`{"data"}` / `{"data","pagination"}`); tool danh sách dùng `PageInput` (gate `mcp-page-count`).
- Chống chèn lệnh qua dữ liệu: kernel đánh dấu, module không khai gì. Chuỗi tự do (`string` không `format` / `enum` / `const` / `pattern`) trong schema kết quả là chữ người dùng có thể đã gõ: kết quả tool thành công mang `_meta` `autoxide/untrusted` (`paths`: JSON Pointer, `*` cho phần tử) và một khối chữ `audience: ["assistant"]` nhắc mô hình đó là dữ liệu; OpenAPI gắn `x-autoxide-untrusted: true` cho thuộc tính. Đánh dấu rộng có chủ đích (thừa vô hại, thiếu thì có hại). Đặc tả MCP `2026-07-28` chưa có trường chuẩn (SEP-1913 / SEP-1561 chưa nhận) nên dùng `_meta` — đổi sang trường chuẩn khi có. Kết quả task (`tasks/get`) đánh dấu theo schema của tool trạng thái; task hỏng đánh dấu `message` (trích lỗi của việc) và trạng thái cuối (`/state/…`) trong thân lỗi; `statusMessage` trích lỗi thì task mang `_meta` trỏ vào nó. Hướng dẫn: `docs/guides/untrusted-content.md`.
- `outputSchema` sinh từ kiểu trả về (`Tool::new` đòi `O: ToSchema`), bọc envelope, kiểu con ở `$defs` (không tham chiếu ra ngoài); testkit kiểm mọi kết quả thành công khớp `outputSchema`; gate `mcp-tool-contract` chặn kết quả JSON tự do (`json!`, danh sách cũ ở `xtask/mcp-contract-allow.txt`, chỉ giảm). `Page<T>` cài `ToSchema` tay (`pagination/page_schema.rs`) để liệt kê cả `T`, vì derive của utoipa bỏ tham số generic; kiểu kết quả generic khác thì viết kiểu cụ thể.
- Lỗi `isError` không có `structuredContent` (đặc tả bắt `structuredContent` khớp `outputSchema`, SDK TypeScript kiểm cả kết quả lỗi): thân lỗi JSON (`code`, `message` đã dịch, `errors`) nằm trong khối `text`.
- Việc chạy lâu (xuất dữ liệu khách, dời khách, migrate placement, nhập sản phẩm) là task MCP (extension `io.modelcontextprotocol/tasks`, chỉ bản `2026-07-28`, chỉ khi client khai): tool khai `runs_in_background(Background)` — tool trạng thái, trường trạng thái, các trạng thái working / completed / cancelled, tool huỷ. Không có bảng task: `taskId` là token mờ không ký (tool đã bắt đầu + đối số của tool trạng thái + giờ tạo + phần ngẫu nhiên; khác đặc tả ở chỗ đọc được nội dung nếu giải base64 — chấp nhận vì mỗi lần dùng đều kiểm quyền lại); `tasks/get` / `tasks/cancel` gọi tool trạng thái / huỷ do chính tool đó khai, như người gọi, qua cùng chốt permission, gói, hạn mức như `tools/call` — id giả chỉ gọi được tool người đó vốn gọi được. Việc kết thúc không có kết quả (hỏng, bị bỏ) là task `completed` với kết quả lỗi `background_failed`; `failed` chỉ cho lỗi máy chủ khi đọc trạng thái; kết quả đã mất (`expired`) hay không đọc được nữa → `-32602`; lỗi tạm thời (giới hạn tốc độ, hạn mức, khách chỉ đọc / tạm dừng, module rời gói) giữ `working` kèm lý do; bước lỗi đang được job thử lại cũng giữ `working`, lỗi nằm trong `statusMessage`; "không tìm thấy" trong 60 giây đầu (bản sao đọc chưa kịp) là `working`, trừ khi giờ tạo trong id ở tương lai; client chưa khai extension → `-32021`; `tasks/cancel` luôn ack khi task có thật. Không có `notifications/progress` qua SSE (endpoint luôn trả một JSON): đặc tả `2026-07-28` để tiến độ là tuỳ chọn (MAY) và chỉ đi trên luồng SSE của chính request đang chạy, mà việc chạy lâu ở đây trả task ngay — không còn request nào mở để gửi tiến độ; giữ POST mở hàng phút là đúng thứ extension tasks tránh (proxy cắt kết nối, client mất khi khởi động lại). Tiến độ nằm ở `statusMessage` của `tasks/get`; tool đồng bộ đều ngắn. Xét lại khi có tool đồng bộ chạy lâu, hay khi cần `notifications/tasks` qua `subscriptions/listen`. Huỷ request HTTP đang chạy = client đóng kết nối.
- Việc nền có hạn lưu kết quả khai `Background::kept_for` → `ttlMs` của task (lượt xuất: `AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS`, tính từ lúc xong nên là cận dưới); không khai thì `null`. Việc mà job có thể bỏ cuộc khi trạng thái vẫn là "đang làm" khai `failed_when(<cờ>)` (dời khách: `gave_up`, đặt ở lượt thử cuối của job, xoá khi dời lại) để task thất bại thay vì `working` mãi. Tool trạng thái / huỷ của việc nền không được khai deprecated khi tool bắt đầu chưa deprecated (khởi động báo lỗi): task gọi chúng thay client nên client không thấy cảnh báo, tới hạn bỏ thì task hỏng — người viết module trỏ `Background` sang tool dùng thay trước.
- Huỷ lượt xuất dữ liệu khách: chỉ người đã xin hay nhân sự nền tảng (`kernel.tenants.operate` ở khách nền tảng hay đã vào khách — không phải "có permission đó": quản trị của khách có mọi permission), để quản trị của khách không dừng được lượt nhân sự nền tảng xin theo yêu cầu pháp lý hay lượt hệ thống xin khi huỷ thuê bao; không cần người duyệt khi agent gọi (không mất dữ liệu, xin lại được). Lượt đang chạy tự dừng trong vài giây và xoá file dở; bước dọn xoá file còn sót của lượt đã huỷ sau một giờ. Đổi trạng thái (database điều khiển) và event `kernel.tenant_export_cancelled` (database của khách) là hai transaction: event có id cố định dựng từ id lượt xuất + lúc huỷ, ghi "có rồi thì thôi" (`Outbox::record_once`), nên huỷ lại trong một ngày ghi bù event bị mất mà huỷ đồng thời / huỷ lại không sinh bản trùng. Event `kernel.tenant_export_requested` cũng id cố định (tên event + id lượt + lúc xin) và `record_once`; payload job mang người xin đầy đủ (người, API key, đường vào, loại), và job ghi event trước khi ghi file mỗi lần chạy — lần xin ghi lỗi thì job ghi bù đúng người; job không ghi được tới lượt thử cuối, hay lượt chờ quá 6 ngày mới chạy (event đã giao bị xoá sau 7 ngày, id cố định không còn chặn được bản trùng), thì lượt thành `failed`, không có file nào ra mà thiếu event. Chấp nhận: job xếp bởi bản trước (payload không có người xin) không kiểm event — bản đó đã ghi event lúc xin. Lượt xuất lỗi giữ `running` + `error` để job thử lại (3 lượt), lượt cuối mới `failed`.
- Hỏi lại người dùng (elicitation, chỉ dạng form, chỉ bản `2026-07-28`, chỉ khi client khai `elicitation`): tool khai `asks_for(&[trường], câu hỏi)`; thiếu trường thì trả `input_required` với form `elicitation/create` cho đúng các trường thiếu, lần gọi lại mang `inputResponses` thì điền vào đối số rồi kiểm như mọi đối số. Trước khi hỏi, kiểm các chốt như lúc chạy (permission, step-up, gói, khách chỉ đọc, cần người duyệt) để không ai điền form vô ích. Khởi động báo lỗi nếu trường hỏi trông như bí mật (từ `password`, `secret`, `token`, `card`, `pin`… trong tên, hay `format: password`). Không `requestState` (lần gọi lại gửi lại đối số gốc, câu trả lời chỉ điền trường đã hỏi — không trao thêm quyền gì). Chỉ trường phẳng (chữ, số, có/không, lựa chọn); không bao giờ hỏi mật khẩu, key, thanh toán (đặc tả cấm ở dạng form). Không dạng `url`, không sampling / roots.
- Resource (`autoxide://<module>/<path>`) và prompt (`<module>.<tên>`, hiện khi dùng được mọi tool trong `uses`) khai qua `Module`; không có / không được dùng trả cùng một lỗi `invalid_params`. Đối số prompt là dữ liệu (`PromptArguments::fenced`).
- `docs/mcp-tools.json` (`autoxide mcp-manifest`) là hợp đồng tool, test giữ khớp, `api-diff` so với tag trước. Từ 1.0 tool bỏ dần khai `Deprecation::tool`.

### Duyệt lệnh rủi ro khi agent gọi
- Mọi `DELETE`, lệnh ghi có đuôi là động từ chạm tiền / không hoàn tác, lệnh trong `RISKY_OPERATIONS` và mọi lệnh cấp quyền mang `x-approval: "agent"`: agent nhận 202 `approval_required`, người có permission duyệt (`/api/v1/kernel/approvals`), agent gửi lại đúng request kèm `Autoxide-Approval` + cùng `Idempotency-Key`; duyệt dùng một lần, hạn 24 giờ, gắn đúng credential. Như nhau REST và MCP; tool `destructive` hay cùng việc với endpoint có duyệt khai `requires_approval_for_agent`.
- Gate `api-approval` / `mcp-approval`; ngoại lệ ở `xtask/approval-allow.txt` kèm lý do, chỉ cho thu hồi quyền, dữ liệu nhỏ của chính người gọi, trạng thái an toàn.
- Lệnh không cần permission do chính chủ agent duyệt; agent không tự duyệt. Bulk xoá / hoàn tiền và hoàn tiền đơn qua đường chuyển trạng thái từ chối agent.
- Người duyệt phải với tới ít nhất bằng agent lúc xin: yêu cầu duyệt giữ bản chụp phạm vi của agent cho các permission của lệnh (`requester`, `PrincipalSnapshot`); người duyệt cần giữ một permission trong đó ở mọi grant của agent (đo bằng `Principal::bounded_by`, permission không `scoped` coi như cả khách) — thiếu → 403 `kernel.approval_out_of_scope`. Yêu cầu ghi trước khi có cột giữ luật cũ (có permission ở đâu đó). Danh sách vẫn hiện yêu cầu cho người có permission ở đâu đó; chỉ lúc quyết mới kiểm phạm vi.
- `approve` thuộc `RISKY` của gate `api-approval`: bước duyệt nghiệp vụ (duyệt đổi giá hàng loạt, duyệt tham gia khuyến mãi) mang `x-approval`; bước duyệt vốn chỉ người trong phiên đăng nhập làm được (API key, KYC, consent OAuth, bước rủi ro của tự động hoá, chính yêu cầu duyệt) ghi ở `xtask/approval-allow.txt`. Gate `mcp-approval` còn bắt tool cùng việc với endpoint có `x-approval` theo quy ước tên (`operationId` `<module>_<tên>` ↔ tool `<module>.<tên>`).

### Tầng AI
- AI mặc định tắt; người cài tự chọn nhà cung cấp và key; hai adapter `anthropic` (gốc) và `openai` (Chat Completions, đổi base URL cho Gemini, Ollama…); không thêm thư viện (chủ dự án).
- Ngoài `TextModel` / `Embedder` còn `ImageModel`; kết quả JSON theo schema được kiểm lại trong Rust.
- Ngoại lệ duy nhất của "AI không tự đăng" là trả lời tự động của `support` (chủ dự án).
- Lỗi 400 / 413 / 422 của nhà cung cấp AI thành `ai.request_rejected` (503), không retry; không ghi thông báo 401 / 403 của nhà cung cấp vào log.
- Hạn mức `AUTOXIDE_AI_DAILY_TOKEN_LIMIT` tính mỗi khách mỗi ngày; khách đặt khoá / mô hình riêng (`ai.connection.text.*`) nhưng cùng nhà cung cấp của máy chủ. Embedding chưa theo khách.
- Biến cấu hình AI đặt ở module đọc nó (vd `AUTOXIDE_MEDIA_AI_SEND_PRIVATE`).
- Nhãn: `ai_generated` (AI viết cả bài), `ai_assisted` / `alt_ai_assisted` (người viết từ gợi ý, bên gọi khai; bỏ nhãn cần `content.publish`), `ai_reviewed` (API key không đặt được).
- Ảnh AI chỉ cho banner / minh hoạ, gắn nhãn; không bao giờ làm ảnh sản phẩm, người thật, thương hiệu người khác (chủ dự án).
- Dịch tách bài thành mẩu có thẻ giữ chỗ; mô hình không thấy link, ID ảnh, cấu trúc.
- Tìm theo ý nghĩa: vector trong bảng thường, duyệt hết trong Rust, gộp với tìm chữ bằng RRF; không `pgvector` / `sqlite-vec` (Luật số một, cấm `unsafe`). Tìm công khai có ngân sách embedding mỗi phút, hết thì chỉ tìm chữ.
- Lời thường thành bộ lọc: `POST /api/v1/kernel/filters/parse`, mô hình chỉ đề xuất, kernel kiểm từng tham số, không chạy truy vấn.

### AI tạo trang, chiến dịch, tự động hoá
- Trang là cây khối JSON trong `content`; AI chỉ ghép khối đã đăng ký, không sinh code, không deploy (chủ dự án). Mỗi yêu cầu là một lượt chạy bằng job, kết quả qua đúng bộ kiểm bố cục của người, sai 2 lần thì dừng, ghi vào nháp bằng quyền đã chụp; nháp đã đổi → `content.ai_conflict`.
- Bộ nháp chiến dịch gọi `promotions` / `newsletter` qua tool (`AutomationDirectory::call`); mọi số trong chữ phải có trong dữ liệu chương trình; hạn mức `content.ai_page_generations` theo gói.
- A/B trang chia cố định theo người xem, không cookie, không thử giá (chủ dự án). Khối mã tự viết `off` (mặc định) / `sandboxed` / `unrestricted` (cần cả cờ máy chủ lẫn chủ cửa hàng, cấm ở trang thanh toán); AI không sửa khối này (chủ dự án).
- `automations`: hành động chỉ là tool, chạy với quyền hiện tại của `run_as`; luật do agent tạo chờ người bật; bước rủi ro chờ duyệt mỗi lần chạy; chống vòng lặp (sâu tối đa 3, trần lần chạy mỗi giờ); mỗi bước mang `Idempotency-Key`. Luật ở nút con chỉ nhận event trong nhánh mình; event không rõ nhánh coi như ngoài nhánh.

### Trả lời tự động của hỗ trợ (chủ dự án)
- Câu đơn giản đã biết chính xác thì tự gửi; câu phức tạp chỉ soạn nháp. Chữ gửi tự động chỉ từ câu mẫu đã duyệt hay mẫu i18n của `FactSource` (khi người hỏi chứng minh là chủ dữ liệu); mô hình chỉ phân loại.
- Luật Rust quyết: tin cậy ≥ ngưỡng (mặc định 90%), không cờ rủi ro, không quá số lần liên tiếp; không bao giờ cho khiếu nại, hoàn tiền / huỷ, thanh toán, dữ liệu cá nhân, pháp lý. Tắt mặc định, tin gắn nhãn tự động, có nút gặp người; một bộ `AutoResponder` dùng chung cho `conversations`.

## Xác thực, phân quyền, bảo mật

### Tài khoản và mật khẩu
- Tài khoản nằm trong module `auth` (bảng `auth_…`, đăng ký đầu tiên); kernel không giữ người dùng. Module khác đọc qua `autoxide_auth::api::Users` / `Accounts`.
- Email chuẩn hoá (trim, chữ thường) trước khi lưu; unique `(tenant_id, realm, email)`, index một phần `WHERE email <> ''`. Một luật email cho cả repo: `autoxide_kernel::email::is_valid` (cả `#[validate(email)]` và `auth`): ≤ 254 byte, local 1–64 byte, tên miền có dấu chấm, không địa chỉ IP; ngoài ASCII chỉ chữ / số trước `@`; chặn ký tự vô hình (Cf, Default_Ignorable), private use, ký tự giả `@` / `.`; tên miền Unicode phải ở dạng chuẩn IDNA (UTS 46). Chữ trông giống Latin (Cyrillic) vẫn hợp lệ.
- Mật khẩu hash Argon2id (`argon2`), tham số OWASP 19 MiB / 2 lượt / 1 luồng, chạy `spawn_blocking`, số hash đồng thời ≤ số nhân CPU; hash tham số cũ thì hash lại khi đăng nhập đúng.
- Tạo tài khoản: quản trị viên tạo (`auth.users.manage`); tự đăng ký là tuỳ chọn, mặc định tắt (chủ dự án). `AUTOXIDE_AUTH_SELF_REGISTRATION` là mặc định của máy chủ, khách tự đặt `auth.staff_registration`; tài khoản tự đăng ký không có role. `POST /auth/registrations` luôn 202 như nhau dù email đã có (đã có thì gửi chủ email thư báo, ≤ 1 thư / 60 s), hash mật khẩu ở cả hai nhánh.
- Mật khẩu theo NIST SP 800-63B-4: 15–128 code point, không luật ghép ký tự, không bắt đổi định kỳ; chặn danh sách mật khẩu phổ biến / đã lộ nhúng binary (`modules/auth/data/common-passwords.txt`, SecLists xato 10M, MIT — thông báo bản quyền trong `THIRD-PARTY-LICENSES`), so không phân biệt hoa thường cả chuỗi (và bản trim), chặn chuỗi một ký tự lặp; lỗi 422 ô `common_password`. Đổi `MIN_LENGTH` thì dựng lại danh sách theo cùng cách. Không bao giờ ghi mật khẩu vào log / lỗi.
- Có email trong core: gửi SMTP qua job queue, đặt lại mật khẩu, xác minh email (chủ dự án). Không có endpoint đặt mật khẩu bằng access token (tự đặt qua thư).
- Không lộ email đã đăng ký: email lạ và mật khẩu sai cùng `auth.invalid_credentials` sau cùng một lần Argon2 (hash giả); `auth.user_disabled` chỉ báo sau khi mật khẩu đúng. `/password-reset`, `/login/link`, `/phone/codes` chỉ xếp job / trả lời như nhau dù tài khoản có hay không.
- Quản trị khoá thay vì xoá: khoá thì refresh token thu hồi cùng transaction, access token bị từ chối ở request kế. Xoá tài khoản là xoá hẳn (`DELETE /me` kèm mật khẩu, `DELETE /users/{id}`): module khác nhận `auth.user_deleted` (hằng `privacy::USER_DELETED`, chỉ id) và tự xoá phần mình; audit bỏ before / after / details của subject đó.
- Không khoá / xoá / gỡ admin khỏi quản trị viên cuối cùng còn hoạt động (`auth.last_admin`); `count_active_admins` khoá các role toàn quyền trước khi đếm; người giữ role có `denies` không tính là admin. Thứ tự khoá: dòng người dùng trước, role toàn quyền sau (tránh deadlock Postgres); gán role cũng khoá dòng người dùng trước.
- Xuất dữ liệu cá nhân: `GET /me/export` gom từ mọi module qua trait `privacy::PersonalData`; không xuất secret.
- Tự đổi mật khẩu `POST /me/password` cần mật khẩu hiện tại, chỉ trong phiên (không API key); sai thì `auth.wrong_password` và tính vào throttling theo `account:<id>`; xong thì mọi phiên khác kết thúc, trả cặp token phiên mới; `revoke_other_credentials: true` gỡ thêm API key, passkey, liên kết OIDC, token đặt lại. Quản trị viên chỉ đặt mật khẩu đầu cho tài khoản chưa có (`UPDATE … WHERE password_hash IS NULL`, 409 `auth.password_already_set`).
- Ghi mật khẩu (đổi / đặt lại / đặt đầu) trong CÙNG transaction: thu hồi phiên, xoá lượt chờ MFA, nghi thức passkey dở, token đổi email đang chờ. Đặt lại qua email gỡ cả passkey, API key, liên kết OIDC. Xác nhận email mới thu hồi token đặt lại gửi tới địa chỉ cũ.
- Đặt lại mật khẩu: `POST /auth/password-reset` luôn 202; token hạn 30 phút, ≤ 1 mail / 60 giây; xác nhận kiểm luật mật khẩu trước, đốt token bằng `UPDATE … WHERE used_at IS NULL`; link qua `AUTOXIDE_AUTH_PASSWORD_RESET_URL` (`{token}`).
- Xác minh email (`email_verified_at`, token 24 giờ) không chặn đăng nhập. Đổi email cần mật khẩu hiện tại, mail tới địa chỉ mới, chỉ đổi khi xác nhận (trùng → 409 `auth.email_taken`).
- Cấp credential mới kiểm lại điều vừa chứng minh trong transaction cấp (`session::lock_grant`: `UPDATE auth_user … WHERE disabled_at IS NULL [AND password_hash = <hash vừa kiểm>]`, 0 dòng thì không cấp).
- Đổi email xong xếp job báo địa chỉ cũ (cùng transaction), mail che bớt địa chỉ mới, kèm token `email_change_report` sống 7 ngày (`AUTOXIDE_AUTH_EMAIL_CHANGE_REPORT_URL`). `POST /auth/email-change/report` trả email về địa chỉ cũ (nếu còn trống), bỏ mật khẩu, thu hồi phiên / API key / passkey / TOTP / token chờ, rồi gửi mail đặt lại mật khẩu tới đó; token sai mọi kiểu cùng 400 `auth.invalid_email_change_report_token`.
- Chính sách đăng nhập theo khách (cài đặt cây ở nút gốc, đọc qua `TenantPolicy`, chỉ siết hơn máy chủ; đọc lỗi thì thao tác lỗi): `auth.password_min_length` (15–128, lấy lớn hơn; kiểm trước khi tiêu token đặt lại), `auth.session_days` (1–365, lấy ngắn hơn `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS`), `auth.totp_issuer`, `auth.staff_registration`.
- Ngôn ngữ (`en`, `vi`) và múi giờ IANA ưa thích ở `auth_user`, sửa qua `PATCH /auth/me`; mail của job dùng ngôn ngữ ưa thích. Phiên lưu `country` từ header proxy tin cậy, không lưu IP, không GeoIP.
- Hai lớp danh tính `auth_user.realm` = `staff` | `customer`: cùng email là hai tài khoản; mọi tra theo email lọc realm. Người mua không có permission (`Principal::customer`), không gán role được, quản lý qua `/customers` (`auth.customers.read` / `.manage`). Đăng ký người mua theo cài đặt cây `auth.customer_registration` (mặc định `true`). Tài khoản theo từng khách, không có bảng tài khoản toàn nền tảng.
- Người mua đăng nhập / tạo tài khoản bằng số điện thoại + mã SMS (`POST /auth/phone/codes` 202 như nhau, `POST /auth/phone/login` 200/201); tài khoản chỉ có số giữ `email = ""`; `auth` chỉ lưu `phone_key` = HMAC số theo khách, unique `(tenant_id, realm, phone_key)`; mã SMS do `compliance` cắm vào qua `PhoneCodes`; không có bên gửi SMS thì 503. Nhân sự vẫn cần email.
- CLI chạy với quyền người vận hành, nhận `--tenant <slug>`: `autoxide user create [--admin] [--password-stdin]` (không nhận mật khẩu qua tham số; không có thì sinh 24 ký tự in một lần), `user reset-mfa`, `user remove-passkeys`, `user invite`. Từ chối chạy khi còn migration chưa áp.

### Token và phiên
- Access token: JWT HS256 tự viết (`hmac` / `sha2` / `base64`, không `jsonwebtoken`), claim `iss`, `sub`, `iat`, `exp`, `tid`, `auth_time`, `sid`; sống 15 phút (`AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`); chỉ nhận `alg = HS256`. Khoá `AUTOXIDE_AUTH_TOKEN_SECRET` ≥ 32 ký tự; khoá riêng mỗi khách = HMAC-SHA256(secret, `"auth.access_token\0tenant\0<id>"`), `tid` chỉ dùng chọn khoá.
- Xoay khoá ký không đăng xuất ai: khoá cũ vào `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` (phẩy, mỗi khoá ≥ 32), so hằng thời gian, bỏ sau một vòng sống access token; khoá bị lộ thì không đưa vào `_PREVIOUS`.
- Quyền không nằm trong token: mỗi request đã đăng nhập nạp người dùng + role + permission + "phiên còn sống" bằng MỘT câu; đổi role, khoá tài khoản, đăng xuất có hiệu lực ở request kế. Phiên đã kết thúc → 401 `auth.session_ended`. `GET /me` tổng 3 câu (chủ dự án).
- Refresh token 32 byte ngẫu nhiên, sống 30 ngày (`AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS`), chỉ lưu SHA-256; xoay vòng theo họ (family = phiên); gửi lại token đã dùng → thu hồi cả họ, `auth.refresh_token_reused` (không thời gian ân hạn). Đánh dấu dùng bằng `UPDATE … WHERE used_at IS NULL`; refresh khoá dòng người dùng trước (`WHERE disabled_at IS NULL`). Giữ token đã dùng tới hết hạn để phát hiện dùng lại; dọn theo lô 1000 dòng.
- Phiên = một họ refresh token: `GET /me/sessions`, `DELETE /me/sessions/{id}`, `DELETE /me/sessions?keep=…`, quản trị `DELETE /users/{id}/sessions`. Đăng xuất gọi lại vẫn 204.
- Lỗi 401 kèm `WWW-Authenticate: Bearer`. Mọi response của `auth` mang `Cache-Control: no-store`.
- Token một lần dùng chung `OneTimeTokens` (bảng `<module>_tokens`, 32 byte, chỉ lưu SHA-256, `consume` một câu `UPDATE` có điều kiện, `peek` để kiểm trước khi tiêu), phát cùng transaction với thay đổi; xoá tài khoản gọi `forget` cùng transaction. Token trong link mail của khách không mặc định dạng `t<UUID khách>.<ngẫu nhiên>` (`tenancy::link_token`, `resolve_link_token`); sai hay khách khoá trả như token sai.
- Endpoint đổi token (`/login/mfa`, `/refresh`, `/logout`, xác nhận mail…) nhận `OptionalTenant`: lỗi xác thực của header `Authorization` cũ bị bỏ qua; request nêu khách khác khách của token thì coi như token sai.
- Bộ xác thực chọn khách từ credential; khách không có → 401 như credential sai; khách tạm khoá → 403 `tenant_suspended`, bảo trì → 503 `tenant_maintenance` + `Retry-After`.

### MFA, passkey, xác nhận lại
- TOTP bằng `totp-rs` (SHA-1, 6 số, bước 30 s, lệch ±1 bước, secret 160 bit); trả secret base32 + `otpauth://` (core không vẽ QR); issuer `AUTOXIDE_AUTH_TOTP_ISSUER` (khách ghi đè bằng `auth.totp_issuer`). Mỗi mã dùng một lần (`last_used_step` tăng bằng `UPDATE` có điều kiện). Secret lưu mã hoá bằng `Sealer` (mục đích `auth.totp_secret`).
- Bật TOTP, thêm passkey, tạo API key, đổi email, xoá tài khoản cần đúng MỘT trong `current_password` / `reauth_token`; cài đặt MFA và passkey chỉ trong phiên, API key không làm được (`auth.session_required`).
- Recovery code: 10 mã khi xác nhận TOTP, trả một lần, 80 bit dạng `abcd-efgh-ijkl-mnop` (base32 thường, nhận hoa / thiếu `-`), lưu SHA-256, dùng một lần. Sinh lại cần mã TOTP; tắt MFA xoá mã còn lại.
- Đăng nhập hai bước: `/login` với tài khoản có TOTP trả 202 `{mfa_token, expires_in, methods}`; `POST /login/mfa` với mã TOTP / recovery code. `mfa_token` 32 byte, lưu SHA-256, sống 5 phút, dùng một lần, sai tối đa 5 lần; mỗi mã sai tính vào throttling.
- Quản trị viên (`auth.users.manage`) xoá MFA người mất thiết bị (`DELETE /users/{id}/mfa`); `auth.passkeys.manage` (destructive) xem / gỡ passkey người khác; cả hai không đổi mật khẩu, không đăng xuất, event ghi `by_administrator`. Không có tool MCP cho khôi phục tài khoản.
- Passkey (chủ dự án mở): `webauthn_rp` (W3C WebAuthn L3, không OpenSSL). Nghi thức lưu database, hạn 5 phút, dùng một lần; user handle 64 byte; tối đa 20 passkey mỗi người; đăng nhập discoverable, UV bắt buộc nên không hỏi TOTP; mọi lỗi cùng `auth.passkey_sign_in_failed`. Bật bằng `AUTOXIDE_AUTH_PASSKEY_RP_ID` / `_ORIGINS` (`http://` chỉ localhost).
- Passkey theo khách: `auth.passkey_rp_id` (loại `TenantSetting::own_domain`) phải là tên miền khách đang xác minh, kiểm lúc đặt (422 `kernel.domain_not_verified`) và MỖI lần dùng; không còn hợp lệ thì về cấu hình máy chủ, `GET /kernel/settings` báo `kernel.domain_unverified`; IP bị từ chối. Vì tên miền chuyển khách thì passkey không được dùng cho khách cũ.
- Role bắt buộc MFA (`auth_role.requires_mfa`): tài khoản chưa có TOTP / passkey thì permission của role bị bỏ khỏi `Principal` (vẫn đăng nhập để bật MFA), `GET /me` trả `mfa_required`. Tài khoản giữ role đó mà yếu tố hai duy nhất là passkey thì mọi cách đăng nhập không qua yếu tố hai (mật khẩu, link, OIDC) trả 403 `auth.passkey_required`. Uỷ quyền / quyền hỗ trợ áp cùng luật.
- Xác nhận lại: `POST /auth/me/reauth` bằng mật khẩu, TOTP, passkey, link mail hay `phone_code` → `reauth_token` dùng một lần (`AUTOXIDE_AUTH_REAUTH_MINUTES`, 10, 1–60), không đổi được lấy token mới; đồng thời ghi `authenticated_at` cho đúng phiên gọi (`sid`) và trả access token mới (trừ cách link mail).
- Step-up ("sudo mode"): permission `risk` `destructive` hay `money` chỉ dùng được khi lần xác thực của phiên còn trong `AUTOXIDE_AUTH_STEP_UP_MINUTES` (15, 1–120); không thì 401 `step_up_required` + `WWW-Authenticate: Bearer error="insufficient_user_authentication", max_age=…` (RFC 9470). `sensitive_data` không đòi. Kiểm ở `require` / `check` / `scope_condition` và `Tool::authorize`; API key, job không bị đòi. Bật mặc định; khách tắt bằng `auth.step_up = false`. `Principal::require_any(&[…])` chỉ đòi step-up khi mọi permission đang có trong danh sách đều cần.
- Đăng nhập bằng link qua email: tắt mặc định (`AUTOXIDE_AUTH_LOGIN_LINK`, tắt → 404 `auth.login_link_disabled`); request chỉ xếp job; token sống `AUTOXIDE_AUTH_LOGIN_LINK_MINUTES` (5–60, 15), 60 s giãn cách mỗi tài khoản; `bind_device` gắn `device_secret` (sai thì token vẫn bị tiêu); vẫn hỏi TOTP. Dùng link trên tài khoản chưa xác minh email: xác minh email, xoá mật khẩu, thu hồi phiên, passkey, API key, TOTP, liên kết OIDC (chống pre-hijacking).
- Mời người dùng: `auth_invitation` (role dạng mảng JSON, hạn `AUTOXIDE_AUTH_INVITATION_DAYS` 1–30, 7), token ở `auth_tokens`; người mời cần `auth.invitations.manage` phủ nút và qua `grant_problems`. Lúc nhận, quyền HIỆN TẠI của người mời được kiểm lại (không còn → `auth.invitation_invalid`, `reason = inviter_not_allowed`; lời mời từ CLI không kiểm). Email chưa có tài khoản → tạo (email đã xác minh); đã có → phải đăng nhập đúng tài khoản đó.

### Role, permission, phạm vi
- Phân quyền là RBAC theo cây tổ chức có độ sâu + chia sẻ bản ghi + deny thắng allow + điều kiện ngữ cảnh; luật là dữ liệu có kiểu do module khai, không ngôn ngữ chính sách tự do, không thư viện chính sách ngoài (chủ dự án).
- Tên permission `<module>.<việc>` (chữ thường, số, `_`); sai / trùng / thiếu mô tả là lỗi khởi động; gom thành `PermissionCatalog`. Thiếu → 403 `permission_denied` kèm `reason` (`missing`, `denied_by_role`, `outside_guardrail`). Không ký tự đại diện, không role kế thừa. `Permission` có `risk` (`read`, `write`, `sensitive_data`, `destructive`, `money`).
- Luật quyền trên bản ghi viết MỘT lần trong `Reach`: `scope_condition` (SQL cho danh sách) và `check` / `require_at` (từng bản ghi) đều sinh từ nó; test ngẫu nhiên đòi hai đường khớp nhau trên cả hai database. Cache quyền theo `access_version` chỉ làm khi đo thấy câu nạp quyền đáng kể.
- Role lưu ở `auth` (`auth_role`, `auth_role_permission` với `scope` và `effect` allow / deny, `auth_user_role`). Role `admin` dựng sẵn mỗi khách (`all_permissions`, gồm permission module thêm sau), chỉ gán ở nút gốc, chỉ sửa được `requires_mfa`, không nhận `denies`.
- Role cấm permission (`denies`): deny thắng allow, kể cả `admin` (`Principal::without`); một role không vừa cấp vừa cấm cùng permission (422). Thứ tự quyết định: rào → deny → allow → từ chối.
- Membership = (người, nút, role), unique `(tenant_id, user_id, org_id, role_id)`; role cấp permission kèm độ sâu `tenant` / `subtree` / `unit` / `own` (permission không `scoped` chỉ ở `tenant`, sai → lỗi ô `scope_not_supported` trong 422). API: `/users/{id}/memberships`, `/memberships`, `/me/memberships`.
- "Chỉ cấp cái mình có", một hàm `grant_problems` cho membership, sửa role, lời mời, luật nhóm SCIM, role mặc định OIDC, `PUT /users/{id}/roles`, kể cả cho chính mình (chủ dự án): người gán phải làm việc ở nút đó và có từng permission của role với grant bao được độ sâu đó (`tenant` bao mọi thứ; `subtree` ở nút / tổ tiên bao `subtree`/`unit`/`own`; `unit` đúng nút bao `unit`/`own`; `own` chỉ bao `own`). API key gắn nút không cấp được grant `tenant` hay ngoài rào; `admin` chỉ người toàn quyền không bị rào cấp được. Vượt quyền → 403 `auth.role_beyond_you` (ô `more_than_you_have`) ở mọi đường; lỗi đầu vào khác vẫn 422 và báo trước; một chỗ quyết `role::refuse_grants`; CLI dùng `grant_admin`.
- Sửa role (`PUT /roles/{id}`) so ở nút gốc: không thêm permission, nới độ sâu hay bỏ cấm vượt quyền mình; không bỏ / thu hẹp permission mà mình không bao được grant cũ; không thêm cấm permission mình không có ở độ sâu `tenant` không rào → 403 `auth.permission_beyond_you`. Nới `requires_mfa` đòi trao được role; siết thì không. Tạo role mới với permission mình không có vẫn được (gán thì qua luật cấp).
- Gỡ role / xoá role / bỏ membership = bỏ cả lệnh cấm: người làm phải trao được role VÀ có mọi permission role cấm ở độ sâu `tenant` không rào (`lifts_ban`), trừ permission nằm ngoài rào của khách.
- Không tác động lên người quyền cao hơn (gỡ MFA, passkey, khoá, đổi email, xoá, nhận về, thu hồi key, đặt mật khẩu đầu): `require_covers` so từng grant (nút, độ sâu) của người đích bằng `actor_covers`; người đích toàn quyền thì người làm phải toàn quyền không rào; lỗi `auth.target_has_more_permissions`.
- Giải thích quyền: `POST /me/can` kiểm theo thứ tự module → tính năng gói → hạn mức → permission, lý do `feature_not_in_plan` / `quota_exceeded` kèm `upgrade_to`. "Đang dùng ở đâu": `GET /kernel/records/{kind}/{id}/usages`, module khai `ReferenceSource`, chỉ gọi nguồn mà người gọi có `<module>.read`.
- Rào quyền tối đa cho khách con (`PUT /auth/guardrails/{tenant_id}`, `auth.guardrails.manage`, destructive, chỉ từ tài khoản của chính khách đặt, không qua uỷ quyền / hỗ trợ): quyền thật = quyền theo role ∩ mọi rào trên đường từ gốc (`Principal::within`), áp cho mọi role kể cả `admin` và người vào từ khách khác. Lưu `auth_tenant_guardrails` ở database nền tảng; cache 30 s theo khách, xoá ngay trên máy đổi. Tách khách: khách mới nhận bản sao rào TRƯỚC khi mở (lỗi thì không mở); gộp: theo rào khách nhận; khách bị xoá thì xoá rào liên quan.
- Chia sẻ bản ghi (bước 54): quan hệ MỘT bước bản ghi → người / role / nút (đúng nút đó, không gồm nút con) / API key, lưu
  `kernel_shares` (cấp khách, `expires_at` NULL = tới khi thu hồi). Module khai `ShareKind` (quan hệ → permission, permission
  quản lý) qua `StartContext::shareable` cùng `ShareTarget`; kiểm bằng `Principal::check_on` / `require_on` / `scope_on` —
  một mô tả luật cho danh sách (câu con có index `kernel_shares_subject_idx`) và từng bản ghi. Chia sẻ chỉ mở rộng **bản ghi
  nào** một permission với tới, không bao giờ thêm permission (người nhận vẫn phải có permission đó ở đâu đó, như Salesforce
  profile + sharing): giữ nguyên deny, rào khách, 403 `permission_denied`, và gate độ phủ quyền; rào nút của API key vẫn áp
  lên bản ghi được chia. Chỉ người tự với tới bản ghi bằng PHẠM VI của mình (không nhờ chia sẻ) mới quản lý chia sẻ của
  nó: cần permission quản lý của loại VÀ mọi permission của quan hệ trên chính bản ghi (`kernel.share_escalation`); người
  được chia (kể cả `editor`, kể cả có hạn) không chia tiếp, không tự gia hạn, không thu hồi chia sẻ người khác — chia có
  hạn không thành vô hạn được. Chia sẻ có thể sống lâu hơn quyền tạm của người chia (role kích hoạt có hạn, quyền hỗ
  trợ): chấp nhận, thu hồi bằng tay. Chủ thể `org` khớp người có grant ở đúng nút đó. `editor` của `notes` gồm
  `notes.write` nên xoá được ghi chú. Lệnh chia (`POST /kernel/shares`, tool `share_record`) khi AI agent gọi chờ người
  duyệt; thu hồi thì không. Chia cho API key chỉ qua lúc tạo key (`records`). Event `kernel.share_granted` /
  `kernel.share_revoked` cho audit. Xoá bản ghi / key / role / tài khoản thì xoá chia sẻ của nó (`Shares::forget_object`
  / `forget_subject`, cùng transaction). Tách / gộp khách: `kernel_shares` ở lại khách nguồn (bản ghi dời đi mất chia sẻ).
- `Principal::in_tenant` dời grant ở gốc khách cũ sang gốc khách mới; `require_at_root` chỉ nhận gốc của chính khách và gốc khách nhà của nhân sự nền tảng.
- Đặt / bỏ cài đặt cấp khách (`PUT` / `DELETE /kernel/settings/{name}`, tool tương ứng) cần `kernel.settings.manage` qua grant ở nút gốc, không rào; không thì 403 `org_out_of_scope`. Event `kernel.setting_changed` không mang giá trị.

### API key
- Dạng `axk1_<UUID khách 32 hex>_<ngẫu nhiên>`, gửi như Bearer, chỉ lưu băm; `prefix` hiển thị `axk1_` + 8 ký tự ngẫu nhiên. Quyền = permission của key ∩ quyền hiện tại của chủ, giữ nút / độ sâu của chủ, cộng hàng rào ở nút của key (`Principal::only`); không có key "mọi quyền". `/auth/api-keys` chỉ key của mình; quản trị mọi key ở `/auth/all-api-keys` (`auth.api_keys.manage`).
- Mọi key có hạn: trần `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` (365, 1–3650); không nêu `expires_at` thì nhận đúng trần, xa hơn → 422 `too_far`. `allowed_ips` tối đa 50 địa chỉ / CIDR, kernel kiểm ngay sau xác thực cho mọi REST và MCP (`Principal::admits`): ngoài dải hay không biết địa chỉ → 403 `network_not_allowed`.
- Key "chỉ bản ghi đã chọn" (bước 54, như token chi tiết của GitHub): `records` lúc tạo (tối đa 100, `(kind, id, relation)`),
  người tạo phải chia được từng bản ghi với quan hệ đó; cột `auth_api_key.records_only` + dòng `kernel_shares` `subject_kind
  = api_key` hết hạn cùng key. Key đó, trên MỌI loại bản ghi chia sẻ được, chỉ với tới bản ghi chia cho key VÀ chủ key còn
  với tới; loại không khai chia sẻ không bị rào (thu hẹp bằng danh sách permission của key). Rào đóng khi không chắc: với
  permission của loại chia sẻ được, mọi đường không xét chia sẻ (`check`, `scope`, `require_at`…) từ chối key đó (nên key
  không tạo bản ghi mới của loại đó), và quyền dựng lại từ bản chụp (`bounded_by`, luật tự động hoá) giữ rào. Thiếu dịch vụ
  chia sẻ thì từ chối key. Xoay vòng chép cờ và bản ghi (không còn bản ghi thì key mới không thấy gì); bản ghi của key cũ
  hết hạn cùng key cũ. Đổi bản ghi = tạo key mới. Đóng theo TÊN permission ở mọi đường (kể cả stream SSE, tìm kiếm của
  kernel): permission của quan hệ còn gác thứ khác thì key đó mất luôn thứ đó — hướng an toàn. Module tự lọc bằng
  `Principal::grants()` phải tự xét `has_record_fence` (hôm nay chưa module chia sẻ được nào làm vậy).
- Luồng thay đổi cho app ngoại tuyến (`SyncLog`) không xét chia sẻ: người chỉ thấy bản ghi nhờ chia sẻ không nhận nó qua
  sync (đóng, không lộ); key chỉ bản ghi đã chọn nhận rỗng.
- Duyệt key: cài đặt khách `auth.api_keys.require_approval` (mặc định tắt) → key mới `pending`, dùng thì 401 `auth.api_key_pending` tới khi người có `auth.api_keys.approve` duyệt (`POST /all-api-keys/{id}/approve`, chỉ bằng phiên, không tool MCP); người giữ quyền duyệt tạo key thì active ngay; key xoay vòng giữ trạng thái key cũ; từ chối = `DELETE /all-api-keys/{id}`.
- Rẽ nhánh theo `Principal::credential()` ở service: phiên thấy / thu hồi mọi key của mình; API key chỉ thấy / thu hồi chính nó; token OAuth không key nào; tạo / `rotate` chỉ phiên (khác → 403 `auth.api_key_cannot_create_keys`); id không được phép → 404 `auth.api_key_not_found`. `DELETE /all-api-keys/{id}` đòi `require_covers` chủ key, trừ chủ key gọi bằng phiên. `GET /me/passkeys` cần phiên.
- Luật tự động hoá: tạo / sửa / bật chụp quyền người làm vào `run_as_limit` (API key thêm `run_as_api_key`); lúc chạy quyền = quyền hiện tại của `run_as` giao bản chụp theo cả phạm vi (`Principal::bounded_by`) — không bao giờ hơn lúc lưu. `auth.api_key_revoked` dừng luật mang key (`credential_revoked`); `auth.access_revoked` dừng luật có `run_as` đó (`owner_access_revoked`), mở khoá không tự bật lại; grant OAuth bị thu hồi dừng luật, chỉ hết hạn thì không. Luật rời `active` kết thúc mọi lần chạy dở (`automations.rule_not_active`); runner đọc lại luật qua kết nối ghi trước mỗi bước, đòi cùng `version`. `allowed_ips` không áp lúc chạy.

### Rate limit, throttling, địa chỉ client
- Rate limiting HTTP tự viết trong kernel (GCRA, không `tower_governor`), ba tầng: theo địa chỉ (mặc định 600/phút, burst 60, `AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE` / `_BURST`, `0` tắt; luôn đếm trong bộ nhớ) → 429 `rate_limited` + `Retry-After`; theo API key; theo khách (`kernel.api_rate_per_minute` của gói, hay `AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE`, 0 = tắt) → 429 `tenant_rate_limited`. Không đếm `/health/*`. Chỉ người đã xác thực tính vào khách của chính họ; nhân sự nền tảng và quyền hỗ trợ không tính; lô đồng bộ tính một lượt.
- `AUTOXIDE_HTTP_RATE_LIMIT_STORE` = `memory` (mặc định) | `database` (bảng `kernel_throttle`, khoá `api_key:<tenant>:<key>`, lấy lô `max(1, burst/4)` qua `Throttle::take`, cửa sổ cố định 60 s; database lỗi thì cho qua + log / metric). `doctor` cảnh báo `database` + SQLite.
- Bộ đếm dùng chung `autoxide_kernel::throttle::Throttle` trong database (`<module>_throttle`, `throttle_migration`): `check` / `hit` (đếm trước rồi xét) / `record` / `refund` / `clear` / `purge`; khoá băm SHA-256; đếm bằng một câu `INSERT … ON CONFLICT DO UPDATE … RETURNING count` (chủ dự án); lượt bị chặn chỉ một `SELECT` không khoá dòng.
- Mọi khoá đếm theo địa chỉ client dựng bằng `throttle::address_key(kind, ip)`: đúng một IPv4, khối /64 IPv6. Gate `address-key` đọc trọn `format!` / `.hit(…)` nhiều dòng, chặn khoá dựng từ IP thô; khoá gom cách khác ghi `// address-key: <lý do>`.
- Login throttling: đếm sai theo cặp email + địa chỉ client (`AUTOXIDE_AUTH_LOGIN_MAX_FAILURES` trong `_LOCK_MINUTES`, 5 / 15 phút) cộng trần ×10 cho cả email; quá → 429 `auth.login_throttled` + `Retry-After`. Kiểm mật khẩu hiện tại và mã MFA đếm theo `account:<id>`, đúng realm. Mật khẩu đúng còn chờ MFA thì `refund`, qua hết thì `clear`.
- Mã SMS đăng nhập (`compliance`) theo NIST SP 800-63B-4: 6 chữ số, TTL `AUTOXIDE_COMPLIANCE_OTP_TTL_SECONDS` 60–600, một lần, `OTP_MAX_ATTEMPTS` mỗi mã. Bộ đếm sai liên tiếp bền theo số (`compliance_phone_failures`, xoá khi đúng; đúng thì huỷ mọi mã còn mở): client lạ bị 403 `compliance.otp_locked` từ 90, client quen (đã đăng nhập đúng bằng số đó trong 90 ngày, IPv4 hay /64) từ 100. Hạn mức ngày: sai 10 / client xin mã, 20 mọi client lạ; gửi 3/giờ theo (số, client), 5/giờ mọi client lạ, 20/ngày theo số, tính riêng cho đăng nhập và xác minh. Mở khoá: chủ số xác minh lại khi đã đăng nhập, hay quản trị `compliance.phone_locks.manage` (`POST /compliance/phone-locks/unlock`, event `compliance.phone_unlocked`). Bảng chỉ giữ `phone_key`.
- Địa chỉ client giải MỘT lần mỗi request (`client::attach`, extractor `ClientInfo` / `ClientIp`). Mặc định địa chỉ kết nối; sau proxy đặt `AUTOXIDE_HTTP_CLIENT_IP_HEADER` + hoặc `AUTOXIDE_HTTP_TRUSTED_PROXIES` (dải CIDR, ưu tiên: đi phải sang trái bỏ địa chỉ thuộc dải; kết nối không từ dải thì bỏ header) hoặc `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` (1–10, 1). Đặt dải mà thiếu header là lỗi cấu hình; đặt header mà thiếu dải thì cảnh báo. `X-Forwarded-Host` chỉ đọc từ dải tin cậy.
- Băm IP: `ip_hash` gộp IPv4 /24, IPv6 /64 rồi HMAC bằng khoá dẫn từ `SecretKey` theo phạm vi (`fingerprint(secret, scope, ip)` cố định, `bucket(secret, scope, ip, now)` đổi theo ngày); không module nào lưu IP thô.

### Khoá và secret
- Khoá gốc `SecretKey`: `AUTOXIDE_SECRET_KEY` (≥ 32 ký tự; giá trị mẫu `change-me…` bị từ chối; `compose.yml` bắt buộc); không đặt thì sinh 48 byte, lưu `kernel_secrets` (`ON CONFLICT DO NOTHING`), cảnh báo lúc khởi động + `autoxide doctor` (backup chứa cả khoá lẫn secret). Module chỉ dùng `derive(purpose)` = HMAC-SHA256(khoá gốc, nhãn). Tên module `kernel` (luôn đầu tiên) và `antispam` là tên dành riêng.
- Secret lưu database mã hoá AES-256-GCM qua `ring` (`Sealer`): `sealed:v1:<key_id>:<base64url(nonce‖ct‖tag)>`, nonce 96 bit ngẫu nhiên, AAD = mục đích + khách + ID dòng, `key_id` = 8 hex đầu SHA-256 khoá, khoá = `derive("autoxide/kernel/seal/v1")`. Xoay khoá: `AUTOXIDE_SECRET_KEY_PREVIOUS` + `autoxide secrets reseal` (task `<module>.reseal_secrets`).
- Đổi khoá gốc làm token form chống spam, link tải bản xuất mất hiệu lực sớm và dấu IP bắt đầu lại — chấp nhận.
- Cây khoá cho dữ liệu lưu trữ (G16, `security/keys/`, hạng thử nghiệm `unstable::security`): KEK = `derive("autoxide/kernel/kek/v1")` của khoá gốc (bản cũ mở được qua `AUTOXIDE_SECRET_KEY_PREVIOUS`) → tenant key (32 byte ngẫu nhiên, trait `KeyProvider`; mặc định `LocalKeyProvider` giữ mỗi khách một file trong `AUTOXIDE_KEY_STORE`, bọc bằng KEK, ghi bằng file tạm `O_EXCL` + `fsync` + `hard_link` nên không bao giờ đè, `0600` / `0700`) → khoá dữ liệu trong `kernel_data_keys` (bọc bằng tenant key cho loại `data` / `lock` / `index`, bằng KEK cho `chain` / `sign`; AAD = id + khách + purpose + loại; partial unique index `(tenant_id, purpose, kind) WHERE retired_at IS NULL`, tạo bằng `ON CONFLICT … WHERE … DO NOTHING`). `kernel_tenant_keys` chỉ giữ dấu vân tay (HMAC 8 byte); kho thiếu hay khác khoá → `db.tenant_key_missing`, không sinh lại. Tenant key chỉ tạo bằng `autoxide keys init`, không tạo lười; `keys rotate-kek` bọc lại sau khi xoay khoá gốc. Hai bảng ở lại khách nguồn khi tách / gộp; cột `sealed_key` không vào bản xuất. Mỗi máy chủ giữ khoá đang hoạt động `ACTIVE_TTL` = 60 giây.
- Xoá khách bằng crypto-shredding: xoá khách huỷ tenant key (`TenantAdmin::erase`, sau khi xoá dòng). Chưa làm: DEK của bảng trong `Manifest::retained_tables` bọc lại bằng retention key trước khi huỷ (cần khi có trường mã hoá trong bảng giữ lại). Backup kho khoá giữ không lâu hơn hạn phải xoá; khôi phục cần backup kho khoá mới bằng hoặc hơn backup database. Xoá theo yêu cầu chủ thể: xoá giá trị + blind index.

### Chống spam
- Module nội bộ `antispam`, `SpamGuard` hai pha: `check` trước transaction (bẫy, token form HMAC có nonce, tuổi 3 s – 120 phút, đề, giới hạn theo khối IP / email / người dùng, trùng, bộ phân loại); `Checked::claim` trong transaction chèn nonce vào `<module>_antispam_nonces` — replay trả lại kết quả lần đầu (idempotency cho người lạ). Người lạ không bao giờ biết kết luận: bẫy / vượt giới hạn → `Discard`; quá nhanh / trùng / spam → `Quarantine`; chỉ token sai, đề sai, nhà cung cấp lỗi khi `FAIL_MODE=reject` là lỗi. `antispam.rate_limited` chỉ cho người gọi đã đăng nhập. `GET /antispam/token?scope=` công khai, `no-store`.
- ALTCHA PoW v2 tự viết (không crate `altcha`), bật `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`: SHA-256 lặp `AUTOXIDE_ANTISPAM_ALTCHA_COST` (500), deterministic, bộ đếm [32, 64], ký HMAC, đề sống 10 phút, `binding` = nonce của token form; widget ghim `altcha@3.5.0`.

### Truy cập xuyên khách
- Nhân sự nền tảng chỉ vào dữ liệu khách bằng lần cấp có thời hạn (`auth_support_grant` ở database khách nền tảng): căn cứ `support` hay `legal_request` (bắt buộc số văn bản), lý do 10–500 ký tự, tối đa `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS` (1–72, 8); vào bằng header `Autoxide-Tenant` qua `Authenticator::enter`. Event granted / started / revoked ghi vào outbox của khách được vào và nền tảng. Khách tắt hỗ trợ thì chỉ `legal_request` còn hiệu lực; quản trị khách tự thu hồi được `support` (`auth.support_access.revoke`), không thu hồi `legal_request`. API key và người mua không vào. Lần cấp hết hạn giữ làm bằng chứng.
- "Đăng nhập thay người dùng" chỉ là "xem như" chỉ đọc, người dùng cấp phép; nhân sự nền tảng vào khách mặc định phải được duyệt từng lần.
- Xuất dữ liệu và tạo sandbox của khách khác cần đã vào khách đó; gọi từ nền tảng → 403 `kernel.export_needs_tenant_access` / `tenancy.sandbox_needs_tenant_access`; mỗi lần xin / tải ghi event vào outbox của chính khách bị xuất.
- `GET /auth/me` ở khách đang vào đọc tài khoản ở khách gốc, permission của khách đang vào, thêm `tenant_id`, `access`, `home_tenant_id`; `/me/memberships` ở đó trả rỗng.

### OIDC và SCIM
- Đăng nhập OIDC / OAuth 2.0 trong `auth`, không thêm thư viện: `id_token` chỉ `RS256` (`ring`) và `ES256` (`p256`), không bao giờ `none` / `HS*`. Client: không theo chuyển hướng, không proxy hệ thống, kiểm IP public trước mỗi lần gọi, bắt buộc `https://` trừ `AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS`, thân ≤ 1 MiB, hạn 10 s. Discovery / JWKS cache theo `max-age` kẹp 5 phút – 24 giờ; `kid` lạ tải lại ≤ 1 lần / phút / issuer. `private_key_jwt` cho client tài liệu metadata để sau 1.0.
- `state` là token một lần (`oidc_state`); `nonce` / `code_verifier` / `redirect_uri` / `link_user_id` mã hoá bằng `Sealer`; lượt liên kết và lượt đăng nhập không dùng lẫn. Liên kết thêm qua `/me/identities/{slug}/start` (đòi mật khẩu / `reauth_token`). `bind_browser: true` trả `browser_secret` 256 bit phải gửi lại ở callback (sai → 400 `auth.oidc_state_invalid`, `reason = browser`); giao diện nên luôn bật.
- Liên kết theo email chỉ khi CẢ email nhà cung cấp (Google/OIDC `email_verified`, GitHub `primary && verified`, Microsoft `xms_edov = true`) lẫn email trong Autoxide đã xác minh, VÀ tài khoản là người mua / không có permission / người cấu hình nhà cung cấp (`configured_by`, người sửa gần nhất, còn hoạt động) bao trùm quyền của nó; không thì 409 `auth.oidc_link_required`. Email chưa xác minh không bao giờ tạo tài khoản. Tạo tài khoản mới khi `allow_signup` và (đăng ký mở hoặc nhà cung cấp có `default_role_id`, người khai qua `grant_problems`). Chỉ xin scope `openid email profile`; danh tính có trong `/me/export`, xoá cùng tài khoản. `client_secret` mã hoá. Permission `auth.oidc.read` / `auth.oidc.manage`.
- SCIM 2.0 ở `/api/v1/auth/scim/v2/` (Users, Groups, ServiceProviderConfig, ResourceTypes, Schemas): token riêng của khách `axscim1_<khách>_<ngẫu nhiên>` ở `auth_scim_tokens` (chỉ SHA-256, tối đa 5 / khách, `auth.scim.manage` destructive, tính năng gói `auth.scim`); bộ xác thực chung không nhận token SCIM và endpoint SCIM không nhận token khác. Lệch envelope chung có chủ đích: `application/scim+json`, `ListResponse` với `startIndex` / `count` (OFFSET), lỗi SCIM Error, khám phá không cần token. Lọc `eq ne co sw ew pr and or ()`, không Bulk / sort / etag / changePassword; PATCH áp lên JSON rồi đọc như PUT (tương thích Entra / Okta).
- SCIM `User` = tài khoản nhân sự; tài khoản do SCIM tạo không mật khẩu, email coi là đã xác minh; tài khoản có sẵn được nhận về thì email đổi qua SCIM chờ chủ xác minh. SCIM không bao giờ ghi mật khẩu, MFA, passkey. `active=false` khoá + thu hồi phiên và API key cùng transaction (không khoá admin cuối); bật lại không hồi sinh key; `DELETE` = xoá tài khoản. SCIM đổi email tài khoản đã liên kết → `lock_out_in` cùng transaction (mật khẩu, phiên, API key, passkey, TOTP, link chờ, liên kết OIDC, token SCIM tài khoản đó tạo).
- Token SCIM mạnh đúng bằng quyền HIỆN TẠI của người tạo (`ScimService::authority`: còn hoạt động, là nhân sự, còn `auth.scim.manage`); `GET /auth/scim/tokens` có `creator_status` để biết token cần xoay. Mọi tác động lên `User` đã liên kết qua `require_creator_covers`: bao trùm quyền VÀ cấp được từng (nút, role) tài khoản đang giữ. Ghi thành viên nhóm, xoá nhóm, bỏ luật ánh xạ kiểm trước khi ghi (`require_grantable` → 403 `auth.role_beyond_you`, lỗi SCIM không `scimType`); `sync_scim_grants` chỉ áp phần chênh cấp được, phần còn lại log `warn`.
- Luật nhóm chỉ cấp (nút, role) khi CẢ người đưa vào nhóm (`added_by`) LẪN người bảo lãnh tài khoản (`auth_scim_users.created_by`: người tạo liên kết, đổi email gần nhất hay duyệt) cấp được, tính lúc dùng; còn lại chờ duyệt (không cấp, không gỡ); NULL không cấp gì. Duyệt: `POST /auth/scim/groups/{id}/members/{user_id}/approve` (người duyệt cấp được mọi luật của nhóm, bắt buộc gửi `email` đã thấy, lệch → 409 `auth.scim_member_email_changed`); người duyệt nhận bảo lãnh và mọi cửa vào cũ bị thu hồi cùng transaction. Lần cấp kiểm lại dưới khoá dòng người dùng (lệch quá 3 lần → 409 `auth.scim_link_changed`). Thứ tự khoá: nhóm → người dùng → dòng khác.
- Nhóm SCIM → role ở nút qua luật ánh xạ theo ID nhóm (`/auth/scim/group-mappings`); người tạo luật qua `grant_problems`. SCIM chỉ gỡ membership chính nó tạo (`auth_scim_grants`). Đồng bộ từng người trong transaction riêng sau khi ghi nhóm; thử hết mọi người rồi mới báo lỗi đầu tiên để IdP gửi lại; nhóm chưa có luật vào hộp việc. `POST …/group-mappings` trả 201 kèm `granted_user_ids`, `waiting_user_ids`, `failed`; sau mỗi lần ghi nhóm đồng bộ lại tối đa 100 thành viên còn chờ. Hạn mức số nhân sự giữ chỗ trước, xác nhận / trả theo role thật đang giữ. Mọi lần đọc dẫn tới quyết định quyền ngay sau commit đi qua kết nối ghi.
- Uỷ quyền bền (token SCIM, vai `configured_by` của nhà cung cấp OIDC) không sống lâu hơn quyền người tạo: `user::revoke_durable_grants_in` thu hồi chúng ở mọi đường khoá / lấy lại / xoá tài khoản, cùng transaction, và ghi `auth.access_revoked` (`autoxide_kernel::accounts::ACCESS_REVOKED`); mở khoá không làm sống lại. Người cấu hình phải còn `auth.oidc.manage`; mọi lần sửa nhà cung cấp có `default_role_id` kiểm người sửa trao được role; lúc tự đăng ký kiểm lại người cấu hình, không đạt → 403 `auth.oidc_default_role_unavailable`.

### OAuth cho MCP
- Kernel là resource server (Protected Resource Metadata RFC 9728, `resource_metadata` trong `WWW-Authenticate`, kiểm audience); `auth` là authorization server qua trait `access::AuthorizationServer` (RFC 8414). Không có thì `/.well-known/*` → 404 `oauth_unavailable`.
- `Principal::credential()` = phiên | API key | grant OAuth; việc chỉ dành cho phiên (tạo / duyệt credential, duyệt grant, vào khách khác) kiểm `is_session()`, không bao giờ kiểm "không có API key". Hạn mức, khoá chống gọi trùng, lệnh chờ duyệt gắn `credential_id()`; principal OAuth luôn là loại `agent`, không vào được khách khác.
- Một issuer `AUTOXIDE_HTTP_PUBLIC_URL` (có path thì OAuth tắt). Resource `{issuer}/mcp` (mặc định, dùng cho mọi `/mcp/<module>`), `{issuer}/mcp/<module>`, `{issuer}/api/v1`; không có token cả máy chủ; đường dẫn ngoài resource không nhận token OAuth (fail-closed).
- Client: Client ID Metadata Documents là đường chính (tải qua `PublicOnly`, ≤ 5 KB, chỉ cổng 443, không redirect, auth method chỉ `none`); client đăng ký trước do quản trị khách tạo; DCR deprecated, tắt được, dọn client không grant sau 30 ngày. Chỉ public client tới sau 1.0.
- Chỉ `authorization_code` + PKCE `S256`; mọi lỗi `/authorize` trả 400 tại chỗ, chỉ quyết định của người dùng mới chuyển hướng (kèm `state`, `iss`); `client_id` / `redirect_uri` ≤ 2048; linh hoạt cổng chỉ cho IP loopback. Code dùng lại → thu hồi grant; refresh xoay vòng, dùng lại → thu hồi grant, không ân hạn. Revoke RFC 7009. Không implicit / password grant.
- Consent ở giao diện (`AUTOXIDE_AUTH_OAUTH_CONSENT_URL`, thiếu thì OAuth tắt và `doctor` báo), vì core chỉ có API; chỉ phiên trong chính khách được duyệt.
- Token opaque `axo1_<khách>_<ngẫu nhiên>` lưu băm, đọc grant mỗi request. Quyền = permission của grant ∩ quyền hiện tại của người dùng, qua guardrail. Scope = tên permission; `<module>.*` bung thành danh sách lúc consent; permission rủi ro cao phải chọn từng cái và consent đòi step-up; không `*`, không `scopes_supported`. Thiếu scope → 403 `insufficient_scope` (+ `_meta["mcp/www_authenticate"]` ở MCP); `tools/list` chỉ liệt kê tool grant dùng được.
- Thu hồi grant khi người dùng bị khoá, rời khách, khách bị xoá, đổi mật khẩu, "đăng xuất khắp nơi".
- Token exchange RFC 8693 ở `POST /auth/oauth/token`: `subject_token` là access token `axo1_…`, cùng `client_id`, `scope` bắt buộc là tập con, `actor_name` 1–100 → grant con một tầng, chỉ access token, sống ≤ grant cha, cùng resource (`invalid_target`), tối đa 20 con sống; thu hồi cha thu hồi con cùng transaction.
- Endpoint giao thức OAuth và `/.well-known/*` dùng đúng wire format RFC (form, JSON trần, lỗi `{error, error_description}`) thay envelope chung; `/token` không nhận `Idempotency-Key`; tài liệu khám phá CORS `*`.

### HTTP và hạ tầng
- Header bảo mật chung cho mọi response, chỉ đặt khi handler chưa đặt (chủ dự án): `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` (cấu hình được), `X-Frame-Options: DENY`, CSP `default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; sandbox`; không `Cross-Origin-Resource-Policy`. Tắt bằng `AUTOXIDE_HTTP_SECURITY_HEADERS=false`. HSTS: `AUTOXIDE_HTTP_HSTS_SECONDS` không đặt thì một năm khi `AUTOXIDE_HTTP_PUBLIC_URL` là `https://`, `0` tắt; `includeSubDomains` chỉ khi `AUTOXIDE_HTTP_HSTS_INCLUDE_SUBDOMAINS=true`.
- Trang `/api/docs` tắt mặc định (`AUTOXIDE_HTTP_API_DOCS=true` để bật); CSP của nó: `script-src` đúng URL file Scalar đã ghim (kèm SRI `sha384`), `style-src 'unsafe-inline'`, `font-src https://fonts.scalar.com data:`, `img-src 'self' data: https:`, `connect-src 'self'`.
- Chống SSRF gom ở `autoxide_kernel::net`: `check_target_url` lúc lưu (scheme, host không nội bộ → lỗi ô `invalid` / `private_address`), `resolve_target` / `PublicOnly` lúc kết nối chỉ giữ IP public và kết nối vào đúng IP đó (chống DNS rebinding); không proxy hệ thống. Mọi cài đặt khách chứa URL / host phải `.checked(…)`. Mạng riêng chỉ khi bật `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS` / `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS` (mặc định `false`); `AUTOXIDE_MAIL_SMTP_URL` của người vận hành không giới hạn. Lỗi trả khách là câu chung, chi tiết chỉ ở log.
- Kiểm `return_url` dùng chung ở kernel (`tenancy::check_return_url`): `https://` trên tên miền đã xác minh của khách hay origin khách khai, so theo origin chuẩn hoá — chống open redirect; chỉ kiểm địa chỉ người gọi API gửi, module gọi module tự chịu trách nhiệm.
- Câu trả lời của mọi nhà cung cấp ngoài (`provider::send` / `read_body`, module `ai`) đọc tối đa `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` (64 KiB – 1 GiB, 16 MiB); vượt thì coi như không tới được.
- Webhook: tạo / sửa endpoint đòi `stream_permission` của từng event đăng ký.
- SVG tải lên chỉ nhận thẻ trong danh sách cho phép (không `a`, `set`, `animate*`, script, `on…=`, `javascript:`, XHTML), chặn `<!DOCTYPE` / `<!ENTITY` / `<![CDATA[`; ảnh quá lớn so với số pixel không giải mã; `AUTOXIDE_MEDIA_IMAGE_JOBS` (2) giới hạn giải mã đồng thời.

### Kiểm thử bảo mật
- Mỗi đợt pentest ở `docs/security/pentest-<YYYY-MM>/`: `README.md` + `README.vi.md`, `matrix.csv.gz` (case sinh từ `docs/openapi.json` + `docs/mcp-tools.json`), `scripts/` (Python thư viện chuẩn + `oha`); kết quả thô không commit; kịch bản lỗi đang mở không vào gate, sửa xong thành test Rust trên cả hai database; lỗi cao / nghiêm trọng không ghi cách khai thác trước khi sửa.
- Báo cáo rà soát bảo mật công khai (`docs/security/review-2026-11.md`, `SECURITY.md` trỏ tới); mọi lỗi mức cao / trung bình sửa trước 1.0, mỗi cụm một PR kèm test tái hiện (chủ dự án).
- Ngoại lệ `cargo deny`: RUSTSEC-2023-0071 (`rsa`), RUSTSEC-2026-0387 (`crypto-bigint`), RUSTSEC-2026-0620 (`curve25519-dalek` AVX-512) — chỉ đến từ `webauthn_rp`, chỉ kiểm chữ ký bằng khoá công khai, build stable; không dùng `rsa` / `p256` / `p384` cho khoá riêng ở chỗ khác. Gate chạy `-D advisory-not-detected` nên ngoại lệ hết khớp thì phải gỡ.

## Đa khách, tổ chức, gói

### Nền đa khách
- Khách là tham số tường minh: hàm service chạm dữ liệu khách nhận `&TenantContext` / handle `tenant.db()`, hàm không chạm database nhận `TenantId` (newtype); không dùng `task_local!` (mất khi `spawn`). Trait kernel và `api` module chạm dữ liệu khách đều nhận khách; tool MCP nhận `TenantContext` đứng đầu.
- Mọi database (điều khiển + placement) có cùng schema, một `Migrator`; bảng control plane chỉ có dữ liệu ở database điều khiển (`DATABASE_URL`).
- ID cố định (ngoại lệ có chủ đích của UUIDv7): `tenancy::DEFAULT_TENANT` (`…7000-8000-000000000001`, cũng là khách nền tảng), `MAIN_PLACEMENT` (`…0002`), `NO_TENANT` (toàn 0) cho job của cả database (không `NULL` vì unique coi `NULL` khác nhau).
- `tenant_id` không có `DEFAULT`: `INSERT` quên khách phải lỗi ngay.
- Chế độ `multi` bắt buộc `AUTOXIDE_SECRET_KEY` (khoá trong database không bảo vệ được backup); `single` chỉ cảnh báo.
- Cache khách `AUTOXIDE_TENANCY_CACHE_SECONDS` (10 giây). Gate phủ `multi` bằng `TEST_TENANCY=multi` ở lượt Postgres.
- Bảng phụ trợ (`<m>_events`, `<m>_jobs`, throttle, token, nonce) mang `tenant_id`; khoá chống trùng job `(tenant_id, unique_key)`; worker / bộ phát duyệt mọi database, chia lượt claim công bằng giữa khách (`Claim::claim` nhận `ClaimRequest`).
- Khoá ký theo khách `SecretKey::derive_for(tenant, purpose)` (khách mặc định dùng `derive(purpose)` để token cũ còn dùng); phạm vi idempotency gồm khách; `TenantStorage` tiền tố `tenants/<id>/`, từ chối khoá có `..`, `.`, `\`, đoạn rỗng, `/` đầu.
- Mọi response mang `Vary: autoxide-tenant` (cả lỗi, 304), vì cache dùng chung không biết header chọn khách.

### Cách ly khách
- Lớp chính trên cả hai database: record cấp khách chỉ truy vấn qua `TenantDb` (có `tenant_id` mà `scope = global` là lỗi biên dịch); `tenant_id` không `set` được; `insert` kiểm `tenant_id`; `DO UPDATE` tự thêm `WHERE tenant_id = <khách>`, va dòng khách khác là lỗi; `join` / `sub` / `exists` lọc mọi record; SQL tay phải có `tenant_id = :tenant`.
- Quét mọi khách chỉ bằng `all_tenants("lý do")` từ ba nguồn, có số đo `kernel_all_tenant_queries{module}`: `ControlPlane::all_tenants` (`StartContext`; `all_tenants_in` cho database khác), `JobContext::all_tenants` (job của cả database), `UpgradeContext::all_tenants` (data upgrade).
- Bảng control-plane có `tenant_id` (thuê bao, hạn mức, kỳ thanh toán của `plans`) là record `scope = tenant`; việc của một khách đi qua `ControlPlane::tenant(TenantId)` — `TenantDb` trên database điều khiển, lọc khách, kiểm `insert` và chốt lúc chạy như `tenant.db()`, không đếm là quét mọi khách. Transaction ghi event (outbox dưới khách nền tảng) hay job không khách vẫn dùng `all_tenants("lý do")` kèm lọc `tenant_id` tường minh, vì chốt lúc chạy chặn dòng không thuộc khách của handle.
- Bảng control-plane có cột khách cho phép null (khách chỉ có sau khi cấp phát: `plans_signup`, `plans_provisioning`) đặt tên `created_tenant_id`, không `tenant_id`, và là record `scope = global`: ở lớp `db`, `tenant_id` nghĩa là "dòng thuộc khách này" (không null, mọi câu lọc theo nó).
- Chốt lúc chạy trên mọi câu qua handle của khách (bộ dựng, `sql`, cầu SeaORM, `Executor`): mỗi lần dùng một bảng cấp khách phải có vế lọc riêng `<alias>.tenant_id = <tham số đúng khách>`; `INSERT` ghi đúng `tenant_id` mọi dòng; gán trong `SET` không tính là lọc; câu không tham số bị từ chối. Bảng cấp khách = record `scope = tenant` + mọi bảng có cột `tenant_id` trừ control plane. Vi phạm → `internal_error`, log `error`, `kernel_tenant_guard_blocked_total`. Bắt câu quên lọc, không cam kết chống code cố tình phá.
- Khoá unique bắt đầu bằng `tenant_id`, trừ khoá chỉ gồm cột UUID; index thường bắt đầu bằng `tenant_id` hay tên `…_sweep_idx`. Kiểm bằng `schema_tenancy_violations`, `leak_check`, `cursor_leak_check` của testkit trên cả hai database.
- Bảng cấp khách có danh sách theo `id` lọc chỉ theo khách có index `<bảng>_tenant_list_idx (tenant_id, id)`.
- RLS Postgres là tuỳ chọn sau 1.0 (khi làm: `current_setting` rỗng là chặn, `doctor` báo role `BYPASSRLS`, policy dựng idempotent lúc khởi động); không thể là lớp duy nhất vì SQLite không có.
- Hạn mức / giới hạn theo khách chỉ nhận `tenancy::SignedInTenant` (dựng từ `Principal` đã xác thực, loại nhân sự nền tảng vào khách khác và quyền hỗ trợ). Request chưa xác thực chỉ tính khách từ thứ đã kiểm (tên miền đã xác minh, `Site`), không thì theo IP; `unverified_tenant` chỉ để chọn dữ liệu công khai.
- Quyền theo đơn vị đòi đơn vị có trong cây của khách (`Reach::covers` qua `require_at` / `require_write_at`; `OrgTree::contains`); đơn vị lạ → 403 `org_out_of_scope`. Chỗ nhận `org_id` ngoài quyết định quyền dùng `OrgTree::ensure_exists`. `Principal` làm việc ở một khách phải mang khách đó (`.in_tenant`). Kết quả "có" nhớ trong `Principal` một request (trần 256).
- CORS ở `multi`: origin được nếu nằm trong `AUTOXIDE_HTTP_CORS_ORIGINS` hoặc đúng `https://<tên miền verified>`; so khớp chặt (không port, chữ thường, không phản chiếu tuỳ ý). Origin của khách A mà request giải ra khách B → 403 `tenant_origin_mismatch`; request từ trang khách A chỉ nhận token / link của A (`reached_from_page`). Là phòng thủ thêm ở trình duyệt, không phải ranh giới bảo mật. CORS và website theo `Host` tra ảnh chụp mọi tên miền `verified` trong bộ nhớ (xoá khi đổi, lỗi → fail-closed).
- `kernel.public_url` và host của link mẫu trong thư ở `multi` chỉ là tên miền đang `verified` của chính khách hay host nền tảng (`https`, port mặc định); kiểm lúc đặt (422 `kernel.public_url_not_allowed` / `kernel.link_host_not_allowed`) và lúc dùng (bỏ qua, quay về link máy chủ). Vì token đặt lại mật khẩu không được tới tên miền đã đổi chủ.
- Link trong thư là cài đặt khách nhóm `link` (`TenantSetting::link`, tên `<module>.link.<việc>`, mẫu URL đầy đủ), đọc bằng `SiteLinks::link`; gate `site-links` buộc mỗi biến `AUTOXIDE_…_URL` có link tương ứng hoặc ngoại lệ có lý do.

### Placement, dời, xoá, xuất khách
- URL placement lưu mã hoá (`Sealer`), chỉ tạo bằng CLI `autoxide placement add` (`--url -` đọc stdin); API không bao giờ trả URL. Upgrade trên placement dùng khoá của database điều khiển. `autoxide backup` ở `multi` cảnh báo tên placement không được chép.
- `schema_state` `ready` / `behind` / `migrating`; khách trên placement chưa `ready` nhận 503 `tenant_maintenance`, tạo khách ở đó → 409 `tenant_placement_behind`. `serve` kiểm mỗi phút.
- Dời khách giữa placement (`kernel_tenant_moves`, lease): khách `moving` (503), chép mọi bảng cấp khách + file trong một transaction ở đích, đổi placement trước rồi mới xoá nguồn; không dời khách mặc định. Chỉ nhân sự nền tảng (`kernel.tenants.move`; REST dry-run mặc định, job, CLI `autoxide tenant move`).
- Tách / gộp khách (`kernel_relocations`): chính sách theo bảng do module khai trong manifest relocation (`ByOrg`, `FollowParent`, `TenantWide`, `MustBeEmpty`, `OrgTree`, `Referenced`, `HandledBy`, `Custom`, `sealed` cho secret mã hoá lại); bảng chưa khai bị test chặn. Nguồn và đích phải là hai database khác nhau (giữ khoá chính). Khách mới khi tách có ID = ID nút gốc nhánh, nên gộp ngược trả đúng chỗ cũ. Xung đột tìm lúc lập kế hoạch. `audit` ghi lại dòng ở chuỗi đích.
- Tách / gộp chỉ nhân sự nền tảng chạy (`kernel.tenants.relocate`, CLI `autoxide tenant split|merge`), bắt buộc `reason`, không có tool MCP; khách chỉ gửi yêu cầu (`kernel.relocations.request`).
- Xoá hẳn khách (`kernel.tenants.delete`, nhân sự nền tảng, xác nhận slug): chỉ khách `suspended`, không xoá khách nền tảng, không có tool MCP; xoá mọi dòng cấp khách + file trừ `retained_tables` (chứng từ kế toán, Luật Kế toán 88/2015 Điều 41); giữ dòng bia mộ `deleted`, slug không dùng lại.
- Xuất toàn bộ dữ liệu khách do kernel làm: job ghi JSON Lines qua `files`, bỏ cột secret và nội dung file nhị phân; gọi được bởi nhân sự nền tảng (`kernel.tenants.operate`) hay người của khách có `kernel.data.export`; giữ `AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS` (30).

### Tên miền riêng
- Xác minh bằng TXT `_autoxide-challenge.<tên miền>` = `autoxide-verify=<token>` qua `DnsTxtLookup` (`hickory-resolver`; test dùng `FakeDns`). Chuẩn hoá: chữ thường, punycode, ≥ 2 nhãn; từ chối IP, `localhost`, host nền tảng.
- Nhiều khách được cùng chờ một tên miền; khách xác minh trước thắng (unique một phần `(domain) WHERE status = 'verified'`, unique `(domain, tenant_id)`). Dòng `failed` / `revoked` chỉ khách đó nhận lại. Gộp khách giữ dòng mạnh hơn.
- `pending` quá 7 ngày → `failed`; `verified` kiểm lại mỗi 24 giờ, 3 lần liên tiếp không thấy → `failed` (lỗi DNS không tính). Job `kernel.verify_domains` chỉ ở `multi`, chỉ database điều khiển (`Schedule::on_control_only`).

### Cây tổ chức, uỷ quyền, cài đặt
- Cây là của kernel (`kernel_org_units`, `kernel_org_closure`) vì lọc theo nhánh cần subquery ở mọi module; `OrgTree` là công cụ duy nhất đổi và tra, module lọc nhánh bằng `OrgTree::subtree_condition`. Nghĩa nút (tên, loại, trạng thái, mã, địa chỉ) thuộc `organizations`. Nút gốc có ID = ID khách; dữ liệu cấp khách mang `org_id = tenant_id`.
- Độ sâu quyền `Scope { Own, Unit, Subtree, Tenant }`; chỉ permission khai `.scoped()` mới cấp hẹp hơn `tenant`; `own` hiểu như `unit`. Kiểm: `Principal::require`, `scope_condition` (danh sách), `require_at` / `require_write_at` (một bản ghi). API key gắn nút là hàng rào (`with_fence`).
- Đóng băng nút kiểm trong transaction ghi (`OrgTree::ensure_writable`), khoá theo thứ tự gốc trước để không deadlock. Mã lỗi cây là mã kernel: `org_not_found`, `org_cycle`, `org_depth_exceeded`, `org_root_immutable`, `org_out_of_scope`, `org_frozen`.
- Vào khách con bằng `Autoxide-Tenant` + credential khách nhà, kernel hỏi `Authenticator::enter`, tính lại mỗi request. `auth_delegation` nằm ở khách CHA; quyền = role được uỷ quyền giữ ở nút gốc của cha; API key và người mua không vào bằng uỷ quyền. Không ghi event riêng mỗi lần vào (event mang `Actor.access`).
- Một hệ cài đặt do kernel giữ (`tenancy::SettingSystem`), hai phạm vi, một khoá chỉ ở một phạm vi: cấp khách (kỹ thuật, kết nối đối tác, link, có secret; `kernel.settings.manage`) và theo cây (chính sách khác nhau theo cửa hàng: múi giờ, tiền tệ, đổi trả, đăng ký; kế thừa nút gần nhất → mặc định; `organizations.settings.write` phủ nút). Biến môi trường là mặc định; kiểm lúc đặt, giá trị lưu mà sai thì dùng giá trị chung.
- Đọc qua `SettingSystem::effective`, cache theo khách (TTL như cache khách, xoá ngay khi ghi trên máy đó); `organizations` cắm kho giá trị bằng `OrgSettingStore`. Module mới đọc thẳng `SettingSystem`, không phụ thuộc `organizations`.
- Luật chéo lúc lưu (`SettingRule`, đăng ký trong `start`) chạy trong transaction sau khoá theo khách; vi phạm → 422 `validation_failed`; không xem được secret.
- Website theo nút: đường dẫn / slug duy nhất theo nút, nút gần nhất thắng; chân trang pháp lý lấy từ `compliance`, không lưu hai chỗ.
- Nhóm nút chỉ để báo cáo, không cấp quyền.
- Danh sách lý do theo khách qua tiện ích kernel: module khai danh sách (`<module>.<việc>`, mã `snake_case`), khách thêm / đổi nhãn / tắt; mã `legal` không tắt được; service kiểm bằng `ReasonCodes::ensure`; lưu mã, không lưu nhãn.

### Gói, quyền dùng, hạn mức
- `autoxide_kernel::entitlement`: `Feature`, `Limit` (`count`, `amount`, `metered`, chia phần `.per(…)`) khai tĩnh `<module>.<tên>`; trait `Entitlements` do `plans` công bố; tay cầm `EntitlementsHandle` gắn muộn. Không có bên cung cấp → không giới hạn; khách nền tảng luôn không giới hạn.
- Module luôn bật (gói không tắt được): `kernel`, `mail`, `files`, `address`, `organizations`, `auth`, `audit`, `idempotency`, `webhooks`, `plans`, `tax`, `ledger`, `invoices`, `compliance`, `notifications`. Module khác bị gói tắt: route → 403 `module_not_enabled`; job hoãn `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` không tính lượt thử; event bỏ qua.
- Mã lỗi kernel: `module_not_enabled`, `feature_not_enabled`, `limit_exceeded`, `tenant_read_only` (403), `quota_exhausted` (429 + `Retry-After`). Tạm khoá (403 `tenant_suspended`) tách khỏi chỉ đọc: khách chỉ đọc chặn lệnh ghi và tool không `read_only`, trừ đăng nhập, đặt lại mật khẩu, link trong thư, rút đồng ý.
- Chỉ nhân sự khách nền tảng quản lý khách (permission thôi chưa đủ, vì admin khách nào cũng có mọi permission). Tạo khách chạy lại được; `contribute::<dyn TenantSeed>` phải idempotent.
- `plans` là module control plane (bảng chỉ ở database điều khiển): gói là dữ liệu (`base` / `addon`, không xoá chỉ `retire`, giá không sửa), một gói mặc định; gộp quyền dùng là hàm thuần (hạn mức cộng `× quantity`, `None` thắng); thuê bao `suspended` / `canceled` / `deleted` → chỉ đọc; cache `AUTOXIDE_PLANS_CACHE_SECONDS`.
- Hạn mức: giữ chỗ TRƯỚC transaction ghi của module (`reserve` nguyên tử, idempotent theo `reference`), xác nhận khi commit, trả khi lỗi / bản ghi mất; mỗi hạn mức có `UsageCounter` thật; job `plans.expire_holds` và `plans.reconcile_usage` sửa lệch. Phần chưa đặt mức riêng thì không bị giới hạn riêng.
- Số nhân sự (`auth.members`): sau mỗi lần đổi role, `settle_member` đối chiếu với role thật tới khi ổn định (tối đa 4 lượt).
- `kernel.api_requests` (metered tháng): đếm request + tool MCP sau khi đã qua mọi chốt (429 không tiêu lượng), ghi gộp mỗi 60 giây; hết lượng chỉ chặn `SignedInTenant` (webhook, trang công khai, hỗ trợ vẫn qua).
- Thứ tự từ chối như nhau ở REST (`http/entitlement.rs` + extractor khách) và MCP (`precheck` + `call_tool`, dùng chung với `automations`): khách chỉ đọc theo trạng thái khách → `module_not_enabled` → chỉ đọc do thuê bao → `quota_exhausted`. Lỗi không tự hết đứng trước 429, vì 429 + `Retry-After` hứa "chờ là được" — agent chờ hết kỳ rồi vẫn bị từ chối là sai.
- Cấp phát khách theo gói (`plans_provisioning`, chạy lại được): tạo khách qua `TenantAdmin::create` → gán gói → dữ liệu mẫu (`SampleData`) → mời quản trị viên; gói `dedicated` dùng placement đã thêm bằng CLI. Huỷ thuê bao tự xin bản xuất; hết hạn lưu thì xoá khách.

### Sandbox, phân phối, báo cáo gộp
- Sandbox là dòng `kernel_tenants` `kind = sandbox` (`sandbox_of`, hạn), cùng placement với khách gốc, `parent_id` NULL (ngoài cây, phân phối, báo cáo). Hạn mức `kernel.sandboxes` mặc định 1. Vào bằng uỷ quyền `auth` tạo từ event `kernel.sandbox_*`. Hết hạn `AUTOXIDE_TENANCY_SANDBOX_DAYS` → xoá theo luồng xoá khách.
- Cách ly sandbox: `provide` / `contribute` tự bọc mọi hợp đồng đối tác (thanh toán, chi trả, ngân hàng, SMS, ZNS, push, hoá đơn điện tử, eKYC, `Mailer`) bằng `PartnerGuard` → sandbox nhận bộ giả, không gọi mạng; lớp bọc quyết theo khách (tra sổ khách), không bao giờ theo dạng của mã đối tác — hàm nào có thể trả kết quả giả thì nhận `tenant` (cả `IdentityVerifier::fetch`), để mã `sandbox:…` ở khách thật không ra kết quả giả; ở `multi`, khách không có trong sổ (job còn sót của sandbox đã xoá hẳn) bị từ chối `tenant_not_found`, không bao giờ coi là khách thật để gọi đối tác thật, cũng không coi là sandbox (không còn khách nhận kết quả giả, không có hộp thư giả để ghi); tin nhắn giữ ở `kernel_sandbox_messages`. eKYC ở sandbox tự xong: sau `start` trả `Pending`, `compliance` ghi một callback giả và xếp đúng job xử lý callback (job hỏi `fetch`, lớp bọc trả kết quả giả), vì không nhà cung cấp thật nào gửi callback ký cho lượt giả. Mail thật chỉ tới nhân viên được uỷ quyền; webhook chỉ tới tiền tố trong `kernel.sandbox.webhook_urls`. Response mang `Autoxide-Sandbox: true` + `X-Robots-Tag: noindex, nofollow`. Kết quả giả không bao giờ là chứng từ pháp lý.
- Sao cấu hình vào sandbox bằng `contribute::<dyn SandboxCopy>` (secret không bao giờ sang); đẩy về bằng `Promotable` qua service của module với quyền người gọi, bên khách thật luôn nhận bản nháp; nối bản ghi ở `kernel_sandbox_links`.
- Phân phối cha → con: khung kernel `tenancy::distribution`, bảng theo module, `apply` phải idempotent.
- Báo cáo gộp: module khai `facts`; hai chặng — ghi cục bộ ở database nguồn rồi đẩy về kho ở database khách gốc; người xem độ sâu `tenant` thấy cả khách con, hẹp hơn chỉ nút của mình.

## Hợp đồng cho giao diện

### Dự án giao diện
- Giao diện (quản trị và website) là repo riêng, công khai; chưa làm app di động (chủ dự án).
- Stack: TypeScript, Next.js cho cả hai ứng dụng, máy chủ Next.js làm BFF giữ refresh token trong cookie `httpOnly` (vì core trả refresh token trong thân JSON); SDK sinh từ `docs/openapi.json` tự gắn `Idempotency-Key` và `Accept-Language`.
- Bản vẽ thiết kế ở `docs/design/` là bản chụp tham khảo, không build, không phục vụ; sửa thì chép đè cả thư mục (chủ dự án).

### Khung quản trị và mặt tiền (chủ dự án)
- Quản trị đa phân hệ; mục menu hiện khi module bật cho khách và người dùng có permission ở nút đang chọn; thiếu tính năng gói thì vẫn hiện kèm nhãn khoá.
- Kernel không viết cứng phân hệ: module khai mục menu; hộp việc tính từ dữ liệu module, chỉ Hoãn và Giao, không có "Đã xử lý", vì đánh dấu tay làm lệch dữ liệu thật.
- Website là mặt tiền bán hàng của một khách; không có endpoint gom dạng JSON không kiểu.
- Điện thoại: `NavItem` khai `mobile` (`Primary` / `Secondary` / `Hidden`); `GET /kernel/navigation?device=mobile` giữ tối đa 5 mục `primary`.
- Trường tự định nghĩa: kernel giữ định nghĩa; giá trị là cột JSON trên bản ghi; trường lọc được vào bảng `<module>_custom_index` cùng transaction, lọc bằng subquery thường (không toán tử JSON của database); hạn mức theo gói.
- Loại nội dung tự định nghĩa ở `content`; nhãn bản ghi nội bộ là bảng của kernel; đổi câu chữ theo khách chỉ ở key module khai và `ui.*`.

### Endpoint cho giao diện
- `/api/v1/me/…` dành cho kernel (`/me/flags`, `/me/permissions`, `/me/can`, `/me/work`…); `me` cấm làm tên module.
- `GET /api/v1/kernel/client-config` không cần đăng nhập, gom phần của từng module qua `StartContext::client_config`; chỉ giá trị ai xem cũng được, không secret.
- Số liệu tóm tắt khai câu định nghĩa có bản dịch.
- Tên người / nút qua sổ đối tượng (`auth.user`, `organizations.unit`), module không phụ thuộc `auth`.

## Module nội dung, file, liên lạc

### Chung
- `forms`, `newsletter`, `comments` dùng chung nền chống spam / token một lần / băm IP / throttle của kernel; chạy được không cần dịch vụ thứ ba; yêu cầu pháp lý chưa chắc làm thành cấu hình (chủ dự án).
- Đăng nhập không chứng minh "không phải bot": bỏ qua chống spam cần `forms.submit` / `newsletter.subscribe` / `comments.post` (cấp cho API key của máy chủ website).
- Link tới đối tượng module khác (menu, banner, bình luận, bản tin) chỉ qua sổ đối tượng `ResourceDirectory` (`resolve`, `resolve_many(ids, locale)`, `children`); bộ tra không trả `title` / `summary` khi `public = false`.
- Website của request: extractor `Site` (`?site=` thắng tên miền); hiện dữ liệu của nút và nút cấp trên (`Site::lineage`). Ngoài phạm vi đọc → 404, không ghi được → 403 `org_out_of_scope`; nút mặc định `Principal::home_org`. `content`, `media`, `menus` có `org_id`; `forms` `org_id` NULL được (= cả khách); `newsletter`, `comments` cấp khách.

### mail
- `Mailer::send(Mail)` (module `mail`, đăng ký trước bên dùng) chỉ kiểm rồi xếp job `mail.send` trên database của khách; quá 10 lần vào dead-letter queue; không gửi mật khẩu qua mail.
- `lettre` (rustls / `ring`) khi có `AUTOXIDE_MAIL_SMTP_URL`, không thì ghi `.eml` vào `AUTOXIDE_MAIL_FILE_DIR`; `AUTOXIDE_MAIL_FROM`. Khách ghi đè bằng `mail.smtp_url` (secret mã hoá), `mail.from`.
- `Mail` có `reply_to`, `headers` (chỉ `List-Unsubscribe`, `List-Unsubscribe-Post`, `List-Id`, `Auto-Submitted`), `dedupe_key` (xếp lại cùng khoá không gửi lần hai).
- Mẫu `MailTemplate::new(key, subject, text)`: tiếng Anh trong code, bản dịch `<key>.subject` / `.text` ở `locales/vi.json`, ngôn ngữ theo request gây ra mail.
- Chỉ 5xx mã `5.1.x` / `5.2.x` là lỗi người nhận → không retry, phát `mail.delivery_failed`; 5xx khác retry rồi dead-letter.
- Sổ dội `mail_bounces` theo khách: chỉ tính `5.1.1/.2/.3/.6/.10`, mỗi lần cách ≥ 24 giờ; đủ `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` (3) thì chặn; gửi tới địa chỉ chặn trả `Ok` nhưng bỏ thư (không lộ). API `/api/v1/mail/bounces` (`mail.bounces.read` / `.manage`), giữ 365 ngày.

### files
- Trait kernel `Storage` (luồng byte, `get_range`, `keys_with_prefix`) do `files` cung cấp; module khác bọc `TenantStorage`.
- Ổ đĩa tự viết (`AUTOXIDE_FILES_DIR`, ghi tạm + `fsync` + đổi tên) hoặc S3 (`AUTOXIDE_FILES_S3_BUCKET`) bằng `rusty-s3` + `reqwest`, multipart 8 MiB, huỷ khi bỏ dở; credential `AWS_*` hay IAM role (IMDSv2). Test S3 trên `moto` (`TEST_S3_ENDPOINT`).
- Giới hạn thân theo route bằng `Manifest::body_limits`.
- `POST /files?name=` nhận nội dung thô (không multipart); tải về luôn `attachment` + `nosniff`, `ETag` = SHA-256. `files.upload` (của mình), `files.manage` (mọi file), không quyền → 404. `AUTOXIDE_FILES_MAX_BYTES` (25 MiB), `AUTOXIDE_FILES_ALLOWED_TYPES`.
- Job `files.clean_orphans` hằng ngày xoá nội dung không có dòng (bỏ khoá < 24 giờ), đối chiếu đúng database của khách.

### webhooks
- Module nghe `*`, endpoint do `webhooks.manage` khai (chỉ `https://`), chỉ gửi tới endpoint cùng khách; ký theo Standard Webhooks, secret mã hoá bằng `Sealer`, chỉ hiện một lần (`no-store`); event chỉ mang origin của URL.
- Mỗi (event, endpoint) một delivery unique + job, ≤ 12 lần thử, không theo chuyển hướng, chặn địa chỉ nội bộ, timeout 10 giây; lịch sử giữ 30 ngày; `jobs retry` gửi lại thật.

### media
- Thư viện media công khai, tách `files` (chủ dự án); nội dung `media/<item>/<version>` qua `Storage`. Permission `media.read` / `.write` / `.purge` theo nút; item có `org_id`, thư mục và nhãn cấp khách.
- Thư mục lồng nhau (gốc = UUID toàn 0 để unique chạy trên cả hai database) và nhãn song song (≤ 20 / item, tạo ngầm) (chủ dự án). `If-Match` bắt buộc khi sửa / thay nội dung; thay nội dung giữ ID.
- Loại thật nhận bằng `sniff.rs` tự viết, kích thước bằng `imagesize`. Phục vụ: công khai không cần đăng nhập, `inline` chỉ ảnh raster, CSP sandbox; `?v=` đúng phiên bản cache 1 năm `immutable`.
- Ảnh thu nhỏ bằng job `media.make_variants` (`image`), rộng `AUTOXIDE_MEDIA_IMAGE_WIDTHS` (`320,640,1280,1920`), JPEG 82 / PNG khi trong suốt, kèm WebP (`webp` / libwebp, chất lượng 80) qua `&format=webp` + `webp_url`; ảnh > 40 triệu pixel không làm (chủ dự án). Không chọn định dạng theo `Accept`.
- AVIF chỉ khi build `--features avif` (`ravif` Rust thuần) và `AUTOXIDE_MEDIA_AVIF=true` (thiếu feature thì không khởi động); `&format=avif`, `avif_url`.
- MCP `media.upload` base64 ≤ 1 MiB; không "tải từ URL" (SSRF) (chủ dự án). Thùng rác `AUTOXIDE_MEDIA_TRASH_DAYS` (30). `api::Media::find_many` (≤ 500 ID, một query) cho module khác.
- "Thiếu alt" = ảnh có alt trống, không `decorative`; `alt` theo ngôn ngữ ở bảng riêng.

### content — bài, trang
- Tên `content`, tiền tố `content.` (chủ dự án). Nháp (`content_entries`) tách bản công khai (`content_published`); công khai chỉ đọc bản công khai. Hẹn giờ là `content_schedules`, lỗi nghiệp vụ → `failed`, không retry.
- Trang có cha, đường dẫn lồng, `move` riêng (chủ dự án); bài phẳng dưới `AUTOXIDE_CONTENT_POST_PATH_PREFIX` (`blog`). Mỗi bản dịch một bản ghi, bài / trang không fallback ngôn ngữ.
- Backend tính `path` (không kèm tiền tố ngôn ngữ, website tự quyết), website tra `GET /public/resolve`; `ETag` của `resolve` là SHA-256 của JSON trả về. Đổi đường dẫn tự tạo 301, gỡ → 410; chuyển hướng tay chỉ trỏ mục cùng ngôn ngữ; từ chối `\` trong URL / đường dẫn. Revision là ảnh chụp đầy đủ, khôi phục thành nháp.
- `If-Match` bắt buộc cho sửa / xoá / đổi trạng thái. Thân `rich` là JSON ProseMirror kiểm theo allowlist, không lưu HTML. Tác giả là hồ sơ riêng của `content`. Không foreign key, kể cả trong module.
- Công khai dưới `/api/v1/content/public/…`, `public, no-cache` + `ETag`; trả `featured_media`, `body_media`. Preview token HMAC (`AUTOXIDE_CONTENT_PREVIEW_SECRET`, thiếu thì tắt); xem trước chỉ lộ media công khai.
- Danh mục / thẻ chỉ công khai khi có bài đang hiện mang nó, không thì 404 `content.term_not_found`. Gắn danh mục / tác giả cho mục đang công khai cần `content.publish`; website làm mới cache theo event `content.term_changed` / `content.author_changed`. Đăng ký `content.entry`, `content.term` vào sổ đối tượng.
- Mẫu trang pháp lý (12 khoá × `en` / `vi`) điền từ `compliance::api::LegalProfiles`, tạo nháp qua `POST /content/templates/{key}/drafts`.

### content — trang khối, giao diện
- Thân `layout` nằm trong cột `body`, chỉ cho trang; kiểm từ chối mặc định (≤ 500 khối, sâu 6, 256 KB). `PUT` hay `PATCH` (JSON Patch tự viết) `/entries/{id}/layout`, bắt buộc `If-Match`.
- 18 khối nền `content.*`; màu là token theme, ảnh là ID `media`; popup thu email bắt buộc `consent_text` + `policy_link`. Chân trang pháp lý `compliance.legal_footer` do `content` tự gắn ngoài bố cục.
- Đọc công khai trả `blocks_data` (mỗi loại khối một lần, hạn 2 giây, lỗi → `null`); khu dùng chung (không lồng) chèn nội dung hiện tại; trang mẫu theo ngành nhúng binary, khách cài vào bảng của mình.
- Theme: 19 token phẳng, font trong danh sách có dấu tiếng Việt, chỉ lưu phần ghi đè theo nút, tương phản AA chỉ cảnh báo; permission `content.themes.manage`. Chủ đề theo lịch (`once` / `daily` / `weekly`, múi giờ website) chọn đúng một bản.
- `GET /public/site` (token, header / footer, `legal_footer`, `extensions`) cache bộ nhớ tới `min(30 giây, mốc đổi chủ đề)`.
- Loại nội dung tự định nghĩa: mục `kind = custom` trên bảng mục sẵn có, trường qua đích con `content.type.<key>` của kernel; ≤ 50 loại / khách; lọc công khai theo index của bản đăng.
- Sức khoẻ website chạy theo yêu cầu (≤ 1 lần / giờ) và hằng ngày; đếm 404 theo ngày không lưu người xem, chỉ gợi ý chuyển hướng, không tự tạo.

### menus
- Menu website là module `menus`, không gộp menu quản trị (chủ dự án). Mục có đúng một đích: `url` (từ chối `//host`), đối tượng của sổ đối tượng, hoặc nhóm; ≤ 4 cấp, 200 mục.
- `/api/v1/menus` (`menus.read` / `.manage`), `PUT` thay cả cây, bắt buộc `If-Match`; mỗi website một menu cùng `key`.
- `GET /api/v1/menus/public/{key}` bỏ mục không còn công khai; cache bộ nhớ theo khách `AUTOXIDE_MENUS_PUBLIC_CACHE_SECONDS` (60), không nghe event đổi tên.

### forms
- Định nghĩa có ảnh chụp phiên bản trường, bài đọc theo phiên bản của nó; trạng thái `open` / `closed`; lỗi câu trả lời là `validation_failed`, `data.<key>`. `If-Match` khi sửa / xoá form, sửa bài.
- Gửi công khai: `allowed_origins` rỗng = mọi nơi; bằng chứng đồng ý máy chủ tự lấy chữ từ định nghĩa; trùng 24 giờ → spam; luôn 201; giới hạn 10 / giờ / IP, 5 / giờ / email, thân 64 KiB.
- Mail báo quản trị viên qua event của chính module (spam không báo). Job dọn: spam 30 ngày, bài theo `retention_days` (mặc định giữ mãi), IP 90 ngày.
- CSV tự viết chống công thức. Xuất lớn bằng job, một bản chạy mỗi form (409 `forms.export_in_progress`), link ký HMAC theo khách, file giữ 24 giờ, xoá theo email xoá file; không có MCP cho xuất.

### newsletter
- Người đăng ký không gắn tài khoản, mọi yêu cầu dữ liệu theo email; xoá giữ dòng danh sách chặn.
- Đăng ký công khai luôn 202 và chỉ xếp job (chống đo thời gian); nghi ngờ, đã huỷ hay chưa xác nhận đều buộc xác nhận qua mail; ≤ 3 mail xác nhận / địa chỉ / ngày.
- Token huỷ riêng cho từng mail, không hết hạn; huỷ một chạm RFC 8058 nhận thân bất kỳ (ngoại lệ `ValidJson`), luôn 200.
- Gửi: job `prepare` rồi `send` theo lô (`AUTOXIDE_NEWSLETTER_BATCH_SIZE` 100), nhận dòng bằng `UPDATE` có điều kiện, nhiều nhất một lần; `campaigns.run` chặn job cũ.
- Hard bounce / khiếu nại chặn ngay, soft bounce tới 3 thì chặn. Chiến dịch tự động cho bài mới nghe `content.entry_published` bằng tên, một chiến dịch / bài / danh sách.
- Thư quảng cáo: nhãn `[QC]`, ≤ 3 / địa chỉ / ngày; lúc gửi luôn hỏi sổ đồng ý của `compliance`, không xác nhận thì không gửi (địa chỉ người gửi: xem phần pháp luật).
- Chiến dịch `format` `static` / `template` (biến giới hạn); `body_html` không làm sạch — giao diện hiện trong `<iframe sandbox>`.
- Permission `newsletter.read` / `.manage` / `.send` / `.export` / `.subscribe`; `If-Match` cho sửa / xoá list, campaign, `send`, `schedule`. Không biến cấu hình nào bắt buộc; thiếu thì chức năng đó 503.

### comments
- Hai cấp (trả lời gắn vào gốc); số đếm đổi cùng transaction; trạng thái `pending` / `published` / `rejected` / `spam` / `deleted`.
- Pipeline kiểm duyệt thứ tự cố định, từ cấm so theo từ trọn không dấu. Chế độ `pre` / `first_time` / `post`; "đã từng được duyệt" chỉ theo tài khoản, không bao giờ theo email.
- Xác thực tài khoản đăng nội dung (NĐ 147/2024 — cần đối chiếu) qua `PostingVerifier` do `compliance` cung cấp.
- Hỏi đáp sản phẩm dựng trên `comments`; nhãn tác giả tính lúc ghi; tiêu đề đích chỉ hiện khi đích công khai.
- Câu trả lời công khai chỉ nói `published` hay `pending`; khách sửa / xoá bằng `edit_token` trong thân (`POST …/delete`).
- `format` `text` / `markdown`; `body_html` tự dựng theo allowlist trên `pulldown-cmark`, không `ammonia`, ảnh thành chữ.
- Tên so bằng `name_key` (Kirin / Hy Lạp giống Latin đổi sang Latin), chặn ký tự vô hình và trộn bảng chữ.
- Mail báo trả lời cần xác minh từng bình luận, token huỷ riêng từng mail. Xoá dữ liệu là xoá mềm giữ luồng; job dọn chỉ xoá bài chưa từng hiện.

### notifications
- Module nền luôn bật, trait `Notifier`; được dùng `autoxide_auth::api`.
- Nhóm `security` / `transactional` / `marketing`; tin quảng cáo kiểm đồng ý lúc xếp và trước khi gửi; khung giờ và nhãn là quy tắc có ngày hiệu lực trong `modules/compliance/rules/vn.json`.
- Kênh qua trait kernel (`Mailer`, `SmsSender`, `ZnsSender`, `WebPushSender`, `MobilePushSender`); bộ nối thật chờ khoá nhà cung cấp — dừng hỏi chủ dự án. `provider.not_configured` = kênh chưa bật (`skipped`, không thử lại).
- Mẫu: mẫu khách đã xuất bản → mặc định i18n; khách soạn có nháp / xuất bản / quay lại; mẫu hỏng lúc gửi dùng mặc định; gửi thử chỉ tới chính người gọi. Email trong khung MJML (`mrml`) kèm chữ thuần; xuất bản chỉ qua REST.

### SMS mã một lần
- Câu SMS mang mã là cấu hình theo khách `<module>.sms_template.<tin>`, `{code}` đúng một lần, gửi nguyên văn — vì template đăng ký với nhà mạng.
- Xác thực số điện thoại gửi SMS đồng bộ ngoài transaction, không qua job (mã không nằm trong hàng đợi).

### address, analytics, ghi âm
- Module `address` giữ danh mục hành chính VN sau sáp nhập (34 tỉnh, 3.321 xã, không cấp huyện), dùng chung mọi khách; mọi module cần địa chỉ dùng `api::AdministrativeUnits` (chủ dự án).
- Bộ dữ liệu từ provinces.open-api.vn nhúng binary (chủ dự án cho phép), nhập bằng `autoxide task address.import`; tên cần chắc pháp lý thì đối chiếu văn bản gốc.
- `analytics` không cookie (chủ dự án): khoá phiên HMAC với khoá ngày ngẫu nhiên bị xoá khi qua ngày, không lưu IP / user agent; gắn người chỉ khi đồng ý; chỉ `analytics.read`.
- Bản ghi âm còn ở nhà cung cấp mà bộ nối đang tắt: xoá theo yêu cầu báo 503; xoá tài khoản không trả lỗi cho event mà giao job dọn theo hạn — vì bên nhận lỗi chặn mọi module sau.

## Tiền, thuế, chứng từ

### Tiền và thời gian
- Tiền là `Money { minor: i64, currency }` (mã ISO 4217 đang lưu hành), lưu hai cột `<tên>_minor` + `<tên>_currency` (chủ dự án). JSON `{"amount": "<chuỗi số nguyên>", "currency"}` — chuỗi vì JavaScript hỏng số > 2⁵³.
- Phép tính có kiểm (`money.overflow`, `money.currency_mismatch`, không `Ord`); chia bằng `allocate` / `split` theo phần dư lớn nhất, tổng các phần luôn bằng số gốc.
- Thuế, chiết khấu, tỉ giá tính bằng `rust_decimal` qua `autoxide_kernel::decimal`, lưu dạng chữ chuẩn hoá; mỗi chỗ đổi về `Money` nêu rõ `Rounding`, không mặc định ngầm; không bao giờ qua `f64` (chủ dự án). Ngoại lệ duy nhất: ô số XLSX xuất ra (ghi số khi |x| < 2^53, lớn hơn ghi chữ).
- Thời điểm lưu UTC (chủ dự án); ngày thuế, ngày lập hoá đơn, ngày ghi sổ mặc định theo `TaxEngine::tax_date`: múi giờ của vùng thuế (gói `vn`: `Asia/Ho_Chi_Minh`) thắng `organizations.timezone` của nút, cuối cùng UTC — vì luật VN tính ngày theo giờ VN (NĐ 123/2020/NĐ-CP Điều 9 sửa bởi NĐ 70/2025/NĐ-CP — cần đối chiếu).

### Engine thuế (`tax`)
- Biểu thuế, quy tắc thuế là dữ liệu có ngày hiệu lực `[from, to)` trong gói (`modules/tax/packs/vn.json`, mỗi dòng `legal_basis`); luật đổi thì nhập gói `version` lớn hơn (tự nhập gói đi kèm hằng giờ, hoặc `POST /tax/packs`). Dòng chứng từ lưu ảnh chụp thuế suất lúc giao dịch. Doctor cảnh báo thuế suất sắp hết hạn.
- Thuế mỗi nhóm thuế suất tính trên tổng nhóm, `HalfUp` một lần rồi chia về dòng; tầng sau tính trên giá + thuế tầng trước. Không có thuế suất → `tax.rate_missing`, không đoán. `exempt` (không chịu thuế) khác 0%.
- Giá đã gồm thuế giữ bốn bất biến ở nhóm và dòng: thuế ≥ 0; thuế danh nghĩa 0 ra đúng 0; chưa thuế + Σ thuế = số tiền dòng; chưa thuế ≥ 0. Phần lệch làm tròn dồn vào tầng theo phần trăm cuối có thuế dương, không bao giờ ra âm; thuế theo đơn vị giữ đúng đơn giá × số lượng, chia về dòng theo số lượng. Không chia được → `range`. Vì thuế trên hoá đơn điện tử phải không âm và khớp tổng (NĐ 123/2020 sửa bởi NĐ 70/2025, TT 32/2025/TT-BTC — cách làm tròn từng dòng cần đối chiếu).
- Gói từ chối `per_unit` âm, thuế suất ngoài 0–1000%, khấu trừ thay ngoài 0–100%.
- Chế độ thuế theo hồ sơ của nút bán gần nhất: `vat_credit` → hoá đơn GTGT; `vat_direct` / `household` → hoá đơn bán hàng, không tầng GTGT trên dòng; `exempt` → không thuế, vẫn khuyên hoá đơn bán hàng; không có hồ sơ → `vat_credit`. Người bán tự đặt `orders.invoice_kind` thì thắng (log cảnh báo). Loại đúng cho từng ca không chịu thuế cần đối chiếu (NĐ 123/2020 Điều 8).
- Mã số thuế nhận 10, 13 (`10-3`), 12 số (số định danh cá nhân, TT 86/2024/TT-BTC — cần đối chiếu). Khấu trừ thay chỉ cho chế độ khai trong gói (hộ kinh doanh).
- Số thuế GTGT tổng hợp chỉ để tham khảo, cần người có chuyên môn thuế đối chiếu.
- `buyer_kind` của `TaxQuoteRequest` / `POST /tax/quote` giữ lại nhưng chỉ để thông tin: ghi vào `snapshot`, không đổi thuế suất hay loại hoá đơn. Tới 02/12/2026 chỉ một luật GTGT theo loại người mua không biểu diễn được bằng việc người bán chọn nhóm thuế cho dòng (mục dưới). Các ca phụ thuộc người mua còn lại người bán xử lý bằng nhóm thuế: 0% cho hàng bán cho tổ chức, cá nhân ở nước ngoài và tiêu dùng ngoài Việt Nam, cho tổ chức trong khu phi thuế quan, bán tại khu cách ly cho người đã làm thủ tục xuất cảnh, xuất khẩu tại chỗ (Luật 48/2024/QH15 Điều 9 khoản 1 điểm a, b sửa bởi Luật 90/2025/QH15, hiệu lực 01/7/2025), trừ các ca điểm d (xăng dầu, ô tô bán vào khu phi thuế quan…) — chọn `vat.zero` hay nhóm thường; hàng bán cho cơ sở khác để xuất khẩu không chịu TTĐB (Luật 66/2025/QH15 — cần đối chiếu điều) — chọn nhóm không có tầng TTĐB. Không phụ thuộc người mua: thuế suất 0 / 5 / 10% và danh mục không chịu thuế theo hàng hoá (Điều 5, 9 — văn bản hợp nhất 12/VBHN-VPQH), giảm 2% (NQ 204/2025/QH15, 01/7/2025 – 31/12/2026), khấu trừ thay của sàn theo người bán (Điều 4 khoản 5, NĐ 117/2025). Nhà cung cấp nước ngoài bán cho tổ chức khấu trừ ở Việt Nam thì bên mua nộp thay (Điều 4 khoản 4) — ngoài phạm vi báo giá của người bán trong nước. Thông tin người mua trên hoá đơn là việc của `invoices` (`buyer.kind` / `buyer.tax_code`), không phải engine thuế: mã số thuế bắt buộc khi người mua là cơ sở kinh doanh có mã, và người mua (kể cả người tiêu dùng) đưa mã số thuế / số định danh cá nhân thì phải ghi (NĐ 123/2020 Điều 10 khoản 5 sửa bởi điểm a khoản 7 Điều 1 NĐ 70/2025, hiệu lực 01/6/2025); hoá đơn máy tính tiền ghi người mua khi họ yêu cầu (NĐ 123/2020 Điều 11 khoản 3 điểm b sửa bởi khoản 8 Điều 1 NĐ 70/2025) — cần đối chiếu văn bản gốc.
- Luật theo loại người mua còn thiếu (lộ trình): từ 01/01/2026 người bán là doanh nghiệp, hợp tác xã, liên hiệp hợp tác xã nộp GTGT theo phương pháp khấu trừ, mua sản phẩm trồng trọt, rừng trồng, chăn nuôi, thuỷ sản chưa chế biến / chỉ sơ chế thông thường rồi bán cho doanh nghiệp, hợp tác xã, liên hiệp hợp tác xã khác thì không phải kê khai, tính nộp GTGT (vẫn khấu trừ đầu vào); bán cho hộ, cá nhân kinh doanh và mọi tổ chức, cá nhân khác (người tiêu dùng, cơ quan nhà nước, đơn vị sự nghiệp…) thì 5%; người bán ở khâu thương mại nộp theo phương pháp trực tiếp thì 1% doanh thu, không theo người mua (Luật 48/2024/QH15 Điều 5 khoản 1 đoạn 2 sửa bởi điểm a khoản 1 Điều 1 Luật 149/2025/QH15, hiệu lực 01/01/2026; Điều 9 khoản 2 điểm d; NĐ 181/2025/NĐ-CP Điều 4 khoản 1b thêm bởi NĐ 359/2025/NĐ-CP, hiệu lực 01/01/2026 — cần đối chiếu văn bản gốc). Từ 01/7 tới 31/12/2025 là 5% cho mọi người mua. Gói `vn` chưa có nhóm thuế này và chưa có cách giải tạm đúng: `vat.reduced_5` đúng khi bán cho người không thuộc ngoại lệ, sai (thu thừa 5%) khi bán cho doanh nghiệp từ 2026; `vat.exempt` / `vat.zero` sai nhãn hoá đơn. Ký hiệu trên hoá đơn ("KKKNT" theo chuẩn dữ liệu hoá đơn điện tử) cần đối chiếu văn bản gốc / người có chuyên môn pháp lý.

### Gói `vn` — căn cứ (cần đối chiếu văn bản gốc)
- GTGT 0 / 5 / 10%; giảm 10% → 8% từ 01/7/2025 tới hết 31/12/2026 (NQ 204/2025/QH15, NĐ 174/2025/NĐ-CP); gia hạn 2027 chưa xác nhận — có thì nhập gói mới. Hàng bị loại khỏi diện giảm từ 01/01/2026 khách tự xếp vào `vat.standard`.
- Luật Thuế GTGT 48/2024/QH15 (Điều 8: thời điểm xác định thuế là lúc chuyển giao quyền sở hữu / hoàn thành dịch vụ); Luật Thuế TTĐB 66/2025/QH15; NĐ 123/2020 sửa bởi NĐ 70/2025 — hết hiệu lực từ 01/7/2026, thay bởi NĐ 254/2026/NĐ-CP (do AI rà, cần đối chiếu); quy tắc `tax_date.time_zone` và `einvoice.cancel_after_submission` của gói còn dẫn văn bản cũ, chưa rà theo NĐ 254.
- Khấu trừ thay của sàn có đặt hàng và thanh toán, cho hộ kinh doanh (gói `vn` bản 5; do AI rà 03/12/2026, cần đối chiếu văn bản gốc / người có chuyên môn pháp lý): 01/7/2025 – 30/6/2026 theo NĐ 117/2025/NĐ-CP Điều 5 khoản 2 (NĐ 68/2026 Điều 11 giữ cơ chế này); từ 01/7/2026 theo NĐ 252/2026/NĐ-CP (ký 30/6/2026) Điều 43, 44 khoản 2 — sàn khấu trừ theo tỉ lệ của luật thuế (GTGT: Luật 48/2024/QH15 Điều 12 khoản 2 điểm b, văn bản hợp nhất 12/VBHN-VPQH; TNCN: Luật 109/2025/QH15 Điều 7 khoản 3), Điều 74 khoản 3 điểm d thay NĐ 117/2025. Tỉ lệ (GTGT + TNCN): hàng hoá 1 + 0,5%, dịch vụ 5 + 2%, sản xuất / vận tải / dịch vụ gắn hàng hoá 3 + 1,5% — không đổi qua mốc; từ 01/7/2026 thêm `other` 2 + 1% và `digital_content` 5 + 5%. Văn bản NĐ 252/2026 đã đọc (bản Công báo), tỉ lệ GTGT đọc ở văn bản hợp nhất trên chinhphu.vn; tỉ lệ TNCN lấy từ bài tổng hợp, chưa đọc bản gốc Luật 109/2025. Chưa đọc được phụ lục NĐ 117/2025: nếu nó có nhóm "khác" (2 + 1%) thì `other` trước 01/7/2026 đang thiếu. `digital_content` nhận ở hồ sơ thuế và `ledger` (`TaxWithheld`). Chưa đưa vào gói: cho thuê tài sản, đại lý bảo hiểm / xổ số / đa cấp (TNCN 5%, cách tính riêng), cá nhân không cư trú.
- Ngưỡng hộ kinh doanh 1 tỷ đ, không phải 500 triệu (gói `vn` bản 5; do AI rà, cần đối chiếu): NĐ 141/2026/NĐ-CP (ký 29/4/2026, hiệu lực 01/01/2026) Điều 1 thay "500 triệu đồng" bằng "01 tỷ đồng" ở Điều 3, 4, 8 khoản 1, 9, 10, 11 khoản 3, 12 khoản 1–2, 17 khoản 4, 18 khoản 3 của NĐ 68/2026/NĐ-CP (hiệu lực 05/3/2026) và sửa Điều 8 khoản 5. Vì hiệu lực lùi về 01/01/2026, ngưỡng 500 triệu của bản 4 chưa từng áp dụng: bản 5 thay hẳn hai quy tắc đó thay vì đóng ngày. `household.tax_free_revenue` = 1 tỷ (gồm đúng 1 tỷ) từ 01/01/2026 — cả kỳ tính thuế 2026 (Luật 109/2025/QH15 áp thu nhập kinh doanh từ kỳ tính thuế 2026); `einvoice.not_required_below` từ 05/3/2026 (ngày NĐ 68 có hiệu lực) với giá trị 1 tỷ + 1 đ vì quy tắc so "nhỏ hơn"; `einvoice.cash_register_required` theo NĐ 70/2025 (từ 1 tỷ) tới 04/3/2026, 05/3 – 30/6/2026 trên 1 tỷ (giá trị 1 tỷ + 1 đ) để khớp NĐ 141, hết từ 01/7/2026 vì NĐ 254/2026/NĐ-CP (hiệu lực 01/7/2026) thay NĐ 123/2020 và NĐ 70/2025, hộ trên 1 tỷ chọn hoá đơn có mã hay máy tính tiền (Điều 6 khoản 1 điểm d). Luật Thuế GTGT (Điều 5 khoản 25) và Luật Thuế TNCN 109/2025 (Điều 7 khoản 1) vẫn ghi 500 triệu; 1 tỷ đến từ nghị định — căn cứ uỷ quyền cần đối chiếu, gói theo nghị định đang áp dụng. Thuế đã nộp / đã bị khấu trừ của năm dưới ngưỡng được bù trừ, hoàn (NĐ 68 Điều 12) — code dùng quy tắc này đi cùng LG-8, sau 1.0.

### Hoá đơn (`invoices`, `orders`)
- Thời điểm lập mặc định `on_delivered` (giao xong = chuyển giao hàng); `on_complete` chỉ khi khách có căn cứ (NĐ 123/2020 Điều 9 sửa bởi NĐ 70/2025 — cần đối chiếu).
- `orders` lập theo lời khuyên của engine: không bắt buộc → không tự lập; không khấu trừ → hoá đơn bán hàng; tại quầy → hoá đơn máy tính tiền; khác → `orders.invoice_kind`.
- Hoá đơn tính thuế theo ngày lập, không ép theo thuế đã chốt lúc đặt (Luật 48/2024 Điều 8); lệch thì trả `differs_from_order: true` và log, không chặn. Điều chỉnh / thay thế tính theo ngày của hoá đơn gốc — cần đối chiếu.
- Dòng có chế độ giá riêng và `fixed_tax` (thuế module nguồn đã tính, vd phí giao): chỉ giữ khi thuế engine > 0 và lệch ≤ 1 đơn vị (tổng các dòng cùng thuế suất cũng ≤ 1), không thì dùng số engine — hoá đơn luôn theo thuế suất ngày lập. Căn cứ NĐ 123/2020 Điều 10 khoản 6 sửa bởi NĐ 70/2025 (hiệu lực 01/6/2025), TT 32/2025/TT-BTC.
- Đơn giá gửi nhà cung cấp hoá đơn điện tử là giá chưa thuế, làm tròn lên, phần dư gửi thành chiết khấu dòng; chứng từ nội bộ giữ đơn giá gốc — cách ghi phần làm tròn cần đối chiếu.
- Số chỉ cấp khi phát hành, trong transaction, không bao giờ nhảy số; phát hành lại trả cùng số. Thiếu dãy của năm lập → `409 invoices.no_active_series`. Số do nhà cung cấp cấp lưu riêng ở `provider_number`, số nội bộ không đổi.
- Phát hành ghi sổ người bán (bên uỷ nhiệm nếu lập thay): Nợ `receivable.customer` / Có `revenue.sales`, `tax.vat_output`; huỷ / thay thế đảo bút toán. Lập thay cần uỷ nhiệm còn hiệu lực.
- Huỷ hoá đơn điện tử đã gửi cơ quan thuế là dữ liệu gói thuế; `vn`: cấm từ 01/6/2025 (tra theo ngày huỷ) → `409 invoices.einvoice_not_cancellable`, hướng sang điều chỉnh / thay thế, không gọi nhà cung cấp; nhà cung cấp không có lệnh huỷ → `409 invoices.einvoice_cancel_unsupported`. Hoá đơn bị cơ quan thuế từ chối huỷ tại chỗ. Core không gửi 04/SS. Căn cứ NĐ 123/2020 Điều 19 sửa bởi NĐ 70/2025 — các ca còn được huỷ và quy định chuyển tiếp cần đối chiếu.
- Lưu 10 năm: `retention_until` = 31/12 năm lập + 10; chứng từ đã phát hành không xoá được (Luật Kế toán 88/2015 Điều 41, NĐ 174/2016 Điều 12 — cần đối chiếu khi năm tài chính lệch năm dương lịch).
- Chứng từ ngoại tệ lưu tỉ giá ngày lập (lấy ngoài transaction); thiếu → `invoices.rate_missing`.
- Mọi phiếu (giao, nhập, thu) là chứng từ của `invoices`, in qua `Invoices::render`; mẫu HTML theo nút → khách → mặc định; PDF bố cục A4 cố định bằng `krilla`.
- Xuất kế toán CSV / XLSX: hồ sơ `generic_journal`, `vn_double_entry` (để ghép cột vào MISA, Fast…), `generic_documents`; số hiệu tài khoản theo `external_code` → `vn-accounts.json` (TT 99/2025/TT-BTC, TT 133/2016/TT-BTC — cần kế toán đối chiếu).

### Dòng tiền và sổ cái (`ledger`)
- Core không bao giờ giữ tiền người mua: tiền chỉ qua đối tác có giấy phép (`PaymentGateway` / `PayoutGateway`); COD, trả góp, cọc, thẻ quà tặng đi qua đối tác có giấy phép hoặc chỉ ghi nghĩa vụ. Ba chế độ theo khách / sàn qua `Ledger::settle`: tự thu (mặc định), thu hộ qua đối tác, chia tại cổng. Vì thu rồi chi lại là trung gian thanh toán cần giấy phép NHNN (NĐ 52/2024/NĐ-CP, TT 40/2024/TT-NHNN) và sàn có thanh toán phải khấu trừ thuế thay (NĐ 117/2025) — cần đối chiếu (chủ dự án).
- Thanh toán nằm trong `ledger` (không có module `payments`); tỉ giá ở `ledger_fx_rates` qua `Ledger::exchange_rate`. VietQR tự viết, `BankFeed` tự khớp; chi trả gọi đối tác sau commit. Đối tác thật cần hợp đồng — dừng hỏi chủ dự án.
- COD không bao giờ về tài khoản nhà vận hành sàn: về tài khoản thu hộ của đối tác có giấy phép hoặc thẳng người bán.
- Giỏ nhiều nút: một mã QR khi cùng đối tác thu hộ, khác chế độ thì `payment_actions[]` mỗi chế độ một mục.
- Một bộ tên tài khoản (`clearing.*`, `payable.seller_held[S]`, `payable.seller_available[S]`, `revenue.*`, `tax.*`), một cơ chế tạm giữ (`ledger_holds`), một hạn thanh toán (`AUTOXIDE_LEDGER_PAYMENT_EXPIRY_MINUTES`, 30). Phí sàn, khấu trừ thay ghi lúc `orders.order_completed`. Số hiệu tài khoản VN là dữ liệu của `ledger` (cần đối chiếu TT 99/2025, TT 133/2016).
- Sổ cái kép chỉ thêm, sửa bằng bút toán đảo; `reference` duy nhất theo module nguồn; giữ khi xoá hẳn khách (Luật Kế toán 88/2015 Điều 41). Module khác ghi sổ luôn qua job xếp cùng transaction. Kỳ là tháng, khoá theo thứ tự, không mở lại; bút toán vào kỳ đã khoá → `ledger.period_closed`. Chuỗi băm niêm phong bút toán, doctor kiểm chuỗi và số dư.
- Tỉ giá có ngày hiệu lực, đã ghi không sửa, cùng ngày `manual` thắng; bút toán ngoại tệ lưu tỉ giá từng dòng, quy đổi tổng một lần rồi chia — cân ở cả hai loại tiền; bút toán đảo dùng tỉ giá gốc (Luật Kế toán 88/2015 Điều 11 — cần đối chiếu).
- Chênh lệch tiền két khi đóng ca ghi sổ ngay vào `suspense.cash_shortage` / `suspense.cash_overage`, bắt buộc lý do; vượt ngưỡng cần người khác duyệt; người quyết nguyên nhân (TK 1381 / 3381, TT 99/2025, TT 133/2016 — cần đối chiếu).

### Thanh toán, đối soát, hoàn tiền
- Không gọi mạng trong transaction: ghi `pending` → commit → gọi đối tác → ghi kết quả; gửi lại cùng `reference` dùng cùng `payment_id`.
- Webhook kiểm chữ ký trên thân thô trước khi lưu (sai → 401), xử lý trong job, không trùng; trạng thái chỉ đi tới. Bút toán ghi trước khi đổi trạng thái, theo `reference` ổn định.
- Đối soát mở mục: `amount_mismatch`, `unknown_in_statement`, `missing_in_statement`, `late_payment`. `match` chỉ khi đúng số (lệch → 409 `ledger.amount_differs`); số lệch chỉ ghi qua `accept_received` của người có `ledger.reconcile`. `ledger.payment_succeeded` mang số thực thu.
- `return_url` thanh toán nhận thêm origin khai ở `ledger.payments.return_origins`; idempotency tính trên URL chuẩn hoá.
- Sandbox: `POST /ledger/payments/{id}/simulate` đi đúng đường webhook, chỉ khi bật `AUTOXIDE_LEDGER_SANDBOX_SIMULATION`, khách sandbox, lượt thu giả (`SANDBOX-`), còn `pending`; mỗi lượt một kết quả — gửi lại cùng kết quả trả lượt thu như hiện có, kết quả khác 409.
- Hoàn tiền giữ chỗ trên số đã thu — hoàn đồng thời không vượt. Kết quả mơ hồ (timeout, `payment.refund_already_sent`, từ chối ở lần gửi lại) → `unknown`: giữ chỗ, không gửi lại, mở `refund_unknown`; chỉ giải bằng `settle-refund` (lệnh AI chờ người duyệt), không bao giờ mời hoàn tay khi chưa rõ. Chỉ từ chối dứt khoát ở lần gửi đầu mới trả giữ chỗ.
- Khoản module nguồn không tính (kỳ đã huỷ, trả hai lần…) tự hoàn qua `refund_unclaimed`, không hoàn hai lần; khoản thu thiếu đã được người đối soát chấp nhận thì không tự hoàn mà mở `late_payment` (`report_unclaimed`) — trừ cọc `bookings` (tự hoàn). Huỷ nguồn thì `cancel_payments` đưa lượt chờ sang `failed`. Tiền không được nằm im (Luật BVQLNTD 19/2023/QH15, hiệu lực 01/7/2024 — thời hạn hoàn cần đối chiếu).

### Thuê bao SaaS (`plans`)
- Vòng đời: chưa trả → `past_due` → `suspended` (chỉ đọc) → `canceled` → hết `retention_days` thì xoá hẳn dữ liệu khách (bảng kế toán giữ lại). Đổi lên gói ngay (proration làm tròn xuống), hạ gói hẹn tới hết kỳ, không hoàn tiền. Chỉ `paid` khi thu đủ.
- Nâng hay hạ gói và tiền bù (kỳ `proration`) đo hai giá trên **chính kỳ đang chạy** `[current_period_start, current_period_end)` theo lịch dương: giá cả kỳ = số chu kỳ trọn của giá trong kỳ (cộng tháng từ mốc đầu kỳ, `interval_count`) × số tiền + phần lẻ theo giây của chu kỳ kế. Giá mới cả kỳ ≥ giá cũ → nâng, áp ngay, thu `(mới − cũ) × giây còn lại / giây của kỳ`; thấp hơn → hạ, hẹn hết kỳ. Phân số nguyên `i128`, làm tròn xuống đơn vị nhỏ nhất, âm thì 0, vượt `i64` thì lỗi. Cùng chu kỳ ra đúng `(mới − cũ) × còn lại / kỳ`; kỳ năm sang giá tháng = 12 × giá tháng (không phụ thuộc tháng mốc); kỳ tháng sang giá năm = giá năm × giây tháng / giây năm (365 / 366). Code: `modules/plans/src/lifecycle/proration.rs`.
- Đổi gói giữ mốc kỳ (khác Stripe, vốn lập kỳ mới và ghi có phần chưa dùng khi đổi chu kỳ): `plans` không có số dư ghi có và không hoàn tiền, giữ mốc thì không mất phần khách đã trả; chu kỳ mới áp từ lần gia hạn. Trả kỳ `proration` không bao giờ dời mốc kỳ; trả khi kỳ đã hết mà kỳ kế có giá: kỳ `renewal` đã trả thì về `active` (bước vòng đời kế gia hạn bằng kỳ đó), chưa trả thì vẫn nợ gia hạn — giữ trạng thái và hạn ân hạn, áp gói / giá kỳ kế (bỏ gói hẹn) như `renew` khi chưa trả, lập kỳ `renewal` để trả. Kỳ `renewal` luôn theo gói / giá áp cho kỳ kế, xét trên dòng thuê bao đã khoá (`change`, `assign` của nhà vận hành, `run_renewals`, `renew` đều khoá thuê bao trước; `mark_paid` cũng khoá thuê bao trước kỳ — một thứ tự khoá): kỳ còn mở mà khác giá thì huỷ (như `void`) và lập lại; đã trả theo giá khác thì `change` và `assign` từ chối 409 `plans.renewal_already_paid` (đổi sau khi kỳ đó bắt đầu), `renew` chỉ cho đúng khoảng đã trả. Kỳ lập lại mang mã `…:renewal:<giá>:<id kỳ>` — không trùng mã kỳ đã huỷ. Giá đích khác tiền tệ giá đang dùng → 409 `plans.currency_mismatch` (không quy đổi tiền tệ), cả khi khách tự đổi lẫn khi nhà vận hành gán (trừ thuê bao đã huỷ, đăng ký lại từ đầu).
- Lượt cấp phát `pending` / `running` không ghi gì quá 1 giờ (`STALE_AFTER`) coi như bỏ dở (tiến trình chạy nó đã chết, vd `autoxide tenant create` bị tắt): `retry` nhận như lượt `failed`, chạy lại lệnh CLI cùng nội dung thì chạy tiếp ngay. Mỗi lần chạy giành lượt bằng `pending` → `running` có điều kiện, và mỗi lần ghi bước chỉ ghi khi lượt còn `running` ở đúng bước và đúng `updated_at` lần ghi trước của nó — lần chạy cũ tỉnh lại sau khi lượt bị nhận thì dừng, không ghi đè.
- Tool `update_plan` là `destructive` (agent chờ người duyệt): thay toàn bộ module / tính năng / hạn mức của gói, bản cũ bị xoá và event `plans.plan_updated` chỉ giữ mã / tên / trạng thái cũ, mọi khách trên gói đổi theo ngay khi hết cache — không phải cập nhật chỉ thêm. REST `PUT /plans/{id}` cùng luật (`approval = "agent"`, nằm trong `RISKY_OPERATIONS`).
- Đổi gói (`POST /subscription/change`, tool `change_subscription`) không có khoá chống trùng: thuê bao đã đúng như lệnh muốn (gói / giá hay gói hẹn, email, add-on) thì không ghi gì, không event, không kỳ tỉ lệ — gọi lại an toàn tự nhiên, tool `idempotent`. Không giữ trường `reference` (từng nhận mà không dùng): khoá chống trùng thật sẽ chặn cả lần đổi lại có chủ ý sau này, mà trạng thái đích đã đủ để gọi lại vô hại; `Idempotency-Key` của REST vẫn dùng được.
- Bên bán là khách vận hành: hoá đơn GTGT ở nút gốc, giá gói đã gồm thuế, nhóm thuế `AUTOXIDE_PLANS_TAX_CATEGORY` (mặc định `vat.standard` — cần đối chiếu nhóm thuế dịch vụ phần mềm). Huỷ kỳ mà hoá đơn không huỷ được → điều chỉnh giảm toàn bộ.
- Mua trong ứng dụng (Apple / Google): kiểm giao dịch với cửa hàng ở máy chủ, một chuỗi thuê bao gắn một khách, thông báo xử lý một lần; cửa hàng giữ tiền, `plans` không lập hoá đơn cho thuê bao này. Bộ nối thật chờ tài khoản của chủ dự án.
- Thuế doanh thu nhận lại từ cửa hàng: nhà cung cấp nước ngoài kê khai (Luật Quản lý thuế 38/2019/QH14 Điều 42 khoản 4, TT 80/2021/TT-BTC Chương IX); có phải lập hoá đơn (NĐ 123/2020) hay không — cần đối chiếu trước khi bán thật.

## Pháp luật và tuân thủ

### Luật thường trực
- Chủ dự án cho người có chuyên môn xác nhận phần pháp lý trước khi chạy thật (chủ dự án).
- Quy tắc pháp lý ở `compliance_rules` (mặt điều khiển, khoá vùng + khoá + phiên bản), chỉ thêm không sửa, mỗi bản có `legal_basis`, `needs_legal_review`. Gói `rules/vn.json` có hiệu lực ngay, tự nhập hằng giờ; gói mới qua `POST /compliance/rules`. Vùng pháp lý của khách là chính sách `jurisdiction` (mặc định `vn`). Thân quy tắc không phải JSON là lỗi.
- Luật đổi thì thêm phiên bản quy tắc mới có ngày hiệu lực, bản cũ vẫn áp cho thời điểm trước. Con số chưa xác nhận bản gốc giữ mức chặt hơn (an toàn cho người dùng). Không kiểm được thì không coi là đã kiểm.
- `compliance` luôn bật, công bố `KycGate`, `AcceptanceGate`, `ConsentLedger`, `ComplianceRules`, `LegalProfiles`, `ComplianceFacts`, `PostingVerifier`, `ComplaintIntake`; module khác chỉ dùng qua đó.

### Định danh người bán (KYC)
- Hồ sơ định danh theo đối tượng (`user`, `org`, `email`, `reference`); nhà cung cấp cắm trait `IdentityVerifier` của kernel (chưa có bộ nối thật, chỉ duyệt tay giấy tờ). Callback kiểm chữ ký trên thân thô trước khi lưu. Duyệt tay cần người đăng nhập, không nhận API key. Trùng số giấy tờ đã xác thực → chờ duyệt. Hết hạn theo `valid_days` và theo hạn giấy tờ.
- Lưu tối thiểu: kết quả, mã tham chiếu, tên, băm + 4 số cuối giấy tờ; không lưu ảnh khuôn mặt, sinh trắc, số giấy tờ đầy đủ; callback thô xoá sau `AUTOXIDE_COMPLIANCE_KYC_CALLBACK_RETENTION_DAYS` (90) (Luật BVDLCN 91/2025/QH15).
- Hồ sơ ghi đủ mục NĐ 248/2026/NĐ-CP Điều 18 (cá nhân: họ tên, ngày sinh, số định danh; tổ chức / hộ: tên, trụ sở, số định danh, người đại diện; người nước ngoài: hộ chiếu còn hạn ≥ 6 tháng tính từ lúc xét duyệt), bắt buộc từ 01/01/2027 (Điều 52) qua quy tắc `kyc.required_activities` v2. Thiếu mục chỉ chặn bán (`compliance.kyc_required`), không hạ `verified`.
- Trên sàn (`kernel.business_model = marketplace`): `catalog` chặn mở bán hàng của nút chưa định danh (nút sở hữu hoặc nút cha trừ gốc); hàng của chính sàn (nút gốc) không hỏi. Thiếu `compliance` → `catalog.seller_verification_unavailable` (403). Hàng đang bán của người bán hết hạn / bị thu hồi định danh, hay khi khách mới thành sàn / quy tắc tới ngày áp dụng, chuyển `inactive` (theo event và job hằng ngày); không tự bật lại. Cửa hàng độc lập không bị hỏi. Quy tắc bật `sell` từ 01/7/2026, sớm hơn ngày áp dụng — hướng an toàn. Căn cứ Luật TMĐT 122/2025/QH15 Điều 17 (hiệu lực 01/7/2026), NĐ 248/2026 Điều 18 — cần đối chiếu.
- Khách tự đăng ký gói `requires_kyc` phải định danh trước khi cấp phát; nhân sự không cấp phát thẳng gói đó.

### Văn bản pháp lý và đồng ý
- Văn bản pháp lý có phiên bản, bản đã đăng không đổi (băm SHA-256); chấp nhận ghi phiên bản, băm, kênh, IP băm, user agent; `requires_reacceptance` chặn tới khi chấp nhận bản mới. Bảng văn bản, chấp nhận, đồng ý giữ lại khi xoá khách (Luật Giao dịch điện tử 20/2023/QH15).
- Khách tự đăng ký chấp nhận điều khoản lúc xác nhận email, phiên bản do `compliance` quyết (không nhận từ client).
- Sổ đồng ý theo (đối tượng, mục đích, phạm vi, kênh), mỗi lần đổi thêm bằng chứng (câu đã hiển thị + phiên bản); rút ở phạm vi rộng hơn sau thời điểm đồng ý thắng. Email / số điện thoại khoá bằng SHA-256 (Luật 91/2025, NĐ 356/2025).
- Mã theo dõi quảng cáo: khách chỉ điền mã ID của nhà cung cấp có sẵn, không dán script; máy chủ không trả mã của nhóm chưa đồng ý — mặc định không tải gì trước khi đồng ý đúng nhóm (cách hiểu chặt; cookie đo lường có cần đồng ý không còn chưa chắc) (chủ dự án). Bằng chứng đồng ý cookie giữ theo `privacy.consent_proof_days`; đổi nhà cung cấp / nhóm thì tăng `policy_version` và hỏi lại. Gửi chuyển đổi từ máy chủ tới nền tảng quảng cáo ngoài phạm vi. Căn cứ Luật 91/2025, NĐ 356/2025 (chuyển dữ liệu ra nước ngoài), Luật BVQLNTD 19/2023 — cần đối chiếu.

### Dữ liệu cá nhân
- Căn cứ (cần đối chiếu): Luật BVDLCN 91/2025/QH15 và NĐ 356/2025/NĐ-CP (hiệu lực 01/01/2026, thay NĐ 13/2023); Luật An ninh mạng 116/2025/QH15 (hiệu lực 01/7/2026) và nghị định hướng dẫn (NĐ 333/2026 thay NĐ 53/2022 — chưa xác nhận).
- Sổ mục đích = quy tắc `privacy.default_purposes` ∪ mục khách thêm / ghi đè, có bên nhận (tên, nước); nhà cung cấp mã theo dõi đang bật tự vào bên nhận.
- Mỗi module khai thời hạn lưu qua `Manifest::retention()` (loại dữ liệu, giữ bao lâu); quy tắc `privacy.retention_limits` là mặc định thận trọng, không phải số của luật; chỉ dữ liệu `accounting` được giữ mãi.
- Nơi lưu theo khách: `data_residency` (ISO 3166-1); đặt yêu cầu hay dời khách sang placement không đáp ứng bị chặn (`tenant_residency_violation`).
- Sự cố: hạn báo cáo = lúc phát hiện + `privacy.incident.report_within_hours` (72 giờ); nhắc ở các mốc và mốc hạn, mỗi mốc một lần; bản nháp thông báo từ mẫu cố định (không AI). Cơ quan nhận và mẫu báo cáo chưa chắc.
- Xuất / xoá dữ liệu người dùng tự bấm chạy ngay, không duyệt; sổ yêu cầu của chủ thể chỉ cho yêu cầu qua kênh khác. Hạn trả lời 72 giờ (chặt hơn 2 ngày làm việc); hạn thực hiện theo ngày thường: rút đồng ý / hạn chế / phản đối 15 ngày, xem / sửa 10 ngày, xoá 20 ngày (quy tắc `privacy.subject_requests` v3, NĐ 356/2025 Điều 5) — ngày thường hay ngày làm việc và ca có bên thứ ba cần đối chiếu.
- Đăng ký khách tự làm: dòng `expired` / `rejected` xoá sau 30 ngày; thư có token gửi qua `Mailer`, không qua `Notifier` (nhật ký gửi giữ 90 ngày).
- Chứng từ không theo `USER_DELETED`; người mua cá nhân được ẩn danh khi hết hạn lưu 10 năm. Bản lưu trữ chứng từ + sổ (có manifest SHA-256) ghi ngoài thư mục khách, tạo trước khi xoá chứng từ của khách đã xoá; chứng từ còn hạn không bao giờ bị chạm; sổ cái của khách đã xoá giữ nguyên (Luật Kế toán 88/2015 Điều 41, NĐ 174/2016 Điều 12, Luật 91/2025 + NĐ 356/2025 — cần đối chiếu).

### Website TMĐT với Bộ Công Thương
- Website bán hàng phải thông báo (logo xanh "Đã thông báo"), sàn / trung gian phải đăng ký (logo đỏ "Đã đăng ký"); công khai thông tin chủ sở hữu, điều kiện giao dịch chung, chính sách vận chuyển, thanh toán, đổi trả, kiểm hàng, bảo vệ thông tin cá nhân, khiếu nại. Căn cứ: trước 01/7/2026 NĐ 52/2013 sửa bởi NĐ 85/2021; từ 01/7/2026 Luật TMĐT 122/2025/QH15 và NĐ 248/2026/NĐ-CP (thay hai NĐ trên, Điều 52 khoản 3). Website đã xác nhận trước 01/7/2026 hoạt động theo nội dung cũ đến hết 30/6/2027 và sửa đổi, bổ sung hồ sơ trong thời gian đó (Điều 53); xác thực điện tử người bán, người livestream từ 01/01/2027 (Điều 52 khoản 2). Website bán hàng: UBND cấp tỉnh xác nhận thông báo (Điều 23, 24 khoản 5); sàn / trung gian: đăng ký Bộ Công Thương (Điều 25); nộp qua online.gov.vn (Điều 45 khoản 1). Mẫu logo sau NĐ 248 chưa xác nhận — giữ logo online.gov.vn.
- Danh sách kiểm là dữ liệu có phiên bản (`moit.checklist.sales` / `.platform`, v3 từ 01/7/2026 thay v2 cùng ngày, mọi mục `needs_legal_review`); bộ hồ sơ dựng tờ khai, nháp đề án, nháp quy chế. Nộp và cập nhật trạng thái / logo làm tay (không có API công khai); đoạn mã logo chỉ nhận đúng một `<a>` bọc một `<img>` tới miền trong quy tắc. Doctor chỉ cảnh báo.
- v3 thêm mục NĐ 248/2026 dạng `manual` kèm `hint` lấy từ dữ liệu (core trung lập ngành: chỉ nhắc, không dựng tính năng xếp hạng / điểm thưởng / báo cáo): công khai tiêu chí ưu tiên hiển thị khi dùng thuật toán (Điều 11), quy tắc điểm thưởng — không quy đổi rút tiền mặt (Điều 10 khoản 3), báo cáo năm trước 15/02 qua online.gov.vn (Điều 22 khoản 1, Mẫu 08 website bán hàng / 09–11 nền tảng), báo cáo tháng trước ngày 15 cho nền tảng số lớn (Điều 22 khoản 2, chỉ ở `.platform`), hạn chuyển tiếp 30/6/2027 (Điều 53). Do AI rà ngày 03/12/2026 từ bản toàn văn đăng lại (hethongphapluat.com) và luatvietnam.vn, chưa có bản công báo — cần đối chiếu văn bản gốc / người có chuyên môn pháp lý (theo quyết định chủ dự án 03/12: pháp lý chưa có chuyên gia thì agent tự quyết và giữ nhãn này).
- "Bán trước khi thông báo website": chỉ gắn nhãn "bắt buộc theo luật" và `doctor` cảnh báo, không chặn; mức chặn là dữ liệu quy tắc (`sell_before_done`), đổi sang `block` bằng quyết định mới khi văn bản gốc được đối chiếu (NĐ 52/2013 sửa bởi NĐ 85/2021 — cần đối chiếu văn bản gốc).

### Người tiêu dùng, vụ việc, sở hữu trí tuệ
- Ẩn đánh giá chỉ với lý do quy tắc `moderation.hide_reasons` cho phép (`ModerationPolicy` ở kernel; `orders` hỏi trước khi ẩn, mã khách tự thêm bị từ chối); không có quy tắc thì không giới hạn. Vì luật cấm ẩn đánh giá trái quy định (Luật BVQLNTD 19/2023/QH15, NĐ 55/2024/NĐ-CP, hiệu lực 01/7/2024 — cần đối chiếu điều cụ thể). `comments` chưa dùng chính sách này.
- Kênh khiếu nại là vụ việc `consumer_complaint`; công khai liên hệ, hạn xử lý (`cases.deadlines`, mặc định 7 ngày làm việc — cần đối chiếu) và điều kiện giao dịch chung (văn bản `general_conditions`, chấp nhận lúc thanh toán).
- Báo vi phạm sở hữu trí tuệ / hàng giả và yêu cầu của cơ quan là vụ việc; hạn tính theo ngày làm việc giờ VN (`cases.deadlines`, ngày lễ nhập tay mỗi năm). Yêu cầu của cơ quan ẩn đích ngay, hạn 24 giờ; báo `ip_infringement` / `counterfeit` chỉ tự ẩn khi khách bật `cases.auto_restrict` (mặc định không). Ẩn đích qua event kernel `TARGET_RESTRICTED` / `TARGET_RESTORED`; nội dung bị ẩn trả 451. Quyết định và cung cấp thông tin cho cơ quan cần phiên người (không có tool MCP); cung cấp thông tin chỉ lưu tên trường. Căn cứ Luật TMĐT 2025, Luật SHTT, NĐ 85/2021, Luật 91/2025 — thời hạn xử lý bên tư cần đối chiếu.

### Khuyến mại, thư quảng cáo, hoá đơn điện tử
- Hạn mức khuyến mại là dữ liệu có ngày hiệu lực; không có hạn mức hiệu lực → không cho bật; chưa ghi nhận đã thông báo cho từng nơi nhận → chặn bật (miễn phí giao cũng phải thông báo). Mặc định thận trọng: giảm giá tối đa 50% giá ngay trước khuyến mại, 120 ngày / năm (từ 01/12/2024, NĐ 128/2024), 45 ngày / chương trình; chương trình tập trung quốc gia 100%; quà tặng 50%. Căn cứ: NĐ 81/2018 Điều 6, 7, TT 39/2025/TT-BCT; từ 26/6/2026 NĐ 239/2026/NĐ-CP bãi bỏ Điều 6, 7 và giao Bộ Công Thương — chưa có thông tư mới nên giữ số cũ, cần đối chiếu. Số ngày đếm theo giờ VN.
- Thư quảng cáo phải ghi tên, địa chỉ người gửi và cách từ chối (NĐ 91/2020/NĐ-CP, hiệu lực 01/10/2020 — cần đối chiếu điều khoản): địa chỉ lấy `newsletter.postal_address` → hồ sơ pháp lý của khách → biến chung; trống cả ba thì không gửi.
- Bộ nối SePay eInvoice (thử nghiệm): gửi và phát hành ngay, `reference_code` = ID chứng từ (gửi lại không tạo hoá đơn thứ hai), ký hiệu lấy từ SePay; chỉ VND, hoá đơn GTGT và bán hàng, thuế suất 0 / 5 / 8 / 10% và không chịu thuế; không huỷ được, sai sót xử lý bằng thay thế / điều chỉnh. Autoxide chỉ chuyển dữ liệu chứng từ, không sửa tiền hay thuế; người bán chịu trách nhiệm nội dung hoá đơn. Căn cứ (cần đối chiếu): Luật Quản lý thuế 38/2019/QH14 Điều 89–92; NĐ 123/2020 (hiệu lực 01/7/2022) sửa bởi NĐ 70/2025 (hiệu lực 01/6/2025) Điều 9, 10, 19; TT 78/2021/TT-BTC và TT 32/2025/TT-BTC (hiệu lực 01/6/2025) — phần TT 78 còn hiệu lực cần đối chiếu.

## Thương mại

### Chung
- Mỗi module thương mại một crate để khách chỉ bật cái cần: `catalog`, `inventory`, `promotions`, `shipping`, `orders` (gồm giỏ), `customers`, `support`, `bookings`, `conversations`; `marketplace`, `channels`, `affiliate` tạm dừng tới sau 1.0 (chủ dự án).
- Nhất quán giữa module bằng giữ chỗ có hạn theo mã tham chiếu → xác nhận → trả lại; không transaction xuyên module.
- Kiểu trong `api` là `#[non_exhaustive]` kèm hàm dựng; hàm trait nhận `&TenantContext`; hàm trait mới có cài mặc định để bản giả ở module khác không phải sửa.
- Bên nghe event của module khác: lỗi nghiệp vụ (4xx) chỉ log `warn` và coi như xong, lỗi hệ thống (5xx) để giao lại; bên nhận tính lại từ trạng thái hay chống trùng bằng unique.
- Người mua không có permission: `/me/…` chỉ cần đăng nhập và chỉ chạm dữ liệu của chính người gọi.
- Đầu vào hàng có trần (món ≤ 10 tấn, cạnh ≤ 10 km, SL ≤ 10 triệu; tổng một vận đơn ≤ 1 000 tấn); vượt → 422, tràn tiền → `money.overflow`, không bão hoà.

### Bộ nối nhà cung cấp thật
- Bộ nối đầu tiên: SePay, MoMo (thanh toán), Giao Hàng Nhanh, eSMS, SePay eInvoice (chủ dự án).
- SePay là `BankFeed` (tiền vào thẳng tài khoản khách, `ledger` tự khớp VietQR), không phải cổng; webhook bắt buộc HMAC hoặc API key, chưa cấu hình thì từ chối; kéo bổ sung qua API v2; mã chống trùng giống nhau dù qua webhook hay API.
- MoMo là `PaymentGateway` ví (API v2): `orderId` = ID thanh toán trong sổ; IPN về URL riêng của khách, kết quả chưa cuối bị từ chối; khi không rõ lần gọi trước thì báo lỗi rõ, không đoán "đã xong"; chỉ VND.
- GHN dùng tài khoản hãng của `shipping`; địa chỉ gửi theo tên, mô hình hai cấp; GHN không ký webhook nên token ngẫu nhiên trong địa chỉ + `ShopID` khớp là xác thực.
- eSMS chỉ gửi OTP và tin chăm sóc khách hàng; tin quảng cáo bị từ chối (NĐ 91/2020, không né phân loại); chưa nhận callback.
- Cổng mặc định theo khách: `ledger.payments.default_provider`.

### catalog
- Dòng giá chỉ thêm; giá hiệu lực = dòng `valid_from` mới nhất còn hạn; lịch sử giá là dòng thật để đọc "giá ngay trước khuyến mại".
- Chọn bảng giá: nút gần nhất → công ty → nhóm khách → kênh → thị trường → `priority` lớn → `id`; mỗi biến thể lấy từ bảng đầu tiên có giá (chủ dự án).
- Bảng giá suy ra một tầng (% + số cộng, rồi làm tròn giá đẹp), ghi thành dòng giá thật bằng job, không tính lúc đọc (chủ dự án).
- Đổi giá hàng loạt có xem trước, duyệt (`catalog.prices.approve`, tuỳ chọn bắt người thứ hai), hẹn giờ; giá dưới sàn `block` không ghi. Sàn giá theo tiền tệ, giá vốn lấy từ `inventory.cost_changed` (chủ dự án).
- Đọc công khai qua bảng dẫn xuất `catalog_storefront_entries` (giá min / max, giá gạch, giá sau giảm, cột sắp) có index; job dựng lại xếp cùng transaction với mọi thay đổi ảnh hưởng, tính lại từ đầu.
- Website thấy sản phẩm của nút mình, nút trên và nút dưới (người bán); chỉ trả sản phẩm có bản dịch ở ngôn ngữ hỏi; số đếm bộ lọc là endpoint riêng `/public/products/facets`.
- `readiness` một giá trị: `restricted` → `missing_attributes` → `missing_documents` → `ready`; mở bán tính lại tại chỗ. Quy tắc hàng cấm / có điều kiện là dữ liệu dùng chung nạp từ `data/vn/restrictions.json` (cần đối chiếu văn bản gốc).
- Luật "VND + gồm thuế" và kiểm nhóm thuế chỉ áp khi nút có hồ sơ thuế VN.
- Mô tả là chữ thuần, không HTML; thương hiệu là thuộc tính `brand`; khác biệt giữa biến thể là thuộc tính theo biến thể — không cột gắn ngành.
- Gợi ý tìm: trait `SuggestSource` ở kernel, module góp bằng `StartContext::contribute::<dyn SuggestSource>`; nguồn lỗi bị bỏ qua.
- Giá giảm tự động vào storefront qua `SalePriceSource` do `promotions` cắm; `ListingGate` do module sàn cắm, hỏi ngoài transaction trước khi mở bán.
- Số bán / "mua cùng" có một nguồn: từ `orders.order_completed`, cửa sổ 90 ngày, tính lại hằng ngày; điểm đánh giá nhận tổng hiện tại và ghi đè. Sản phẩm tương tự tính sẵn trong job (12 mỗi sản phẩm).
- Nhập CSV: thân là chính file, job chạy qua service của REST với quyền người yêu cầu, khớp theo SKU, SKU mới thành nháp.
- AI chỉ tạo nháp gắn `ai_assisted` (mô tả, SEO, sản phẩm từ ảnh qua `Media::ai_image`); nhóm thuế luôn do người chọn.
- Hàng số: file chép vào nơi lưu của khách; quyền tải phát theo event đơn đã trả, thu hồi khi huỷ / hoàn; link ký HMAC theo khách, sống ngắn.
- Khối trang (`product_grid`, `product_card`, `collection`) đọc đúng đường công khai, một lần đọc cho cả trang; không khối nào ghi giá / ngày / suất vào props.

### inventory
- Dòng tồn có `on_hand` và `available`, chỉ đổi bằng `rows::adjust`; `on_hand` không âm, `available` được âm (bán khi hết, đặt trước).
- Sổ biến động chỉ thêm; sửa sai bằng dòng điều chỉnh có lý do.
- Giá vốn bình quân gia quyền theo dòng tồn (biến thể × kho), số nguyên `i128`, làm tròn nửa lên; đi theo hàng khi chuyển kho.
- Giữ chỗ: đọc số khả dụng, chọn kho (một kho trước, chia chỉ khi `allow_split`), trừ bằng `UPDATE` có điều kiện, hụt thì chọn lại tối đa 4 lần; không savepoint. Mọi chuyển trạng thái chỗ giữ khoá dòng chỗ giữ trước.
- Kiểm kê ghi chênh lệch vào tồn hiện tại, không ghi đè, không khoá kho.
- Đặt trước: suất đếm bằng `UPDATE` có trần; hàng về chia theo thứ tự đặt bằng job tính lại từ trạng thái.
- Lô chọn lúc xuất theo FEFO rồi hàng không gắn lô, không bao giờ lấy lô hết hạn; serial đổi trạng thái bằng `UPDATE` có điều kiện.
- Phiếu nhập ghi sổ cái (Nợ `inventory.stock` / Có `payable.supplier`) vào sổ của nút mua hàng bằng job.
- Tình trạng công khai tính đúng như giữ chỗ; biến thể không có / ẩn bị bỏ qua.
- Báo có hàng lại: đồng ý riêng, vãng lai xác nhận hai bước, tin giao dịch, mỗi đợt một lần.

### promotions
- Bốn khái niệm: `promotion` = luật (đến tay qua `automatic` / `code` / `voucher`); coupon = mã ai có cũng dùng; voucher = quyền một lần trong ví của đúng một tài khoản; thẻ quà tặng = cách thanh toán, không phải khuyến mại (chủ dự án).
- Ba lớp `product` / `order` / `shipping`, `exclusivity`, `combines_with`; cộng dồn `priority` (mặc định) hay `best_for_buyer` (so có giới hạn); ghi ai trả tiền giảm (chủ dự án).
- Thứ tự tính cố định, tất định: lớp → trần pháp luật → sàn giá → chia người trả; phần trăm tính trên tổng dòng làm tròn `HalfUp`; vượt trần thì cắt khoản áp sau; thiếu giá tham chiếu thì không giảm.
- Trần 50% giá ngay trước khuyến mại; trên sàn cộng mọi khoản giảm rồi so trần — cần đối chiếu (chủ dự án).
- `evaluate` chạy trong bộ nhớ trên chỉ mục chương trình đang chạy; danh sách không chạy luật; bộ đếm chỉ đổi khi `reserve` bằng `UPDATE` có điều kiện (chủ dự án).
- `ends_at` bắt buộc; thông báo theo nơi nhận (`promotions_notices`); `activation-check` không ghi.
- Khoá người mua (tài khoản, khoá số, khoá địa chỉ) cho mọi giỏ; chương trình có hạn mức mỗi người từ chối giỏ không có khoá. `first_order` = chưa có đơn không bị huỷ.
- Ví voucher là dữ liệu cá nhân: có trong xuất dữ liệu, xoá tài khoản thu hồi voucher chưa dùng.

### shipping
- Công bố `ShippingRates`, `AddressBook`, `CarrierRegistry`; không phụ thuộc `orders` (qua event).
- Địa chỉ nước ngoài dùng chung kiểu `Address` + `postal_code`; địa chỉ VN cần module `address`.
- Cân quy đổi số nguyên; vùng có tỉnh thắng vùng cả nước; phương thức kế thừa theo cây.
- Phí trong báo giá đã gồm VAT; `orders` tách dòng thuế theo `tax_category` (một chỗ tính thuế).
- Ngày giao theo lịch giao IANA, ngày nghỉ khách tự nhập; nhận tại cửa hàng lùi tới giờ mở cửa của nút (chưa khai thì 08:00–21:00).
- Tài khoản hãng mã hoá AEAD; trạng thái vận đơn chỉ đi tới; đặt hãng giữa hai transaction, vận đơn kẹt hỏi hãng trước khi đặt lại.
- Webhook kiểm chữ ký trên thân thô, ghi nguyên văn vào inbox, trả 202, xử lý bằng job; chỉ khớp vận đơn đặt qua đúng tài khoản hãng nhận webhook.
- COD chỉ ghi nghĩa vụ sổ cái; số COD đúng là của yêu cầu giao; đối soát bằng bảng kê CSV chung, chênh lệch giải quyết bằng danh sách lý do.
- Trả lời tự động về vận đơn cho `support` chỉ cho chủ đơn; câu mẫu bọc `answer_text!`.

### orders
- Một hàm báo giá cho giỏ, đặt hàng, quầy; giá không bao giờ nhận từ client; chỉ `catalog` bắt buộc, module khác thiếu thì bỏ bước.
- `quote_token` so số tiền người mua thấy; lệch → `orders.quote_changed`.
- Giỏ vãng lai bằng header `Cart-Token`, xem đơn vãng lai bằng `Order-Token` (không dùng `Authorization`); chỉ lưu băm.
- Đặt hàng chống trùng theo `Idempotency-Key` + dấu vân tay; ID đơn = mã giữ chỗ; số đơn theo khách.
- Máy trạng thái là chỗ duy nhất đổi `status`; chuyển tay bắt buộc `If-Match`.
- Chính sách theo nút là cài đặt kế thừa `orders.*` (không bảng riêng), gồm `acceptance_hours` (0 = tự xác nhận), hạn huỷ, hạn trả, COD, thời điểm / loại hoá đơn, đặt trước.
- Doanh thu ghi khi giao; `orders` là nguồn doanh thu duy nhất, hoá đơn chỉ là chứng từ (`booked_by_source`).
- Một đường hoàn tiền cho mọi nguồn; không vượt đã thu; qua cổng hay `manual`; bút toán đảo.
- Trả hàng: tiền hoàn tính lúc nhận hàng bằng hàm thuần, phí giao chỉ hoàn khi lỗi người bán, không bao giờ đòi thêm; hoá đơn điều chỉnh qua `Invoices::adjust`.
- Đặt trước phải đồng ý điều kiện; dời ngày được huỷ miễn phí; trả trước một phần qua cài đặt `orders.preorder_advance`, phần còn lại qua link của `ledger`.
- Khoá liên hệ theo khách (`SecretKey::phone_key`) là định danh người mua dùng chung cho chống bom hàng, `customers`, khuyến mại; không lưu số cho thống kê.
- Đánh giá đặt ở `orders` (cần dữ liệu đã nhận hàng); ẩn chỉ qua kiểm duyệt có lý do `legal`; phiếu "hữu ích" không có chiều ngược; tóm tắt AI chỉ công khai khi duyệt (chủ dự án).
- Chống bom hàng COD: quy tắc có ngày hiệu lực, mặc định không bật.
- Báo cáo bán hàng truy vấn thẳng có index, chưa có bảng tổng hợp tới khi đo thấy cần.
- Bán tại quầy: ca, tổng thu = tổng đơn, chênh lệch két cần lý do, vượt ngưỡng thì người khác duyệt.
- Trả góp chỉ qua đối tác; bảo hành mở khi giao xong; tender (điểm, thẻ) giữ lúc đặt.
- Event đơn mang `buyer_key`, `goods_paid` (tiền hàng sau giảm, gồm thuế, không phí giao, trừ tender) để module khác khỏi đọc bảng.

### customers
- Nhận diện theo khoá số điện thoại; gắn vào tài khoản chỉ khi số đã xác thực.
- Tổng chi / số đơn dựng từ event, chịu nhận lại.
- Liên hệ trả về đã che; xem đủ cần `customers.contact.reveal`, mỗi lần ghi audit.
- Nhóm theo quy tắc dịch thành điều kiện SQL.
- Điểm tính trên tiền người mua thực trả cho hàng (sau giảm, gồm thuế, không phí giao, không phần trả bằng điểm / thẻ, trừ hoàn); cố định. Tích khi đơn hoàn tất, lô có hạn; nghĩa vụ điểm ở sổ của nút gốc; hoàn tiền thu hồi điểm chưa tiêu.
- Thẻ quà tặng / số dư: tắt mặc định hai lớp (biến người vận hành + tính năng gói), khép kín trong khách phát hành, không đường rút / chuyển / nạp tiền mặt; chỉ đếm lần tra sai; trả bằng thẻ cần đăng nhập. Cần đối chiếu NĐ 52/2024 trước khi bật.
- Nhắc giỏ bỏ dở, báo yêu thích giảm giá là tin quảng cáo: chỉ khi có đồng ý, kiểm lại trước khi gửi, dừng khi rút đồng ý.
- Giới thiệu bạn: chặn tự giới thiệu cùng số / email; thưởng khi đơn đầu hoàn tất, thu hồi khi hoàn.
- Xoá tài khoản: bỏ trường cá nhân và dữ liệu hành vi, giữ số tổng ẩn danh.

### support
- Phiếu cho người mua có tài khoản và vãng lai (OTP); liên lạc vãng lai lưu chuẩn hoá, response che, event không mang liên lạc.
- Chính sách hỗ trợ là một văn bản JSON theo nút, gồm giờ làm; SLA mặc định theo ưu tiên.
- Nhóm nhân viên riêng; chia vòng chỉ cho người còn quyền trả lời ở nút (hỏi qua kernel, không phụ thuộc `auth`).
- Khiếu nại luật định ở `compliance` (`ComplaintIntake`), tranh chấp ở `marketplace`, trả hàng ở `orders` (chủ dự án).
- Huy hiệu người bán chỉ từ chỉ số có dữ liệu thật; không có chat với người bán ở core.

### conversations
- Chỉ người mua có tài khoản; một cuộc mở mỗi (người mua, nút, bản ghi); thu hồi trong 2 phút, không sửa tin.
- Che liên hệ ngoài sàn là cài đặt theo nút, che lúc lưu.
- Trả lời tự động dùng của `support`; hạn lưu 365 ngày.
- Gọi điện qua hợp đồng `VoiceProvider` ở kernel; ghi âm tắt mặc định và cần người mua xác nhận; số gọi lại chỉ là số đã xác thực; bộ nối thật chờ tài khoản chủ dự án.

### bookings
- Ô giờ 5 phút có unique chống đặt trùng; giờ chào theo lưới 15 phút.
- Cache giờ trống bằng HTTP, không trong bộ nhớ máy chủ.
- Cọc qua `ledger`: chỉ xác nhận khi số thực thu đủ; thu thiếu thì hoàn số đã thu.
- Không lưu thông tin sức khoẻ; dịch vụ là bản ghi riêng, gắn `catalog` chỉ giữ ID.

## Vận hành và hiệu năng

### Cấu hình
- Đọc từ biến môi trường và `.env` (biến thật thắng, rỗng = không đặt).
- Mọi biến có mặc định dùng được trừ secret; không đặt gì thì chạy SQLite ở `data/autoxide.sqlite`. Lỗi cấu hình gom báo một lượt, không lộ secret, thoát mã 2.
- Không có biến "chế độ" kiểu `APP_ENV`: mỗi hành vi một biến. Log và thông báo CLI viết tiếng Anh.

### Log, số đo, trace
- Log `tracing` ra stderr (chữ hay JSON), mỗi request một dòng mang request id, không ghi query.
- `/metrics` tắt mặc định, vì không có xác thực; `AUTOXIDE_HTTP_METRICS_ADDRESS` đưa nó sang port riêng.
- Nhãn số đo không dùng `tenant`, `tenant_id`, `org_id`, `user_id` (gate `metric-labels`); route dùng mẫu route.
- Trace OTLP chỉ qua `http://`; cần TLS thì chạy collector cạnh máy chủ. Vì TLS kéo `aws-lc-rs` xung đột `ring`.
- Metrics và log qua OTLP gửi tới cùng collector của trace, mặc định tắt (`AUTOXIDE_OTEL_METRICS`, `AUTOXIDE_OTEL_LOGS`; tên `AUTOXIDE_` vì biến chuẩn `OTEL_*_EXPORTER` mặc định là bật); Prometheus `/metrics` giữ nguyên. Metrics qua cầu nối tự viết `metrics` → OpenTelemetry (`crates/host/src/metrics/otlp.rs`, không thêm crate); log qua `opentelemetry-appender-tracing` (cầu nối chính thức), bỏ log của chính bộ gửi để không lặp vô hạn.
- Job và event lưu `traceparent` của span lúc xếp / ghi (cột `traceparent` từ `telemetry::trace_context_migration`, module nêu rõ bảng job / event của mình — không đoán theo tên, vì `analytics_events` là bảng nghiệp vụ); lần chạy / lượt giao là span con. Kernel biết bảng nào có cột bằng cách đọc schema thật ở `Modules::check_records` (như sổ bảng cấp khách); bảng chưa có cột, hay xuất trace tắt, thì không ghi, không đọc — không lỗi.
- Nhật ký request theo khách (`kernel_request_log`): chỉ request đã xác thực, đường dẫn mẫu, không thân / header xác thực / query; ghi bất đồng bộ qua hàng đợi bộ nhớ có giới hạn; hạn `AUTOXIDE_REQUEST_LOG_DAYS` (14, `0` tắt). Lần đọc thành công theo `AUTOXIDE_REQUEST_LOG_READS` (`auto` mặc định: bỏ khi database của khách là SQLite, giữ trên Postgres; `all`; `none`); lệnh ghi, lỗi và tool MCP luôn ghi — vì trên SQLite mỗi dòng nhật ký xếp hàng chung một bên ghi với lệnh ghi thật. Đọc qua `GET /kernel/devtools/requests` (`kernel.devtools.read`).

### Giám sát
- Gauge tồn đọng job / event / pool (`job::backlog`) chỉ chạy ở tiến trình việc nền khi bật `/metrics`, quá 50 database gộp vào `other`; cảnh báo dùng `max without(instance)`.
- `GET /api/v1/kernel/ops/backlog` và tool `kernel.ops_backlog` chỉ cho nhân sự khách nền tảng (`kernel.ops.read`), vì số liệu gồm mọi khách trên database.
- Luật cảnh báo và dashboard viết tay ở `deploy/`, mỗi cảnh báo có `action`; gate `deploy-metrics` đòi tên số đo có thật. Sổ tay sự cố ở `docs/DEPLOY.md`.

### Chẩn đoán, tắt máy, nền tảng
- `autoxide doctor [--json]` kiểm lần lượt, bước nền hỏng thì bước sau `skipped`; module khai `StartContext::check`; không đổi dữ liệu thật, không gọi dịch vụ tốn tiền. Cảnh báo (không chặn) bản database ngoài danh sách, SQLite thiếu QPSG, backup quá cũ.
- Binary `autoxide` dùng jemalloc (`tikv-jemallocator`, `#[global_allocator]` trong `crates/app/src/main.rs`; không có cho Windows MSVC); kernel và module không chọn bộ cấp phát — binary của người viết module tự chọn. Vì bộ cấp phát glibc tranh lock giữa các thread: đo `auth/me` 64 kết nối, SQLite 2 175 → 4 519 request/s, Postgres 1 983 → 3 698 (`docs/BENCHMARKS.md`).
- Không gộp các lớp middleware `from_fn` hay bớt span tracing khi chưa đo được lợi: cả chồng lớp chung + máy chủ HTTP + span chỉ ~0,1 ms CPU mỗi request (`/health/live`), log `info` so với `warn` chênh trong nhiễu.
- Khi dừng: `/health/ready` 503 trong `AUTOXIDE_HTTP_DRAIN_SECONDS` (mặc định 0) rồi graceful shutdown.
- Cam kết ở `docs/COMPATIBILITY.md`: PostgreSQL 16 trở lên còn được hãng bảo trì, SQLite ≥ 3.45, amd64 + arm64, Linux / macOS / Windows; CI Postgres 16 mọi PR, 16, 18 và 19 trên `main`; `compose.yml` dùng 19.
- SQLite build với `SQLITE_ENABLE_QPSG` (`.cargo/config.toml`), có test chặn build thiếu cờ; kết nối ghi chạy `PRAGMA optimize` lúc mở và đóng. Vì thiếu chúng SQLite biên dịch lại câu và chọn sai index.
- Lệnh quản trị của module khai qua `StartContext::task`, chạy `autoxide task <module>.<lệnh> tên=giá_trị` (mã thoát 0 / 64 / 1 / 2), chỉ gọi service.

### Backup và khôi phục
- Job `kernel.backup` mỗi `AUTOXIDE_BACKUP_INTERVAL_HOURS` (24) backup mọi database vào nơi lưu file chung, giữ `AUTOXIDE_BACKUP_KEEP` (7) bản; mặc định không chép file (sao bucket ra nơi khác). Không có endpoint HTTP chạy backup.
- RPO / RTO chỉ ghi ở `docs/DEPLOY.md` theo từng cách triển khai; diễn tập khôi phục là test e2e trong gate trên cả hai database, gồm khách có database và kho file riêng.

### HTTP
- Lớp cache của kernel: request có `Authorization` / `Cookie` không bao giờ `public`; đọc công khai handler đặt `public, no-cache` thành `s-maxage=<AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS>` (60) + ETag.
- Nén trong app (gzip, brotli mức 1, chỉ chữ ≥ 1 KiB), ETag giữ mạnh; `AUTOXIDE_HTTP_COMPRESSION=false` khi proxy đã nén.

### Hiệu năng truy vấn
- Số đo ở `docs/BENCHMARKS.md`; bộ đo `cargo bench -p autoxide-notes` qua toàn bộ request, gate chỉ biên dịch.
- Đếm câu SQL bằng `app.statements(…)` của testkit; đường nóng giữ bằng test "cùng số câu khi số bản ghi tăng"; tra theo lô thay vì từng ID.
- Module ghi nhiều dòng bằng `INSERT` nhiều dòng, lô 200, vì giữ transaction ghi ngắn.
- Không thêm index chưa đo được lợi; không dùng index chỉ một database có. Xác thực mỗi request giữ câu đọc tuần tự (song song đo thấy chậm hơn).
- Bộ phát event và worker mỗi giây hỏi một câu `EXISTS` gộp mỗi database rồi chỉ đọc bảng có việc; không giãn nhịp, không LISTEN/NOTIFY.
- Tìm chữ công khai của `content` dùng chỉ mục đảo bằng bảng thường (giống nhau trên hai database), khớp theo từ / tiền tố, tối đa 1 000 bài mới nhất, hạn 2 s (quá → 503), trần đồng thời theo pool đọc (hết → 429). Module khác cần thì đưa mẫu này lên kernel.
- Tìm theo ý nghĩa duyệt hết vector bằng SIMD, chia nhiều nhân trong `spawn_blocking`, có cờ huỷ; chưa dùng `f16` / `int8` / ANN tới khi đo được cần.

## Quy trình, gate, lộ trình

### Nhánh, merge, giao việc
- Phiên điều phối đọc diff, gọi kiểm độc lập khi cần, gộp từng việc ngay khi đọc xong, không chờ cả chuỗi (chủ dự án).
- `develop` → `main` bằng một PR bật auto-merge (merge commit), 1–2 lần mỗi ngày; không ai ngồi chờ CI — ruleset "Protect main" bắt check `ci-ok` xanh nên GitHub chỉ gộp khi CI xanh. Đỏ thì sửa trên `develop`, push lại. Không push thẳng `main` (chủ dự án).
- File sinh tự động (`docs/openapi.json`, `docs/mcp-tools.json`, `.env.example`, SDK) và đánh dấu `docs/ROADMAP.md` khai `merge=generated`: không gộp tay, phiên điều phối sinh lại một lần lúc gộp.
- Các phiên song song không sửa cùng file; gom theo cụm việc để ít xung đột.
- Effort khi giao việc: trung bình kể cả việc cơ học; cao cho bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly khách, đồng thời, migration và mọi lần kiểm độc lập (chủ dự án).
- Giữ phiên con sống: giao chuỗi 3–5 việc liên tiếp trong cùng module / cụm module bằng tin nhắn; đóng khi hết chuỗi hay đầy ngữ cảnh. Mỗi lời giao vẫn phải tự đủ bối cảnh (chủ dự án).
- Lời giao bảo phiên con tự `git fetch origin develop && git checkout -b <nhánh> origin/develop`, vì phiên tạo kèm nhánh `develop` từng đứng im (chủ dự án).
- Phiên module cần sửa `crates/kernel` / `crates/testkit` thì dừng, báo; điều phối giao việc kernel riêng, gộp trước. Lời giao nêu cả điều KHÔNG làm; phình phạm vi thì dừng báo (chủ dự án).
- Kiểm độc lập bắt buộc (tới 1.0) cho thay đổi chạm xác thực / phân quyền / bảo mật, tiền, thuế, chứng từ, dữ liệu cá nhân, cách ly dữ liệu giữa khách, migration xoá dữ liệu: agent khác chỉ đọc code, nhận hợp đồng và bất biến (không nhận kết luận của tác giả), cố dựng phản ví dụ; lỗi chặn sửa rồi kiểm lại. Còn lại (kernel thường, test, tài liệu, CI) dựa CI xanh (chủ dự án).
- Mỗi worktree biên dịch tốn ~25–30 GB đĩa; tính cả đĩa khi chọn số agent (chủ dự án).
- Không ngồi chờ test: chạy ở nền, trong lúc chờ chỉ đọc / chuẩn bị, không sửa file gate đang đọc.

### Gate trên máy
- Gate nhanh khi `GATE_LOCAL=on` so với mốc xanh gần nhất (`refs/autoxide/quick-green`, chưa có thì `origin/main`); dùng nextest khi có (chủ dự án).
- Khi `off`, clippy bỏ khi không chạm Rust; `tsc` chạy khi cần (chủ dự án).
- Chỉ sửa mô tả PR thì sửa qua API, không push (chủ dự án).
- Gate chạy `renice -n 10`, `CARGO_INCREMENTAL=0`; `target/` vượt `GATE_TARGET_MAX_GB` (40) thì dọn incremental rồi `cargo clean` (`0` tắt).
- Gate chặn file mới chưa theo dõi (không gitignore) sinh ra trong lúc chạy — test không được ghi vào cây mã nguồn.
- `tsc --noEmit` cho SDK và ví dụ hướng dẫn chạy khi có Node và khi SDK / `openapi.json` / `docs/guides` / `xtask/src/sdk.rs` / `gate.sh` đổi; không có Node thì bỏ và in rõ; `npm ci` lại khi `package-lock.json` đổi.
- gitleaks quét lịch sử đi tới được từ HEAD, thay đổi staged / unstaged và file untracked không gitignore; image ghim digest ở dòng `FROM` của `.github/gitleaks/Dockerfile` (gate và CI đọc cùng dòng, Dependabot nâng); `cloud-setup.sh` ghim binary cùng phiên bản.
- Các mảnh `./gate.sh --pr`, `--only lint|build|sqlite|postgres|example|avif`, `--archive`, `--shard k/n` cộng lại đúng bằng gate đầy đủ.

### CI (GitHub Actions)
- CI chạy ở PR và push `main` (push `develop` không chạy) (chủ dự án).
- PR thường chạy bản nhanh (`scripts/ci-full-run.sh` quyết): lint, build test, test SQLite và Postgres, SDK TypeScript, workflows, secrets, DCO, giấy phép, REUSE, luật cảnh báo; bỏ semver, test nâng cấp, dựng image, MCP OAuth, `stable-signatures`, MSRV, ví dụ module ngoài, AVIF (chủ dự án).
- Chạy đủ khi push `main`, chạy tay, tag, PR phát hành (đổi `version`) hay PR mang nhãn `full-ci`; thay đổi chạm migration, dạng dữ liệu hay phụ thuộc thì gắn `full-ci` (chủ dự án).
- PR chỉ test crate bị sửa + crate phụ thuộc (`cargo xtask test-filter`, không doc-test) trên SQLite và PostgreSQL 16; push `main` chạy mọi test trên SQLite, PostgreSQL 16 và 18 kèm doc-test.
- Build test một lần thành archive nextest (`--only build`), shard chỉ tải về chạy (`--partition count:k/n`); gate đầy đủ chia SQLite 4 + Postgres 6 (+6 bản 18); PR tính số shard theo test được chọn (tối đa SQLite 4, Postgres 8); không test nào được chọn thì bỏ job `tests`; danh sách test lạ thì đỏ (fail-closed).
- Archive CI build thư viện ngoài `opt-level = 0` (`GATE_DEPS_OPT_LEVEL`) vì build ngắn hơn bù được test chậm hơn; job `build tests` dùng sccache (fail-open khi cache hỏng) và mold.
- PR không chạm Rust (mọi file khớp `scripts/rust-free-paths.txt`, đọc bằng `scripts/rust-changed.sh`) bỏ clippy, build và test ở mức bước; luật `rust-free-paths` của `xtask check` giữ danh sách đúng; nghi ngờ thì chạy.
- Job `plan` của `ci.yml` quyết một lần job nào chạy; bỏ job ở mức `if:` để không xin máy; không lọc bằng `paths:` ở trigger (kẹt check).
- Check gộp (`gate (PostgreSQL …)`, `ci-ok`) chạy `always()`; bị huỷ vì đã có commit mới thì thoát 0 kèm notice, còn lại vẫn đỏ.
- Bài diễn tập khôi phục (`restore_drill*`) ở PR chỉ chạy khi PR chạm sao lưu / khôi phục / lưu file / migration / file build chung; push `main` luôn chạy.
- CodeQL chạy ở PR; bỏ qua code chỉ dùng cho test (`paths-ignore`: `crates/app/src/e2e`, `crates/testkit`, `tests/`, `tests.rs`, `*_tests.rs`), nên code test mới đặt ở file test riêng. PR không chạm Rust tải SARIF rỗng cho `/language:rust` thay vì quét (chủ dự án).
- Workflow theo lịch (`property.yml`, `audit.yml`) đỏ thì tự mở issue, xanh lại thì đóng.
- Cache `rust-cache` chỉ `main` ghi; `concurrency.cancel-in-progress` chỉ cho PR.
- Mọi `uses:` ghim SHA kèm comment phiên bản; công cụ cài qua `taiki-e/install-action` ghi phiên bản; image nền ghim digest; mọi workflow `permissions: contents: read`, `persist-credentials: false`, giá trị ngữ cảnh vào `run:` qua `env:`, không `pull_request_target`; job `workflows` chạy zizmor + actionlint.
- Dependabot: cargo, npm, github-actions, docker, docker-compose; mỗi loại một nhóm; cooldown 7 ngày (trừ security updates); bỏ qua `p256` ≥ 0.14 tới khi `webauthn_rp` nâng theo (chủ dự án).
- Workflow chỉ chạy khi repo công khai (`if: !github.event.repository.private`), vì runner repo riêng tư tính phí.

### Phát hành
- `auto-release.yml` thấy CI push `main` xanh, `version` mới và mục `## [X.Y.Z]` trong CHANGELOG thì tạo tag và gọi Release bằng `workflow_dispatch` (chủ dự án).
- Phiên bản: SemVer, một số cho cả workspace, `0.x` tới khi chủ dự án tuyên bố 1.0; bản thử chỉ dạng `X.Y.Z-rc.N` (pre-release, không thẻ `X.Y` / `latest`); mở rc và lên 1.0 do chủ dự án quyết.
- Mảnh changelog theo Keep a Changelog, gạch đầu dòng tiếng Anh.
- Image ghcr.io `linux/amd64` + `linux/arm64` (máy ARM gốc), chứng thực, SBOM; thẻ `X.Y.Z`, `X.Y`; chỉ bản chính thức cao nhất nhận `latest`. Workflow "Release image (existing tag)" đăng image cho tag cũ.
- Ký không khoá (Sigstore OIDC): chứng thực SLSA + SBOM + chữ ký cosign cho image; binary, gói SDK, SBOM có chứng thực và `SHA256SUMS` ký bằng `cosign sign-blob`; cách kiểm ở `docs/VERIFYING.md`.
- Binary phát hành: Linux x86_64 / aarch64 (lấy từ image), macOS arm64 / x86_64, Windows x86_64 (job `native` của release gọi `native-binaries.yml`, không chặn phát hành; chạy thử không tag bằng `native-dry-run.yml`); chưa ký chứng chỉ Apple / Microsoft (cần chứng chỉ trả phí của chủ dự án).
- Mỗi bản kèm `THIRD-PARTY-LICENSES.html` (`cargo-about`, cùng danh sách giấy phép với `deny.toml`) trong tarball, image và Release; SDK npm không có `dependencies`.
- Test nâng cấp từ bản trước (`cargo xtask upgrade-test`, Docker image của tag cũ, cùng database và `data/`; ma trận `previous` / `oldest` × sqlite / postgres) chạy ở CI bản đủ và trước phát hành, ngoài gate.
- `publish-check` (`cargo package`) chạy trên PR phát hành; chờ nó xanh rồi mới merge PR phát hành.
- Website tài liệu: mdBook dựng tĩnh từ Markdown có sẵn, mỗi tag một thư mục `/vX.Y.Z/<en|vi>/` + `/latest/`, đẩy nhánh `gh-pages`; bật Pages là việc của chủ dự án.
- Đăng gói từ `release.yml` sau job `publish` (trang Release đã có), chỉ trên tag: job `npm` (`@autoxide/sdk`, đúng tarball đã đính kèm Release, `--provenance`), `pypi` (`autoxide-sdk`, wheel + sdist, `pypa/gh-action-pypi-publish`), `crates-io` (`cargo publish --workspace --no-verify`, build thử đã do `publish-check` lo). Mỗi job một GitHub environment (`npm`, `pypi`, `crates-io`), chỉ `id-token: write`; Trusted Publishing (OIDC) là đường chính, secret `NPM_TOKEN` / `CARGO_REGISTRY_TOKEN` (cấp repo hay environment) chỉ cho lần đầu (npm và crates.io chỉ gắn Trusted Publishing cho gói đã có; PyPI có "pending publisher"), xoá sau đó. Chạy lại an toàn: phiên bản đã đăng thì bỏ qua; crates.io giới hạn crate mới thì job chờ 10 phút rồi thử tiếp. Bản thử: npm dist-tag `next`; bản vá dòng cũ: `release-X.Y`. Đăng gói lần đầu ở bản 1.0: ba job chỉ chạy khi biến repository `PUBLISH_PACKAGES` = `true` (mặc định tắt, job skipped) (chủ dự án chốt đăng 03/12).
- Kho gói khác, App Store… chờ tài khoản / secret của chủ dự án: dừng hỏi (chủ dự án).

### Test và build
- `TestDatabase::run`: SQLite file tạm hay Postgres `CREATE DATABASE` riêng, tự dọn bản sót > 1 giờ; testkit chép database mẫu đã migrate (khoá theo migration + binary test), `TEST_DATABASE_TEMPLATE=off` để tắt, `TestAppBuilder::empty_database()` khi cần migrate từ trống.
- Testkit `TestRequest::send` kiểm mọi response với OpenAPI (bộ kiểm JSON Schema tự viết); `.unchecked()` chỉ cho test cố ý lệch.
- Postgres trong test: tối đa 16 test cùng lúc, chia suất theo số test (tối thiểu `min(số test, 4)`), `max_connections` ≥ 300.
- Profile: dev `debug = "line-tables-only"`, thư viện ngoài `debug = false`, `opt-level = 1` (`argon2`, `blake2` = 3); release `strip = "symbols"`, `lto = "thin"`, `codegen-units = 1`, `overflow-checks = true` (tràn số thành lỗi 500 thay vì sai lặng lẽ), không `panic = "abort"`.
- Không dùng cargo-hakari; `cargo test -p` lẻ build lại thư viện vì hợp feature khác — `test-affected` build cả workspace rồi chọn test (trừ khi chỉ crate công cụ bị ảnh hưởng).
- Property test bằng `proptest` (stable, cạnh hàm, 256 ca trong gate, 20 000 ca hằng đêm ở `property.yml`); đích nhận dữ liệu ngoài phải không panic, sửa một byte thì từ chối, mã hoá rồi đọc lại nguyên vẹn; tiền không âm, không tràn; commit `proptest-regressions/`. Không dùng `cargo-fuzz`.
- Độ phủ API: `cargo xtask coverage-api --run` đếm endpoint / tool MCP được test gọi thành công; `--check` đỏ khi còn mục chưa phủ. CI chặn ở lần chạy đủ mọi test (push `main`, tag, chạy tay): shard SQLite ghi, job `api coverage` (gate.yml) gộp rồi chạy `--check` — pull request thường chỉ chạy test crate bị sửa nên không đo; không có trong gate nhanh; job bật bằng biến repo `API_COVERAGE_GATE=true` khi đạt 100%. Chỉ đo trên SQLite vì test nào cũng chạy cả hai database.
- Trần thời gian nguồn module là Setting `AUTOXIDE_SOURCE_TIMEOUT_MS`; `TestApp` đặt 60000, bài test nguồn chậm tự đặt trần ngắn — không dùng vòng hỏi lại.
- Test độ phủ phân quyền (`e2e/access.rs`): mọi operation không công khai trả 401 khi thiếu token, 403 khi thiếu quyền; tool MCP phải `.requires(…)` hay `.for_any_signed_in()`.

### Luật kiểm trong `cargo xtask`
- `cargo xtask api-diff` so hợp đồng `/api/v1` và tool MCP với tag phát hành gần nhất; trước 1.0 chỉ báo, từ 1.0 chặn (ngoại lệ ở `xtask/api-breaking-allow.json`). Ngày sunset đọc từ extension `x-sunset`.
- `cargo xtask semver` (`cargo-semver-checks` 0.51.0, target dir chung, chia 4 máy) cho kernel, testkit, `autoxide` và `api` module core / official; trước 1.0 chỉ cảnh báo, từ 1.0 chặn.
- `cargo xtask stable-signatures` đọc rustdoc JSON của kernel / testkit: chữ ký công khai không lộ kiểu thư viện bọc (`xtask/wrapped-libraries.txt`, baseline chỉ giảm) hay kiểu chỉ có qua `unstable::`.
- Chỗ cũ vi phạm `tenant-scope` / `mcp-principal` ghi ở `xtask/security-baseline.txt` theo số chỗ mỗi file, chỉ giảm.
- `toolchain`: `rust-toolchain.toml` gốc, của `examples/external-module` và `ARG RUST_VERSION` của Dockerfile phải khớp; nâng toolchain sửa mọi chỗ trong một lượt.
- SDK TypeScript: `cargo xtask sdk` (bộ sinh Rust) sinh `sdk/typescript/src/schema.ts`, `client.ts` viết tay không phụ thuộc; gate không cần Node; cam kết TypeScript ≥ 5.0, phát triển trên 7, CI kiểm thêm 5.0.4.
- SDK Python: cùng lệnh `cargo xtask sdk` sinh `sdk/python/src/autoxide_sdk/schema.py` (mỗi schema một `TypedDict`, object lồng tách thành `TypedDict` có tên, `allOf` làm phẳng vì `TypedDict` con không được đổi kiểu trường của cha, `Page_X` thành `Page[X]` chung) và `operations.py` (mỗi operation một method tên `operationId`, tham số path theo vị trí, còn lại theo tên, trả kiểu đã bỏ vỏ `{"data": …}`); `client.py` viết tay, chỉ thư viện chuẩn (`urllib`, `json`, `threading`), đồng bộ — client bất đồng bộ cần thư viện ngoài (`httpx`/`aiohttp`), chưa đáng. Cam kết Python ≥ 3.11: 3.10 hết hỗ trợ từ 10/2026, và 3.11 có `NotRequired` cùng `TypedDict` generic trong `typing` (không cần `typing_extensions`). Kiểm: mypy `--strict` (ghim ở gate.sh và CI, không thành dependency), `unittest` trên 3.11 và 3.14, `uv build`; build backend `uv_build` chỉ dùng lúc dựng. Đăng PyPI từ `release.yml` (job `pypi`); wheel còn đính kèm bản phát hành GitHub.
- Hướng dẫn `docs/guides/` (+ `.vi.md`, khối code giống hệt): ví dụ `curl` dạng hẹp chạy như test, ví dụ TypeScript kiểm bằng `tsc`, bảng tool của `mcp.md` so với code.
- Tìm code bằng `grep` / `rg` theo tên; không dùng CodeGraph.

### Hợp đồng và tương thích từ 1.0
- `docs/COMPATIBILITY.md`: không phá vỡ `/api/v1` — endpoint mới + deprecation sunset ≥ 6 tháng; mã lỗi không đổi / không dùng lại; biến cấu hình đổi tên giữ tên cũ ≥ 1 minor và 6 tháng (chủ dự án) bằng `Setting::renamed_from(&["CŨ", …])` (tên mới nhất trước): tên mới thắng, chỉ có tên cũ thì dùng giá trị đó; cảnh báo không in giá trị ở log `serve`, `autoxide config`, `doctor` (`renamed_settings`), giá trị khác nhau khi đặt cả hai thì báo riêng; `.env.example` ghi "Formerly"; tên cũ không bị coi là biến lạ và không được gợi ý; migration đã phát hành không sửa; Rust API phá vỡ chỉ ở major, `#[deprecated]` trước ≥ 1 minor; event / webhook / tool chỉ thêm trường (chủ dự án).
- Hỗ trợ dài hạn: minor mới nhất nhận mọi bản sửa; minor trước nhận vá bảo mật 3 tháng; minor cuối của major trước 6 tháng; vá ngược qua nhánh `release/X.Y`. Trước 1.0 chỉ minor mới nhất. Mục tiêu, không SLA.

### Môi trường phát triển
- Rust edition 2024, toolchain ghim 1.100.0 (máy dev, CI, Docker cùng bản); MSRV `1.99`, nâng khi code cần.
- Máy cloud: `scripts/cloud-setup.sh` là nguồn duy nhất cài toolchain và công cụ gate (binary dựng sẵn, ghim phiên bản + SHA-256, khớp CI), gọi từ setup script môi trường (`--warm --prebuild-budget=240`) và hook SessionStart; hook chạy `--prebuild-bg` dựng nền clippy + binary `autoxide` (một bản một lúc bằng `flock`, đĩa < 15 GB thì bỏ); bật PostgreSQL 16 cục bộ nếu có.
- `.devcontainer`: docker compose với `postgres:16-alpine`, `postCreateCommand` gọi `cloud-setup.sh --warm`.
- Docker: build multi-stage với cargo-chef, chạy `debian:trixie-slim` không root (uid 10001), dữ liệu ở volume `/var/lib/autoxide/data`; `compose.yml` có service `upgrade` chạy trước `app` (`serve` mặc định không tự migrate), chỉ mở cổng trên `127.0.0.1`.
- License `MIT OR Apache-2.0`, bản quyền "The Autoxide Authors"; Code of Conduct là Contributor Covenant 3.0 (+ bản dịch tiếng Việt); giữ nguyên lịch sử git, không viết lại (chủ dự án).

### Lộ trình
- Số bước là mã cố định; `docs/ROADMAP.md` xếp theo thứ tự làm, bước kế tiếp là bước đầu tiên từ trên xuống còn mục `[ ]` mà phụ thuộc đã xong; bước đã xong ở `docs/roadmap/done.md` (chủ dự án).
- Mỗi bước một đặc tả ở `docs/steps/`, một phiên bản đúng (sửa vào thân, không nối "Bổ sung"); `docs/steps/README.md` giữ luật chung và thắng khi đặc tả lệch (chủ dự án).
- Sau 1.0: ba mục cuối của bước 67 (thử A/B trang, AI tạo ảnh, khối mã tự viết) và cả nhóm G5; hợp đồng `UnstableManifest::blocks` phải đủ để thêm sau mà không phá vỡ (chủ dự án).
- Bỏ SDK Swift / Kotlin / Dart; app native tự sinh client từ `docs/openapi.json` (chủ dự án).

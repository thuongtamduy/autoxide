# Quyết định hiện hành

Chỉ ghi điều **đang đúng**, theo chủ đề; đổi thì sửa tại chỗ (skill `record-decision`), lịch sử nằm trong git. Mỗi mục:
chốt gì → `Vì:` → `Căn cứ:` → `Giới hạn:`. "(chủ dự án…)" = chủ dự án quyết, agent không tự đảo. Luật làm việc ở
`CLAUDE.md`, quy trình gate / nhánh / phát hành ở skill `ship`; file này chỉ giữ điều hai chỗ đó không nêu. Chi tiết cài
đặt nằm ở code. `0.x` không giữ tương thích (`docs/COMPATIBILITY.md`).

[Phạm vi và mục tiêu](#phạm-vi-và-mục-tiêu) · [Kiến trúc module và kernel](#kiến-trúc-module-và-kernel) · [Database, dữ liệu, job, event](#database-dữ-liệu-job-event) · [HTTP, REST, OpenAPI](#http-rest-openapi) · [MCP và agent dùng API](#mcp-và-agent-dùng-api) · [Xác thực, phân quyền, bảo mật](#xác-thực-phân-quyền-bảo-mật) · [Đa khách, tổ chức, gói](#đa-khách-tổ-chức-gói) · [Hợp đồng cho giao diện](#hợp-đồng-cho-giao-diện) · [Module nền: file, liên lạc, địa chỉ](#module-nền-file-liên-lạc-địa-chỉ) · [Dữ liệu cá nhân](#dữ-liệu-cá-nhân) · [Vận hành và hiệu năng](#vận-hành-và-hiệu-năng) · [Quy trình, gate, lộ trình](#quy-trình-gate-lộ-trình)

## Phạm vi và mục tiêu

### Sản phẩm
- **Đích dài hạn.** Nền để nhà phát triển dựng ứng dụng / website trên tài khoản, phân quyền, thông báo của core. Hai
  tầng mở rộng: module Rust biên dịch chung (tin cậy, toàn quyền) và ứng dụng ngoài bất kỳ ngôn ngữ, chỉ gọi API trong
  quyền khách đồng ý. Mọi giao diện, kể cả mini app, ở repo riêng (chủ dự án).
- **Không giả định kiểu vận hành** (tự vận hành hay dịch vụ nhiều khách); chợ ứng dụng thuộc từng bản cài, không có danh
  bạ trung tâm (chủ dự án).
- **Định vị:** lõi backend Rust đa khách, trung lập nghiệp vụ, REST + OpenAPI + MCP, SQLite và PostgreSQL, AI agent dùng
  được như con người; không theo một ngành hay một nước, vì sản phẩm cho mọi ngành, mọi nước (chủ dự án 05/12).
- **Core gồm:** cấu hình, migration theo module, lỗi, đăng nhập, role / permission, pagination, OpenAPI, phiên bản API,
  health, log, metrics, tracing, audit, job queue, lưu file, i18n, MFA, rate limiting, login throttling, idempotency
  key, backup / restore (chủ dự án).
- **Đa mô hình kinh doanh:** dữ liệu `shared` / `dedicated` theo khách, `single` mặc định; cây tổ chức với độ sâu quyền
  `own` / `unit` / `subtree` / `tenant`, dữ liệu mang `org_id`, cài đặt kế thừa; gói là dữ liệu, kernel cưỡng chế
  module / tính năng / hạn mức (chủ dự án).

### Mục tiêu và phạm vi
- **Phiên bản:** không có mốc kế hoạch; đi tiếp từ `0.0.1` (chủ dự án, 09/12/2026).
- **SaaS nhiều tầng ở lại core** (chủ dự án, 09/12/2026): sandbox khách, tách / gộp / dời khách, chuỗi khách cha–con
  (uỷ quyền, rào quyền), đồng bộ offline.
- **Không có trong kernel vì không module nền nào dùng** (chủ dự án, 09/12/2026): thanh toán / payout / bank feed / tỷ
  giá, hoá đơn điện tử, eKYC, xác thực tài khoản đăng nội dung, cuộc gọi, mua trong app, kênh Zalo ZNS (tên nhà cung
  cấp), điểm mở rộng rỗng (tags, custom fields, bulk, khối trang, báo cáo, phân tích, kiểm duyệt, đánh
  số chứng từ…).
- **Không có trong core vì trung lập nghiệp vụ, ít người cần, tốn bảo trì** (chủ dự án 09/12/2026): ghim, view / bộ lọc đã lưu, "có gì
  mới", hoãn / giao việc trong hộp việc (hộp việc cơ bản có), ghi chú gắn bản ghi (hoạt động bản ghi có), data
  residency, dual control, kiểm `return_url`, trang công khai của tổ chức (`/organizations/public/*`), website theo nút
  (`Site`, `?site=`; tên miền vẫn gắn được vào nút để đi theo nhánh khi tách khách), `SearchIndex` (`TextSearch` có),
  phân phối dữ liệu khách cha xuống con, gợi ý tìm, `kernel.business_model`, kiểu `Money` (`currency::Currency` có),
  `SampleData`, WebSocket (SSE có), mẫu SMS của khách. Cần lại thì viết mới khi có module thật cần.
- **Người dùng cuối của `auth`** gọi là "end user" (realm `end_user`), không dùng chữ bán lẻ; không đăng nhập bằng số
  điện thoại / mã SMS vì không còn bên gửi SMS (chủ dự án, 09/12/2026).
- **Thêm vào core** (chủ dự án, 09/12/2026): chống spam endpoint công khai của `auth`, nguồn gói / hạn mức tối thiểu,
  tìm kiếm toàn văn thật trên hai database, xoá mềm / thùng rác chung, upload file lớn nối lại được.
- **Mục lớn** có quyết định thiết kế trước khi code, test hai database, có tài liệu tiếng Anh (chủ dự án).
- **Chưa làm** (chủ dự án, 03/12): mã hoá dữ liệu cá nhân theo trường (giữ cây khoá và nhật ký kiểm toán khó sửa lén);
  giải thích / mô phỏng quyền, endpoint AuthZEN, cache quyền.
- **Cam kết ổn định hẹp** (chủ dự án 05/12), từ `1.x`, chỉ core và module official: ổn định (SemVer) là giao thức ngoài
  (REST + OpenAPI, mã lỗi, tool MCP, event / webhook, CLI, định dạng backup / export, migration không phá bản đang chạy,
  biến cấu hình ổn định) cộng tập nhỏ API Rust cho module; thử nghiệm (đổi ở minor): module experimental, mục gắn
  `experimental`, GraphQL; còn lại không cam kết. Danh sách: `docs/COMPATIBILITY.md`.
  Vì: hứa giữ mọi mục `pub` của kernel thì bản ổn định không đổi được gì bên trong; dự án mã nguồn mở thường chỉ hứa
  giao thức ngoài và một API mở rộng nhỏ.
- **Biến cấu hình** (chủ dự án 05/12): biến ổn định (≈60) giữ tên và mặc định như REST; biến "advanced" không hứa giữ
  qua minor, đổi tên vẫn dùng `Setting::renamed_from` khi rẻ, ghi changelog. Nâng lên ổn định là quyết định mới.
- **Pentest, rà pháp lý, dùng thử RC** (chủ dự án) do phiên AI đóng vai, độc lập với phiên viết code, mỗi vòng một phiên
  mới, vòng cuối trên `X.0.0-rc.N`; tài liệu nói rõ không phải ý kiến pháp lý hay chứng nhận bảo mật. Lỗi mức cao báo
  kín cho phiên điều phối, công bố sau khi sửa; người ngoài báo qua GitHub private vulnerability reporting, 90 ngày.
- **Đóng góp:** luật đóng góp, đường đề xuất thay đổi có bản tiếng Anh (chủ dự án).
- **Ngôn ngữ tài liệu** (chủ dự án, 11/12/2026): luật ở `CLAUDE.md`; thêm: `README.vi.md` giữ cùng khung tiêu đề với
  `README.md`, website tài liệu chỉ dựng bản `en`, vì hai bản gấp đôi việc sửa và hay lệch nhau.
- **Tra cứu API Rust trên website tài liệu.** `scripts/build-docs-site.py --api` dựng rustdoc của `autoxide-kernel`,
  `autoxide-testkit`, `autoxide`, `autoxide-files`, `autoxide-notifications`, `autoxide-address` vào `/<tag>/api/` (feature mặc định, không dựng phần phụ thuộc);
  `latest/api/` theo bản mới nhất.
  Vì: người viết module ở repo riêng chỉ phụ thuộc các crate này (không đăng crates.io nên không có docs.rs).
  Link doc hỏng (`rustdoc::broken_intra_doc_links`) làm đỏ lần dựng, cả trên PR lẫn lần đẩy `develop` chạm các crate đó.
  Giới hạn: module `unstable` bật bằng feature nên không hiện trong bản dựng mặc định (kernel `//!` nói rõ).
- **Pháp lý do AI rà** (chủ dự án 03/12/2026): luật ở `CLAUDE.md`; nhãn cũ "cần đối chiếu văn bản gốc / người có
  chuyên môn pháp lý" còn trong tài liệu nghĩa là "do AI rà", không phải việc chờ người.
- **Phát hành = tag git + ghi chú** (chủ dự án, 25/12/2026): một bản phát hành là tag `vX.Y.Z` trên `main` và trang GitHub
  Release chỉ có chữ lấy từ `CHANGELOG.md`. Không image, binary, SBOM, chữ ký, gói npm / PyPI / crates.io, không file đính
  kèm. Vì: core đứng một mình không phải sản phẩm; ai dùng cũng ghép module của mình rồi tự dựng, và module ở repo riêng
  lấy core theo tag git. Hệ quả: mọi hướng dẫn cài đặt dựng từ mã nguồn ở một tag; Dockerfile và file triển khai vẫn giữ.
  Giới hạn: lần cài đầu mất 20 phút tới hơn một giờ; tag không ký; Scorecard không chấm được Signed-Releases.

### Agent và người mới
- **Chế độ công khai của repo:** agent không tự đổi; trước khi công khai quét gitleaks toàn lịch sử (chủ dự án).

## Kiến trúc module và kernel

### Ranh giới và bố cục
- **Không foreign key xuyên module:** service tự kiểm ID tồn tại (chủ dự án).
- **Luật ranh giới** trình biên dịch không biết do `cargo xtask check` / `cargo autoxide check` kiểm
  (`crates/cli/src/boundaries.rs`): bố cục crate, chiều phụ thuộc (kernel, testkit không phụ thuộc module; không ai
  phụ thuộc binary; testkit chỉ ở `[dev-dependencies]` trừ `bench-seed` dưới đây), bề mặt module; crate module không
  xuất macro.
- **`notes`** không đăng ký trong binary; là khuôn của `cargo xtask new-module` (chép rồi đổi tên, không tự đăng ký).
  Cột `org_id` của `notes` NOT NULL (tạo ghi chú khi người gọi ở nhiều nút mà không nêu → 422 `org_required`); `sort` = `created` / `updated` / `title`, ô `q` tìm tiêu đề bằng `LIKE` không có index
  (bảng lớn thì module thật nên dùng full-text, xem mục Tìm kiếm). Mẫu giữ `LIKE` cho dễ chép (chủ dự án, 14/12/2026);
  `docs/MODULE_GUIDE.md` nói theo đây.
  Module sinh ra từ `notes` bắt đầu bằng MỘT migration tạo mọi bảng và index ở dạng cuối (không migration sửa chữa, không
  SQL tay rẽ nhánh theo database): `notes` chưa phát hành, nên gộp được ở 0.x. `notes` có một `Setting`
  (`AUTOXIDE_NOTES_BODY_MAX_CHARS`, hạ được giới hạn nội dung xuống dưới trần 10000 của schema). Khuôn cố ý KHÔNG minh hoạ
  `context.require` và quan hệ GraphQL: `require` cần một thứ ghi chú thật sự dùng, quan hệ GraphQL cần operation của module
  thứ hai — không thêm đồ trang trí vào khuôn; `docs/MODULE_GUIDE.md` chỉ sang ví dụ thật ở module khác.
  `notes` MINH HOẠ phân loại trường: tiêu đề và nội dung (người dùng tự viết) mang `x-data-class = personal`. Người chỉ tới
  ghi chú của người khác qua PHẠM VI của `notes.read` mà thiếu `notes.read_personal` thấy hai trường đó là `•••` (service
  che, nên REST, MCP, GraphQL như nhau; `ETag` riêng `…-masked`; bản hiện tại trong lỗi 412 cũng che). Không bao giờ che với
  chủ, và không che với người được chia sẻ (chủ chủ động mở): nguồn quyền đọc lấy bằng `Principal::access_on_many`
  (số câu cố định cho cả trang, mục Role, permission, phạm vi). Người vừa có phạm vi vừa được chia sẻ tính là được chia sẻ (thấy đủ: chủ đã chọn mở cho họ; `access_on` / `access_on_many` trả `Share`, `check_on` không tốn thêm câu). `notes.read_personal` là quyền toàn khách, không theo nút. Chia sẻ mở bản đủ cho người nhận, nên chia sẻ ghi chú KHÔNG phải của mình (hay chọn nó cho API key "chỉ bản ghi đã chọn") đòi thêm `notes.read_personal` (`ShareKind::guarded_by`); chủ luôn chia được: người chỉ thấy bản che không được trao bản đủ cho người khác. `q` và `sort=title` làm
  lộ tiêu đề nên, với người thiếu quyền mà có grant `notes.read` sâu hơn `own`, chỉ chạy trên ghi chú của chính họ (người chỉ
  có độ sâu `own` không bị hạn chế: họ chỉ thấy ghi chú của mình và ghi chú được chia sẻ). Số từ / ký tự (`stats`) suy ra
  từ nội dung nên ghi chú của người khác qua phạm vi cũng đòi `notes.read_personal`. Event vẫn không mang nội dung.
- **Hạng nội bộ `autoxide_kernel::host::…`** (feature `host`, chỉ `autoxide-host` bật; `testing` của testkit kéo
  theo, chạm qua mô-đun riêng `host_bridge`; gate `host-tier`): phần chỉ binary dùng mà kernel tự chạy (backup,
  transfer, rollback migration, quản lý placement). Binary chỉ dùng `autoxide_host::…`.
  Vì: vòng đời khách của kernel gọi `transfer` / `Migrator`, backup theo lịch dùng hàng đợi và sổ `kernel_backups`;
  tách sang crate host buộc mở rộng hợp đồng kernel. Dời code sau này không đổi đường `autoxide_host::…`.
- **Kernel một crate,** chia nhóm riêng tư (`contracts/ data/ security/ ops/ values/`), đường công khai không mang tên
  nhóm; chưa tách nhiều crate theo lớp (chủ dự án, 22/12/2026).
  Vì: ≈90% kernel phụ thuộc vòng; ước lợi 11–25% thời gian dựng, tốn 5–12 phiên, lại vướng orphan rule. Vòng sửa-build
  giảm bằng incremental (mục "Gate trên máy").

### Trait `Module` và `StartContext`
- **`Module` chỉ có** `manifest` (bắt buộc), `configure`, `start`, `dormant`. `Manifest::migrations` / `upgrades` nhận
  closure: manifest dựng lại mỗi lần kernel hỏi, migration chỉ dựng khi cần.
- **Điểm mở rộng của kernel** chỉ đăng ký bằng `contribute::<dyn T>`; đăng ký có khoá (`resource_type`,
  `badge_source`…) là hàm có tên. Handle kernel chỉ qua `context.kernel::<H>()`.
- **Cắm ngược thứ tự đăng ký:** module trước cần module sau thì công bố trait trong `api`, module sau `provide`, module
  trước đọc muộn bằng `later::<dyn T>()` (`None` = tính năng không có); mỗi điểm cắm một lần. `later` dành cho hai module
  cần nhau (vòng): kernel điền ô sau khi MỌI module đã start, nên chỉ đọc khi phục vụ, không đọc trong `start`. Không tự làm ô
  `OnceLock<Arc<…>>` trong service, vì thành vòng tham chiếu.
- **Không vòng `Arc` giữa module và kernel:** ô kernel trỏ tới trait module giữ `Weak`; `Drop` của `Modules` dọn các sổ
  chung. Đọc ô / sổ đã dọn thì lỗi `shutting_down`, không coi như "không giới hạn" / "đã xác minh" / bản xuất thiếu.
  Test `e2e::runtime_close` giữ luật này trên hai database.
- **Hàm tạo kiểu kernel:** `new(…)` nhận trường bắt buộc, setter mang đúng tên trường (không `with_`), trả `Self`.
- **Bản giả** trait của module ở `autoxide_<tên>::api::testing`, không sau feature (chỉ là dữ liệu trong bộ nhớ; sau feature thì module ở repo
  riêng phải khai crate hai lần), tên `Fake<Trait>` / `Fake<Trait>Module`. Ngoại lệ duy nhất của "testkit chỉ ở dev-dependencies": module khai testkit `optional` sau
  feature `bench-seed` cho `bench_seed`.
- **`later_contributions` là hạng ổn định** (27/12/2026, theo yêu cầu của module ở repo riêng, do AI chọn): cùng nghĩa với `later` đã ổn định, `mail`
  dùng thật; trước khi lên thì thêm đọc mọi đóng góp (`all`) và dựng tay cho test (`ready`).
- **Gói của khách không có module cung cấp thì bên dùng nhận `None`** (27/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng):
  `Later::for_tenant(&tenant)` và `LaterContributions::for_tenant(&tenant)`; kernel tra gói, bên cung cấp không kiểm gì. `get` / `all` / `of`
  bỏ qua gói, chỉ cho việc không gói nào được tắt (xoá dữ liệu cá nhân, đồng ý, quét virus).
  Vì: `require` / `optional` trả thẳng con trỏ `Arc<dyn T>`, kernel không chen được vào từng lời gọi và nhiều lời gọi không mang khách; hỏi ở tay
  cầm là chỗ duy nhất có đủ hai thứ (module nào cung cấp, khách nào). "Không cài" và "không có trong gói" cùng một nghĩa nên bên dùng chỉ phải
  xử lý một nhánh `None` vốn đã có. Bắt từng bên cung cấp tự hỏi "tôi có bật không" thì quên một hàm là lộ.
  `TenantDirectory::module_enabled` (hỏi về chính module mình) chỉ cho endpoint công khai lấy khách từ token của link: route, tool, job, event,
  webhook nhận vào đã do kernel chặn.
  Trong 11 module nền: bên gửi SMS, web push, đẩy di động (`auth`, `notifications`) theo gói. Không theo gói, có chủ ý: sổ đồng ý, link và người nhận
  của yêu cầu dữ liệu cá nhân (`notifications` hỏi `privacy`), kiểm lại trước khi gửi thư (`MailRecheck`), máy quét virus và neo audit (của cả bản
  cài), khoá công khai web push (đọc không cần đăng nhập), chặn đăng nhập vào tài khoản người lạ có thể đang giữ (`AccountLockOut`, `auth` hỏi `privacy`); còn lại là trait của module `always_enabled`.
  Giới hạn: `require` / `optional` không theo gói; hỏi rồi mà gói đổi ngay sau đó thì việc đang làm vẫn chạy nốt.
- **Dịch vụ "có thì dùng":** module cung cấp khai `Manifest::provides::<dyn T>()` (start mà không `provide` là lỗi);
  module dùng khai `Manifest::optional::<dyn T>()` rồi đọc bằng `StartContext::optional` (`None` = chạy không có). Kernel
  start bên cung cấp trước bên dùng dù đăng ký sau (module ở repo khác ghép bằng `.module(…)`); chương trình không dùng
  trait tuỳ chọn thì start đúng thứ tự đăng ký. Thứ tự là topo: mỗi module start ngay sau các module nó cần (kéo lên),
  vòng là lỗi khởi động nêu tên các module trong vòng.
- **`require` hụt mà sau đó có bên cung cấp là lỗi khởi động** (cả `optional` hụt): module dùng đã start không có nó, có
  thể chạy thiếu mà không ai biết. Lỗi nêu cách sửa: `depends_on`, hay cặp `provides` / `optional`.

### Chọn module, hạng, chế độ nghỉ
- **`AUTOXIDE_MODULES` chọn module** (chủ dự án), lọc trước khi đăng ký; module tắt không route, tool, job, migration
  trên database mới; dữ liệu cũ giữ nguyên. Phụ thuộc bắt buộc tự bật kèm; lỗi chỉ khi người cài tự mâu thuẫn. Cú pháp,
  hạng từng module: `docs/MODULES.md`.
- **Hạng module** (chủ dự án): core (luôn bật), official (bật sẵn, bản mới đọc được dữ liệu cũ), experimental (tắt sẵn,
  API có thể phá vỡ, không bao giờ tự xoá dữ liệu; cho module của người dùng). Official không phụ thuộc experimental.
  Lên official khi hết việc mở, có người dùng thật, API ổn định. `depends_on` liệt kê mỗi `require(...)?`, không thứ
  lấy bằng `.ok()`.
- **Không lặng lẽ tắt module có dữ liệu:** không biết thì không tắt — database còn dòng của module không chọn, hay không
  xem được, thì `serve` không khởi động. Bỏ qua phải khai rõ, đúng tên: `-<module>`, hay
  `AUTOXIDE_UNCHECKED_PLACEMENTS` (một placement hỏng không chặn cả máy chủ).
- **Chế độ nghỉ:** module tắt chạy `dormant` thay `start`, vẫn xuất / xoá dữ liệu cá nhân và đi theo vòng đời khách,
  chỉ ở database đã cài (`<module>_migrations` có dòng); backup / copy / restore mang bảng của nó theo. Xoá chưa trọn
  thì thử lại, không báo xong.
  Vì: nghĩa vụ dữ liệu cá nhân áp cả tính năng đã tắt.
  Căn cứ: Luật 91/2025/QH15, NĐ 356/2025/NĐ-CP.
- **Khách tạo lúc module tắt** được gieo khi module bật, theo từng khách chứ không theo mốc thời gian
  (`crates/kernel/src/data/tenancy/dormant_seeds.rs`), vì gieo mỗi khách đúng một lần: dữ liệu khách tự xoá không quay
  lại, không ghi vào khách đang chép hay sắp xoá.
  Giới hạn: module mới bật lần đầu không gieo cho khách có từ trước khi module có trong chương trình.

### Sáu thứ mỗi module phủ đủ
- **Luật cho mọi module**, module nền lẫn module ở repo riêng: phủ đủ sáu thứ dưới, hay ghi lý do "không cần" trong tài
  liệu của module. Thiếu mà không có lý do là chưa xong. (chủ dự án, 24/12/2026)
  1. **MCP:** việc làm được qua REST có tool cùng permission, cùng service (gate `mcp-parity`).
  2. **AI:** mỗi trường người dùng nhập được khai cách đọc trong `unstable.content(…)`: được gửi ra ngoài, chỉ đọc trên máy
     chủ (gồm dữ liệu cá nhân), hay không đọc kèm lý do (secret, giấy tờ, không phải chữ hay ảnh). Phủ đủ là trường nào
     cũng đã xét, không phải trường nào cũng gửi cho AI. Cách khai: `docs/guides/content-scanning.md`.
  3. **Thông báo:** việc quan trọng tự xảy ra hay cần người xử lý thì báo đúng người có quyền (module `notifications`).
  4. **Nhập / xuất file:** dữ liệu chính nhập được và lấy ra được bằng file, đúng quyền; nhập qua khung `imports`, xuất qua khung `exports`.
  5. **Tìm kiếm chung:** khai `FinderSource` cho thứ người dùng hay tìm (`GET /kernel/find`).
  6. **Số liệu tổng quan:** khai `FigureSource` cho vài con số chính, đúng quyền và đúng nút tổ chức (`GET /kernel/figures`).
- **Cả sáu đã có chỗ cắm** nên áp dụng ngay với module mới (chỗ khai cho AI: hạng thử nghiệm). Mọi module nền đã rà (24/12/2026): phần không làm và lý do ở các mục dưới; còn thiếu duy nhất nhập lời mời bằng file của `auth`.
- **Phần không làm của `organizations`, `privacy`, `audit`, `idempotency`** (24/12/2026, do AI chọn; phần không nêu là đã có):
  - `organizations`: **nhập file** — cây phải tạo cha trước con, mỗi nút giữ hạn mức và có thể chờ duyệt, nên tạo qua
    `POST /units` theo thứ tự; khách có vài chục tới vài trăm nút, tạo một lần. **AI** — tên, mã nút và nhóm do nhân
    sự đặt, không công khai: chỉ đọc trên máy chủ.
  - `privacy`: **tìm kiếm chung** — yêu cầu, sự cố, chủ thể là dữ liệu cá nhân và chỉ người phụ trách đọc; tìm qua ô chung
    làm lộ ai đang khiếu nại điều gì, đã có bộ lọc ở danh sách. **Nhập file** — đồng ý và yêu cầu là bằng chứng của từng lần
    (lúc nào, bản thông báo nào, ai ghi); nhập hàng loạt là chép lời khai không kiểm được. **AI** — nội dung yêu cầu,
    sự cố, bằng chứng là dữ liệu cá nhân: không quét. Xuất file có sổ yêu cầu và sổ sự cố; sổ đồng ý lấy theo từng người
    (bản xuất dữ liệu cá nhân), không xuất cả khách.
  - `audit`: **nhập file** — nhật ký chỉ nhận event của máy chủ; nhập được là giả được. **Tìm kiếm chung** — dòng nhật ký
    không phải thứ mở ra bằng tên; lọc ở `GET /audit`, và lịch sử có ở từng bản ghi. **Số liệu tổng quan** — sổ ghi, không
    có việc chờ người; chuỗi hỏng thì báo bằng event. **AI** — `before` / `after` là dữ liệu của mọi module: không quét. Xuất
    file dùng endpoint riêng (có từ trước khung `exports`, có bộ lọc, NDJSON và để lại event).
  - `idempotency`: không thứ nào. Module chỉ là kho kỹ thuật của lớp HTTP (key và câu trả lời giữ 24 giờ), không có
    endpoint, không có dữ liệu người dùng nhập hay việc chờ người: không có gì để MCP gọi, báo, tìm, đếm, nhập hay xuất;
    câu trả lời đã lưu có thể mang dữ liệu cá nhân nên cũng không quét, không mở ra.
- **Số liệu tổng quan của module nền** (24/12/2026, do AI chọn): `privacy` (yêu cầu, sự cố chưa đóng), `organizations` (đơn vị chờ
  duyệt), `auth` (API key chờ duyệt), `notes` (ví dụ). Không cần: `address` (danh mục), `audit` (sổ ghi), `idempotency`
  (bảng kỹ thuật), `mail` và `webhooks` (hàng đợi chờ máy, không chờ người), `notifications` (mục dưới). `files`: file bị
  cách ly hay quét hỏng (`files.blocked_by_scan`; file đã vào thùng rác là đã xử lý, không đếm).
- **Ô không cần của `mail`, `webhooks`, `notifications`** (24/12/2026, do AI chọn). Số liệu tổng quan: `notifications` không cần
  vì tin chưa đọc là việc riêng của từng người và đã có `GET /notifications/me/inbox/unread-count`. Tìm kiếm chung: `mail`
  (địa chỉ dội, nhật ký thư) và `notifications` (hộp thư riêng, nhật ký gửi) là dữ liệu cá nhân, chỉ xem ở danh sách có
  permission riêng; `webhooks` có ít endpoint, danh sách của module là đủ. Nhập / xuất file: endpoint webhook mang secret,
  sổ dội và nhật ký gửi do máy ghi, không phải thứ người dùng soạn hàng loạt; bản xuất dữ liệu khách đã gồm chúng. AI: chữ
  của tin và thư do module gửi hay do người có quyền soạn mẫu, không phải nội dung người dùng đăng cho người khác xem.
- **Ô không cần của `address`, `files`, `notes`** (24/12/2026, do AI chọn):
  - `address`: thông báo — danh mục đổi thì hệ thống tự nhập, không ai phải xử lý; nhập / xuất file — danh mục là dữ liệu của
    nền tảng, không của khách, nhập bằng lệnh `address.import`, ai cũng đọc hết được qua API; tìm kiếm chung — người dùng
    chọn đơn vị trong ô địa chỉ (`GET /address/units?q=`), không đi tìm nó như một bản ghi.
  - `files`: nhập / xuất file — nội dung của module đã là file, tải lên và tải xuống là đường nhập / xuất của nó.
  - `notes`: thông báo — ghi chú cá nhân không tự đổi và không chờ ai xử lý; chia sẻ là việc của kernel.
- **Tìm kiếm chung của `files` hỏi theo `files.upload`** (một nguồn khai một quyền): có thêm `files.manage` thì tìm file của
  mọi người. Giới hạn: người chỉ có `files.manage`, và API key gắn một nút (quyền không theo đơn vị nên kernel hỏi ở nút
  gốc), không có loại này trong ô tìm chung, dùng `GET /files?q=`.
- **Nhập / xuất của `auth`:** xuất thành viên + role + đơn vị (`auth.members`, `modules/auth/src/member_export.rs`, đòi
  `auth.read_personal`). Nhập lời mời bằng CSV: chưa có, chờ chủ dự án.
- **Phủ AI là việc bắt buộc khi làm module; bật là quyền của từng khách** (chủ dự án, 24/12/2026). Khách chưa bật thì phần AI
  nằm yên, mọi việc khác của module chạy đủ. Khách bật và gắn tài khoản của mình là dùng được ngay, cả với dữ liệu đã có,
  không phải viết thêm code. Có test cho cả hai trạng thái, và cho lúc nhà cung cấp lỗi (việc chính không hỏng theo).
- **AI không đổi quyết định "Không gọi nhà cung cấp AI":** core chỉ giữ luật và chỗ khai; lời gọi mô hình nằm ở module ở repo
  riêng.
- **Hợp đồng nội dung cho bộ quét: `unstable::content`** (25/12/2026, do AI chọn, chủ dự án giao). Thử nghiệm tới khi module
  kiểm duyệt ở repo riêng chạy thật trên nó. Xem lại 27/12/2026: chưa ổn định, còn thiếu: (1) một bộ quét chạy thật qua cả vòng quét, kết luận, quét lại, và
  một module có ảnh, nhiều ngôn ngữ; ba nguồn trong repo chỉ có chữ; (2) hợp đồng còn đổi trong tuần này (`Coverage` mới thêm);
  (3) testkit chưa có bản giả của bộ quét để module chủ thử `concluded` và `ContentChecker`; (4) chưa module nào trong repo gọi `ContentChecker`, nên chưa
  biết đường hỏi trước khi lưu đã đủ chưa; (5) `Contents` là handle rộng: tách phần chỉ bên quét cần khỏi phần module chủ cần, để chỉ ổn định phần sau trước.
  - Phần khai (loại bản ghi, trường) là dữ liệu tĩnh nên ở `Manifest`; phần nạp (`ContentSource`) đóng góp ở `start`. Vì vậy
    bên quét biết đủ loại và event ngay ở `start`, không phải đăng ký cuối cùng.
  - Bên quét chỉ chạm nội dung qua handle `Contents`, nên luật nằm ở kernel, không ở từng bên quét: trường không khai thì
    lỗi; `outside(…)` là chỗ duy nhất cho biết phần được gửi ra ngoài (trường khai `outside`, của bản ghi và đoạn chữ đang công
    khai); `may_read(…)` kiểm quyền đọc của module gốc, cả quyền xem không che, vì người thấy bản che ở module gốc không được
    đọc bản đủ qua đoạn trích của bộ quét.
  - Quét chạy sau khi lưu, từ event có sẵn: bộ quét hỏng không chặn ai. Module chủ muốn hỏi trước khi lưu thì tự gọi
    `ContentChecker` và tự quyết lỗi nghĩa là gì. Kết luận trả về module chủ kèm dấu băm của nội dung đã đọc; nội dung đã đổi
    thì bỏ, tránh ẩn nhầm bài người ta vừa sửa.
  - Kết luận nói đã xem tới đâu (`Verdict::coverage`; 26/12/2026, do AI chọn): "chưa kiểm hết" là mặc định, bộ quét phải tự nói `complete()`.
    Vì: quá dài, hết giờ, bỏ ảnh mà không nói thì bên nhận thấy "không có gì" và hiểu là sạch. Bên nhận hỏi `is_clean()`; kernel hạ
    về "chưa hết" khi bộ quét chỉ nạp chữ của bản ghi có ảnh.
  - Tên trường kiểu mật khẩu, mã OTP, khoá, thẻ, giấy tờ tuỳ thân: khai đọc là không khởi động được; email, điện thoại, địa chỉ:
    không khai gửi ra ngoài được. Lúc khởi động chỉ có tên đã khai (`<kiểu>.<trường>`); tên của trường và kiểu bao ngoài (`card` trong
    `payment.card.holder`) do testkit xét trên tài liệu OpenAPI (`undeclared_content`). Chỉ xét được tên, nên người viết và người xem lại vẫn phải tự thấy.
  - Dấu băm gồm cả trạng thái công khai, và kết luận rỗng kèm `not_sent` không gỡ kết luận cũ: bài vừa bị ẩn thì không gửi ra
    ngoài nữa nên lượt sau luôn rỗng; tự hiện lại theo nó là ẩn / hiện lặp mãi.
  - Xoá tài khoản: bên quét tự nghe `USER_DELETED` và bỏ dòng theo `owner_id`. Module chủ xoá dữ liệu người đó không ghi event
    từng bản ghi (payload của `files` mang ID và tên file của người vừa xoá).
  - Không có bảng, job hay cài đặt nào ở core: bật / tắt, hàng chờ, trần chi phí, khoá của khách là việc của bên quét.
- **Cách khai của module nền** (25/12/2026, do AI chọn): `notes` (tiêu đề, nội dung) và `files` (tên file) là `personal`: chữ riêng
  của một người nên không gửi ra ngoài kể cả khi khách bật AI. `organizations` (tên, mã nút, nhóm) là `here`. `address`, `audit`,
  `auth`, `idempotency`, `mail`, `notifications`, `privacy`, `webhooks` không đọc trường nào; lý do nằm trong phần khai, xem được
  ở `GET /kernel/modules`. Nội dung file không khai ở `files`: ảnh được đọc cùng bản ghi nó gắn vào, do module của bản ghi khai.

### Hợp đồng công khai và cô lập thư viện
- **Thư viện bên thứ ba chỉ qua lớp kernel** (chủ dự án); kiểu thư viện không ở chữ ký ổn định. Gate `wrapped-libraries`
  (`crates/cli/wrapped-libraries.txt`, gồm driver / ORM database khác vì module không tự mở kết nối) chặn cả module
  ngoài. Module dùng thẳng được: `serde`, `serde_json`, `uuid`, `tokio`, `tracing`, `futures-core`, `bytes`.
- **Ba hạng API kernel** (chủ dự án 05/12): ổn định = tập đủ viết module như `examples/external-module` (kèm testkit
  `TestDatabase`, `TestApp`, fake, và `autoxide::Autoxide`); không ổn định = mọi mục khác, ở
  `autoxide_kernel::unstable::…` sau feature `unstable`, đổi ở minor; nội bộ = `autoxide-host`, `host::…`. Lên hạng ổn
  định là quyết định mới.
- **`xtask/stable-surface.txt` là nguồn duy nhất** của đường ổn định; gate `stable-signatures` chặn mục `pub` mới ngoài
  danh sách (thêm vào là hứa SemVer, ghi ở đây); không có baseline: mọi mục `pub` của bản dựng mặc định đã xếp hạng.
- **Mục nào vào tập ổn định:** kiểu mà chữ ký một mục ổn định cần, thứ `examples/external-module` dùng, và thứ module
  nghiệp vụ thường cần khi thiết kế đã dùng thật, chữ ký không lộ thư viện bọc (do AI chọn, 06/12, nới 17/12); phần khác của `db`, `http`, `access`, `mcp`, `tenancy`, `module`, `config` ở `unstable::…` hay `host::…`.
- **Xếp hạng mục `pub` cũ (17/12/2026, do AI chọn)** theo tiêu chí mục trên. Lên ổn định: kernel `privacy::{DataCategory, Keep,
  RetentionPolicy, MASK, mask_*, SensitiveReads}`, `pagination::{PageRequest, Pagination, Order, MAX_LIMIT, page_of}`, `response::{Accepted, AcceptedAt}`, `version::Masked`, `time::{TimeOfDay, Precision, TimeUnit,
  ParseError}`, `secret::{Sealer, is_sealed}`, `database::Database` (chỉ `backend()`; hàm khác sau feature `host`),
  `graphql::Relation`; testkit client MCP (`mcp::McpClient` và kiểu vào / ra), `FakeTenantSettings`, `leak_check` /
  `branch_` / `cursor_`, `schema_snapshot*` + kiểu, `schema_*_violations`, `relocation_violations`, `module_openapi`, `check_openapi_snapshot`,
  `TEST_DATABASE_URL`. Còn lại sang `unstable::{privacy, telemetry, tls, graphql, response, db::is_transient}`,
  `host::{database, telemetry}`, feature `unstable` của testkit (fake hợp đồng thử nghiệm, công cụ của repo) hay
  `pub(crate)`. `notes` giữ `unstable` cho tính năng nâng cao cố ý làm mẫu (bảng ở `docs/MODULE_GUIDE.md`).
  Vì: bề mặt ổn định nhỏ; không đưa lên ổn định chỉ để `notes` sạch (`text_key_cursor` / `text_key_after` ở thử nghiệm).
  `Sealer::open` trả `secret::Plaintext` của kernel (bọc `zeroize::Zeroizing`, xoá bản rõ khỏi bộ nhớ khi bỏ, đọc qua
  `Deref<Target = [u8]>`): `zeroize` không nằm trong hợp đồng công khai.
- **Người dùng giả đổi được giữa chừng của testkit là ổn định** (22/12/2026, do AI chọn, theo yêu cầu của repo module): `FakeUsers` (`set`,
  `remove`, `revoke`, `sign_in`, `end_session`), `TestApp::users`, `TestAppBuilder::publish_users` — module ở repo riêng
  thử `PrincipalSnapshot::recheck` mà không bật `unstable`. Người giả chỉ có phiên đăng nhập khi test gọi `sign_in`.
  `FakeUsers::authenticator` ở lại `unstable` vì trả trait thử nghiệm của kernel.
- **Đồ thử cho tên miền, gói, event, sổ dữ liệu cá nhân là ổn định** (24/12/2026, do AI chọn, theo yêu cầu của repo module):
  `TestAppBuilder::{domain_on, plans}`, `FakePlans`, `TestApp::{deliver_events, personal_data_modules,
  subject_data_modules}` — module ở repo riêng không phải cài `OrgNodes` / `Entitlements` hay bật `unstable`.
  `domain_on` ghi thẳng nút vào dòng tên miền, không hỏi cây tổ chức (nút của test chỉ tạo được sau khi app dựng xong).
  `FakePlans` chỉ đổi đọc / ghi theo khách, không giới hạn hạn mức.
- **`version::{text, expected, require}` là ổn định** (26/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng); đường
  `unstable::version` cũ của ba hàm đã gỡ, `Precondition` ở lại thử nghiệm (tool MCP chưa có cách nói "tôi thấy chưa có gì").
  Vì: luật `mcp-parity` buộc tool của mọi lệnh sửa có `If-Match` nhận `version`, nên module nào cũng cần; sáu module của repo
  đã dùng, chữ ký chỉ có `Timestamp`, `Error` và kiểu chuẩn.
- **Gửi thư và link trong thư là ổn định** (22/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng):
  `mail::{Mailer, Mail, MailPriority, MailRate, MailRecheck, MailTemplate, Rendered, DELIVERY_FAILED}`, `public_url::PublicUrl`,
  `tenancy::{link_token, split_link_token, OptionalTenant, TenantDirectory, LinkTenants, SiteLinks}`, `FakeMailer` của
  testkit; đường `unstable::` cũ đã gỡ. `TenantDirectory` ổn định chỉ có `resolve_link_token`, `link_tenants` và
  `ensure_writable`, `SiteLinks` chỉ có
  `link`; hàm khác của hai kiểu sau feature `unstable`.
  Vì: module nào gửi thư có link xác nhận / huỷ nhận cũng cần, mà link mở ở địa chỉ chung không nêu khách.
  `ensure_writable` là hàm của `TenantDirectory` (sổ tự giữ gói của khách) để chữ ký không lộ `EntitlementsHandle`;
  bản `resolve_link_token` nhận cả sổ khách chỉ kernel dùng.
  Giới hạn: về quyền, `resolve_link_token` tương đương mở khách theo ID (ai viết token thì chọn khách); an toàn dựa vào
  việc module kiểm phần thô ở khách đó, còn lý do khai trước và số đo để rà.
- **Tìm kiếm chung và số liệu tổng quan là ổn định** (24/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng): `find::{FinderSource,
  Found, SearchQuery, SearchFilter, SearchOp}`, `figures::{FigureSource, Figure, FigureValue}`, `tenancy::{CallerScope,
  UnitScope}`; đường `unstable::find` đã gỡ. Hình dạng chốt trước khi hứa:
  - Nguồn nhận `CallerScope` (khách, người gọi, permission của nguồn, đơn vị đang hỏi) thay cho danh sách tham số rời: thêm
    thông tin về sau không phá module, và `CallerScope::filter` gộp quyền với đơn vị thành một lời gọi khó quên. Kernel không
    kiểm được nguồn có gọi nó không (nguồn dùng `scope_on` cho bản ghi chia sẻ thì không gọi): dựa vào tài liệu và test.
  - Một hàm `find`, không còn cặp `find` / `find_query`; kernel tự giữ phần nguồn không cần (`is:`, phần bỏ qua). `screen` không
    bắt buộc vì sổ điều hướng còn thử nghiệm.
  - Đang lọc theo một trường thì loại không có trường đó không bị hỏi (trước đây trả cả những dòng không lọc).
  - Không nêu đơn vị thì quyền theo đơn vị giữ ở đâu cũng được hỏi, trong phạm vi người đó thấy; trước đây đòi quyền ở gốc nên
    người một nhánh không tìm được gì. REST: `scope` là `unit` hay `subtree` (mặc định khi có `org_id`).
- **`http::PublicCache` và `http::NoStore` lên ổn định** (21/12/2026, do AI chọn): module nào có endpoint công khai
  cần `Cache-Control: public, no-cache` + ETag cho lớp cache / CDN của kernel, hay trả secret chỉ hiện một lần, đều cần
  hai kiểu bọc này; bắt module bật `unstable` cho chúng là trái hợp đồng "module chỉ dùng API ổn định". Chữ ký không lộ
  kiểu thư viện bọc (`PublicCache::{new, revalidate, with_etag}`, `NoStore(T)` trường công khai, đóng theo bản chất).
  Đường `unstable::http::{PublicCache, NoStore}` đã gỡ. Phần còn lại của header trả lời (`Replayed`, tải file) vẫn ở
  `unstable::http`.
- **Hợp đồng dữ liệu của người không có tài khoản là ổn định** (22/12/2026, do AI chọn, theo yêu cầu của module ở repo
  riêng): `kernel::privacy::{Subject, SubjectData, SubjectConsents, SubjectConsent, CurrentNotice, ConsentChannel,
  Guardian, GuardianRelation}` và `DormantContext::subject_data`. Đặt ở kernel, module `privacy` cài, vì `api` Rust của
  module không thuộc SemVer; module ngoài không phụ thuộc crate `autoxide-privacy`. `SubjectConsents` chỉ có bốn hàm
  module cần (thông báo hiện hành, ghi, hỏi, token rút); phần còn lại (`subject_id`, `request_token`,
  `record_birth_date`) ở `autoxide_privacy::api::Subjects`, không ổn định.
- **Chống spam form công khai và giới hạn số lần lên ổn định** (22/12/2026, do AI chọn, theo yêu cầu của module ở repo
  riêng): `antispam::{SpamGuard, Submission, Limits, Checked, Verdict, Claim}`, `throttle::{Throttle, Outcome,
  address_key}`, bảng phụ bằng `HelperTable::{Throttle, AntispamNonces}`. Scope của form là `<module>:<form>` và chỉ ra
  bảng nonce, nên `Checked::claim(&transaction, result)` không nhận lại khách hay tên module (truyền lệch là token dùng
  lại được). Kernel tự dọn cả hai bảng mỗi giờ. Phần dựng / thay `SpamGuard`, `Throttle::{check, record, take, purge}` ở
  lại `unstable`: `check` rồi `record` cho nhiều lượt đồng thời lọt, module dùng `hit` rồi `refund`.
- **Trần thân request riêng khai ở `Routes::body_limit(byte)`** (22/12/2026, do AI chọn, theo yêu cầu của module ở repo
  riêng), như `no_store`: nhỏ hay lớn hơn mức chung, lấy được từ cấu hình. Không khai bằng đường dẫn trong `Manifest`:
  gõ sai đường dẫn thì route âm thầm giữ mức chung.
- **`#[autoxide_macros::unstable_pub]`** trên phương thức của kiểu ổn định mà chữ ký nhắc kiểu thử nghiệm, vì Rust không
  có `pub` theo điều kiện và chép đôi thân hàm thì dễ lệch.
- **`api` Rust của module** (kể cả core / official) không thuộc SemVer: người ngoài dùng REST / MCP / event; hạng module
  chỉ áp cho giao thức ngoài và dữ liệu. Không có gate `module-api-tier`, `semver` không kiểm crate module trừ
  ba ngoại lệ dưới (chủ dự án 05/12). **Ngoại lệ** (chủ dự án, 21/12/2026): `autoxide_files::api` và
  `autoxide_files::module` là hợp đồng ổn định, vì module nghiệp vụ ở repo riêng cần đọc file, gắn file và lấy địa chỉ
  công khai qua Rust; `stable-signatures` và `semver` kiểm crate `autoxide-files`, mọi mục `pub` của nó (cả `Scanner`) ở
  `xtask/stable-surface.txt`. Vì `Files::open`, `Attachments::open`, `Scanner::scan` nhận / trả luồng byte, `ByteStream`
  lên ổn định ở `autoxide_kernel::stream` (đường `unstable::storage::ByteStream` đã gỡ; trait `Storage` vẫn ở
  `unstable::storage`). **Ngoại lệ thứ hai** (chủ dự án, 24/12/2026): `autoxide_notifications::api` và
  `autoxide_notifications::module`, vì "báo đúng người có quyền" là việc mọi module phải làm và đây là đường duy nhất. Kiểm
  như `files`; bản giả `api::testing::FakeNotifier` cũng là hợp đồng. `Variable` lên ổn định ở
  `autoxide_kernel::template`; bộ dựng mẫu vẫn ở `unstable::template`. **Ngoại lệ thứ ba** (26/12/2026, theo yêu cầu
  của module ở repo riêng): `autoxide_address::api` và `autoxide_address::module`, vì địa chỉ theo danh mục hành chính là thứ mọi module
  có địa chỉ phải kiểm như nhau. Bản giả `api::testing::FakeAdministrativeUnits` có ở bản dựng mặc định, không sau feature: nó chỉ là dữ liệu
  trong bộ nhớ. Giới hạn (cả ba crate): chính chúng bật feature
  `unstable` của kernel nên bản dựng nào có chúng cũng bật theo; mã của module ngoài vẫn bị luật `unstable-feature` chặn.
  Muốn hết hẳn phải tách `api` thành crate riêng, chưa đáng: thêm hai crate phát hành mà module ngoài không được lợi gì.
- **Tìm chữ, gửi file dạng luồng lên ổn định** (24/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng):
  `autoxide_kernel::search` (kết quả của `fold`, `normalize`, `word_key` là hợp đồng vì module lưu chúng);
  `http::{StreamedDownload, RangeRequest, RequestedRange, IsHead}`. `StreamedDownload::resumable` nhận luồng của cả file rồi
  đọc bỏ phần đầu, vì `Attachments::open` không mở được từ giữa; nơi mở được thì dùng `RangeRequest::resolve` + `range`.
- **`#[non_exhaustive]`** cho kiểu sẽ lớn thêm; `match` ngoài crate có `_` an toàn (bỏ qua + `warn`, hay từ chối). Enum
  quyết định cho / không cho và tiền giữ exhaustive (`xtask/exhaustive-allow.txt`, `match` không `_`), vì biến thể mới
  phải làm vỡ biên dịch ở chỗ quyết định.
- **Module ở repo riêng** ghép bằng `Autoxide::new().module(…)`, đăng ký sau module chính thức, qua cùng bộ lọc
  `AUTOXIDE_MODULES`, mặc định bật (chủ dự án).
- **`cargo autoxide`** (`crates/cli`, `new` / `check` cho module ngoài): tên vậy vì binary `autoxide` là máy chủ; không
  phụ thuộc crate nào của core để cài nhanh, không cần mã nguồn core; luật module nằm ở thư viện này, `xtask` gọi lại.
  Khuôn một nguồn là `examples/external-module`; repo sinh ra ghim core bằng tag `v<phiên bản CLI>` vì CLI và core
  phát hành cùng phiên bản.
- **Không crate nào đăng lên kho gói** (chủ dự án, 25/12/2026): `[workspace.package] publish = false`, crate nào cũng thừa
  hưởng. Crate nội bộ chỉ khai `path`, không ghim `version`: cargo lấy cả bộ từ cùng một tag git nên bản ghim không bảo vệ
  gì. Giữ `description`, `license`, `repository`: `cargo about`, `cargo metadata` và `doctor` (kiểm bản mới) đọc chúng.

### Tiện ích kernel
- **Một ngôn ngữ mẫu:** `TemplateEngine` (`minijinja` hộp cát), vì mẫu khách sửa là dữ liệu không tin cậy; không có
  module `email` riêng (chủ dự án).

### Bộ nối nhà cung cấp
- **Bộ nối ở repo riêng** (chủ dự án, 09/12/2026), như module ngoài, sau trait có sẵn của kernel / `notifications` hay
  trait module đó khai; core không đổi hợp đồng vì một nhà cung cấp, không giữ hợp đồng mang tên nhà cung cấp; kênh
  thông báo: email, SMS, web push, đẩy di động, hộp thư. Hướng dẫn: `docs/guides/provider-adapters.md`.
- **Tài khoản nhà cung cấp là của từng khách** (chủ dự án): khách tự cấu hình nhóm cài đặt `connection` (secret mã hoá,
  không ra API / log, chỉ đặt qua REST), cần `kernel.settings.manage` + step-up; thiếu thì `provider.not_configured`,
  không rơi về tài khoản khác. Địa chỉ API là cấu hình người vận hành; khách chỉ chọn `production` | `sandbox`.
- **Webhook nhận vào theo khách** (`autoxide_kernel::inbound`, hạng ổn định; 27/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng): URL
  kết thúc bằng định danh HMAC dẫn xuất (không lưu); tìm khách trước rồi kiểm chữ ký bằng secret của khách đó. Không nhận webhook không
  xác thực, không đặt key trong URL. Module khai `InboundWebhook` và `InboundReceiver` (`check` rồi `receive`), không tự viết route.
  - Kernel giữ phần ai cũng phải làm và dễ quên: trần cỡ thân, tần suất theo địa chỉ gọi, không log thân, gói và chỉ đọc, và **nhận một lần**.
    Mã thông báo ghi vào `kernel_inbound_deliveries` cùng transaction với dữ liệu của module: hai máy chủ nhận chồng nhau vẫn một lần, `receive`
    hỏng thì gửi lại được nhận. Câu trả lời cũng lưu (≤ 4 KiB) vì có nhà cung cấp gửi lại tới khi đọc đúng câu họ chờ.
  - Nhớ 30 ngày (`REMEMBERED_DAYS`): dài hơn thời gian gửi lại thường gặp; không giữ mãi vì bảng lớn theo số thông báo.
  - Tách / gộp: hỏi lần lượt khách cấp địa chỉ rồi những khách giữ dữ liệu của nó, mỗi khách bằng secret của mình. Không hỏi khách sau khi chưa có
    câu trả lời của khách trước, vì hai khách có thể cùng secret: khách trước đang dời thì 503 ngay; tạm khoá hay ngoài gói thì vẫn hỏi `check`
    (chỉ đọc), đúng là của nó thì trả lý do của nó. Dấu đã nhận được chép sang khách mới, vì địa chỉ cũ tới cả hai khách.
  - Mọi khách từ chối mà địa chỉ từng qua một lượt tách / gộp thì 503 `inbound.not_accepted`, không 401 và không dùng câu `refusal` của module: khách
    nhận có thể chưa đặt secret, câu 2xx sẽ làm mất thông báo thật. Kế hoạch tách / gộp nêu tên các kết nối phải đặt lại.
    Đổi lại: chữ ký sai ở một địa chỉ từng tách / gộp nhận 503 mãi, nên ai có địa chỉ đó biết khách từng tách / gộp và đẩy được tỉ lệ 5xx lên.
  - `InboundRequest::issued_by()` nêu khách đã cấp địa chỉ đang được gọi, để module phân biệt hai tài khoản ở cùng nhà cung cấp sau khi gộp khách.
    Trả thẳng `TenantId` như `LinkTenants::issued_by()` đã làm, không trả mã che: module cần lưu và so được với khách của chính nó, và ID này đã nằm
    trong địa chỉ (`t<id>.…`). Chỉ code của module thấy; hợp đồng cấm hiện cho người dùng hay dùng để mở khách đó (mở khách khác vẫn phải khai lý do).
  - Địa chỉ thật không tính vào trần chung theo IP của máy chủ (`CountedRequest::uncount`): một nhà cung cấp gửi cho mọi khách từ vài IP. Request mà
    trần của webhook không đếm (vượt trần, khách đang bảo trì hay đã xoá) thì trần chung lại đếm, không thì ai có một địa chỉ thật gửi được không giới
    hạn. Hệ quả: nhà cung cấp gửi dồn hơn 60 request cho một khách đang bảo trì thì thông báo của khách khác từ cùng IP nhận 429 (tối đa một phút
    sau request cuối) rồi gửi lại.
  Giới hạn: sau khi tách hai khách có thể giữ cùng secret: `check` phải tìm bản ghi mà thông báo nói tới, không thì khách cấp địa chỉ nhận hết. Dấu đã
  nhận tính theo địa chỉ (hai tài khoản có thể đánh số trùng nhau), nên một thông báo gửi lại tới địa chỉ KHÁC được nhận lần nữa.

## Database, dữ liệu, job, event

### Database và kết nối
- **Database hỗ trợ.** SQLite (dev, test, bản cài nhỏ một máy) và PostgreSQL 19 (production), đổi bằng `DATABASE_URL`
  (chủ dự án, 25/12/2026: chỉ hỗ trợ và chỉ test bản 19). MySQL không cam kết, MongoDB ngoài phạm vi (chủ dự án).
  Giới hạn: người chạy bản cũ hơn phải nâng PostgreSQL trước; `doctor` chỉ cảnh báo, máy chủ vẫn chạy. Luật không dùng
  tính năng chỉ PostgreSQL có giữ nguyên.
- **UUIDv7.** Thứ tự ID = thứ tự tạo, dùng được cho pagination; đổi lại ID lộ thời điểm tạo (chủ dự án).
- **Tách đọc / ghi.** Phía ghi SQLite đúng một kết nối (WAL, `synchronous=NORMAL`, foreign key bật); kết nối đọc bị
  database cấm ghi (SQLite read-only, Postgres `default_transaction_read_only=on`). SQLite `begin_write()` là
  `BEGIN IMMEDIATE` (chủ dự án).
  Vì: SQLite một người ghi — ghi xếp hàng trong ứng dụng thay vì tranh lock; `DEFERRED` gây "database is locked"; ghi
  nhầm qua handle đọc hỏng ngay trên cả hai database, không chạy lọt ở một bên.
- **Cấu hình.** SQLite trong bộ nhớ bị từ chối; `DATABASE_READ_URL` (replica) chỉ cho Postgres;
  `AUTOXIDE_DATABASE_WAIT_SECONDS` vừa là chờ kết nối rảnh vừa là chờ lock ghi.
- **Đọc bản vừa commit bằng `read_latest()`**, không `begin_write()` rồi rollback; có replica thì đi pool chỉ đọc riêng
  trên database chính (`autoxide-latest`), không mượn kết nối ghi. Mỗi câu một lượt đọc, không snapshot giữa các câu.
  Vì: dưới tải ghi `begin_write` + rollback p50 ~6,6 ms, `read_latest` ~0,15 ms.
- **Không có lint cho luật `read()` / `read_latest()`**: thử đếm hàm vừa đọc `read()` vừa mở transaction ghi ra 204 hàm,
  phần lớn báo nhầm; dựa vào luật `CLAUDE.md` và test `TestDatabase::freeze_reads` của từng service.
- **Transaction chỉ đọc một cách**: `database::begin_read_only` (snapshot, dời khách, câu có trần thời gian). Riêng
  SQLite, câu có trần chạy thẳng trên sqlx (progress handler phải gắn đúng kết nối) và tự báo câu cho
  `observe_statements`.
  Giới hạn: đường tìm kiếm công khai thêm một lượt khứ hồi trên Postgres — chưa đo thấy chậm, đổi lấy một cách làm.
- **Xung đột tạm thời** (Postgres `40001`/`40P01`, SQLite `BUSY`/`LOCKED`) chạy lại bằng `write_with_retry`; lỗi khác,
  kể cả vi phạm unique, trả ngay.
- **Trần thời gian câu phía server cho Postgres:** `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` (mặc định 60, `0` tắt)
  đặt `statement_timeout` và `idle_in_transaction_session_timeout` cho mọi kết nối của pool ghi / đọc (không cho kết
  nối khoá migration). Việc dài của kernel bỏ trần trong transaction của nó (`database::unbounded`, `SET LOCAL`):
  migration schema, snapshot, chép / xoá / xuất dữ liệu khách, backup.
  Vì: huỷ future của sqlx (request hết giờ) không dừng câu trên server — kết nối trả về pool chờ câu chạy xong, câu giữ
  lock tới khi xong. SQLite không có server riêng: người ghi khác chờ tối đa `busy_timeout` rồi báo lỗi, không cần trần.
  Giới hạn: câu của module chạy trong job (không qua snapshot) cũng chịu trần — việc dài phải chia lô.
- **Dọn theo hạn lưu xoá theo lô một cách:** `db::delete_in_batches` (tối đa 1 000 dòng mỗi câu tới khi hết; trên pool mỗi
  lô tự commit). Job đã xong, job_runs, nhật ký request, bảng thay đổi, token một lần, throttle dùng chung.
  Vì: một câu xoá cả bảng (lần dọn đầu sau khi máy nghỉ lâu) giữ người ghi duy nhất của SQLite.

### Lớp dữ liệu `autoxide_kernel::db`
- **`Record`, không `ActiveModel`.** `#[derive(Record)]` bắt buộc `scope = tenant|global`, cột là hằng có kiểu, tiền tố
  bảng = tên module kiểm lúc biên dịch. Vì: bản lớn của thư viện không được buộc module sửa.
- **Handle quyết khách.** `tenant.db()` tự lọc record `tenant`; `database.db()` không nhận record `tenant` (lỗi biên
  dịch); quét mọi khách bằng `sweep_all_tenants(&REASON)?` với lý do khai. `Db` / `AllTenants` chỉ lấy từ `StartContext`.
- **Đọc có trần thời gian** `within(limit)`: database tự dừng câu (cả khi future bị drop) → `503 db.query_timeout`.
- **Sắp theo cột có `NULL`: `NULL` là giá trị lớn nhất, trên cả hai database** (28/12/2026, do AI chọn): `order_asc` để
  cuối, `order_desc` để đầu; cần ngược lại thì gọi `order_asc_nulls_first` / `order_desc_nulls_last`.
  Vì: hai database mặc định ngược nhau; đây là thứ tự gốc của index Postgres nên không phải sắp lại.
  Giới hạn: hai hàm chiều ngược lại không đi theo index thường của Postgres; hàng lớn thì lọc hẹp trước.
- **SQL viết tay là hạng thử nghiệm**: `db.sql(…)` ở trait `unstable::db::SqlQueries`, không ở `Queries` ổn định; trên
  `TenantDb` bắt buộc `:tenant`; gate `raw-statement` chặn `Statement::from_sql_and_values`; khoá theo tên dùng
  `Tx::lock_key`. Ngoài module, SQL viết tay chỉ cho lệnh bộ dựng không biểu diễn được, vd Postgres `CREATE` /
  `DROP DATABASE` trong helper test của testkit.
  Vì: chữ trong câu SQL không được trình biên dịch kiểm như bộ dựng truy vấn, nên không hứa SemVer.
  Thiếu hình dạng truy vấn trong bộ dựng thì thêm vào kernel, không viết `.sql(` trong module: "dòng mới nhất mỗi
  khoá" là `Find::newest_per` (một `UNION ALL`, mỗi khoá một lần tra index `ORDER BY … DESC LIMIT 1`; kernel gắn
  `tenant_id` từng nhánh; `webhooks` dùng cho lần gửi mới nhất mỗi endpoint).
  Giới hạn: chốt từ chối câu đổi trạng thái phiên (`db/sql/session.rs`) chỉ bắt sớm lỗi người viết module, không phải
  ranh giới bảo mật.
- **Xoá mềm / thùng rác dùng chung** (record khai `soft_delete`; áp cho `notes`, `files`): đọc mặc định bỏ dòng đã xoá;
  `delete` xoá cả thùng rác (xoá dữ liệu cá nhân dọn cả thùng rác); unique chỉ trên dòng sống (`Index::live_only`);
  kernel dọn sau `AUTOXIDE_TRASH_RETENTION_DAYS` (30). Thùng rác (xem, khôi phục, xoá vĩnh viễn) chỉ theo phạm vi, không theo
  chia sẻ: chủ không thu hồi được chia sẻ của bản ghi đã xoá, nên người được chia mất nó tới khi nó được khôi phục. Dòng trong thùng rác vẫn tính hạn mức tới khi xoá vĩnh viễn, để
  khôi phục không cần giữ chỗ và không lệch sổ khi khôi phục đồng thời. Xoá vĩnh viễn do agent AI gọi cần người duyệt.

### Thời gian
- **Kiểu của kernel.** `autoxide_kernel::time::{Timestamp, Date}` (bọc `jiff` 1.0, múi giờ IANA nhúng binary); module
  không khai `jiff` / `chrono`. JSON RFC 3339 đuôi `Z`.
- **Giá trị nào dựng được thì cả hai database giữ được** (24/12/2026, do AI chọn): `Date` từ 0001-01-01 tới 9999-12-31,
  `Timestamp` từ `MIN` (0001-01-01) tới `MAX` (9999-12-30T22:00:00.999999Z); ngoài khoảng thì hàm dựng và phép tính trả
  `None` / lỗi, phép chuyển từ kiểu `jiff` và toán tử `+` / `-` kẹp về biên. Chặn lúc dựng, không lúc ghi. Vì: Postgres
  không có năm 0, làm tròn nano giây quá `MAX` ra ngoài khoảng đọc được; SQLite ghi năm âm rồi đọc lại lỗi.
- **Múi giờ một cách**: tên IANA từ cài đặt `organizations.timezone` của nút (kế thừa theo cây, mặc định UTC); module
  không giữ độ lệch UTC hay múi giờ riêng; giờ mùa hè qua `TimeZone` của kernel. Thời điểm lưu UTC (chủ dự án).
- **Một nguồn giờ: `Timestamp::now()`**, không hàm `now()` riêng trong kernel / module. Nó đọc đồng hồ gắn vào task
  hiện tại (`tokio::task_local`, `unstable::time::Clock`) nếu có, không thì giờ hệ thống. Testkit gắn một đồng hồ cho
  mỗi `TestDatabase::run` (`TestDatabase::clock` / `TestApp::clock`: `set`, `advance`); kernel mang nó sang task tách ra
  thay request (`DetachedTasks`) và job của `Worker`, nên service, handler, job (`run_at`) cùng thấy.
  Vì: test luật theo thời gian không chờ, không so giờ thật; gắn theo task chứ không biến toàn cục nên test song song
  không rò sang nhau; chạy thật chỉ tốn một lần đọc thread-local.
  Giới hạn: không áp cho giờ database tự lấy trong câu SQL (lease theo đồng hồ database điều khiển), `Instant` (đo
  khoảng, timeout), giờ nằm trong ID `Uuid::now_v7()` (audit `occurred_at`, tuổi file, tuổi tài khoản, cursor đọc giờ từ ID vẫn theo
  giờ thật), task tự `tokio::spawn` của test hay module (event `auth` ghi trong task tách khi đăng nhập sai), vòng nền
  dựng sẵn của app.

### Tiền
- **Biểu diễn.** Số nguyên đơn vị nhỏ nhất (`i64`) + mã ISO 4217 đang lưu hành, hai cột `<tên>_minor` + `<tên>_currency`
  (chủ dự án). JSON `{"amount": "<chuỗi số nguyên>", "currency"}`, vì JavaScript hỏng số > 2⁵³.
- **Kernel chỉ giữ bảng mã tiền tệ** (`currency::Currency`, `CURRENCIES`); phép tính tiền (kiểm tràn, chia phần) thuộc
  module dùng tiền, không có kiểu `Money` chung (chủ dự án 09/12/2026).
- **Core không giữ tiền người mua**: tiền chỉ qua đối tác có giấy phép (module ở repo riêng) (chủ dự án).
  Căn cứ: thu rồi chi lại là trung gian thanh toán cần giấy phép NHNN (NĐ 52/2024/NĐ-CP, TT 40/2024/TT-NHNN).

### Khoá và ghi đồng thời
- **Khoá dòng** bằng `find::<R>().for_update()` / `for_share()` trên transaction ghi; không mẹo `UPDATE` không đổi gì.
- **Cộng trừ có cận** bằng `Update::adjust` (một câu `UPDATE`), vì SQLite âm thầm đổi tràn số thành số thực.
- **Khoá theo tên** `Tx::lock_key("<module>.…")` cho việc không có dòng ổn định để khoá (vd đếm-rồi-chèn); nhiều khoá
  lấy cùng thứ tự.
- **Đối soát số liệu ở database khác** (vd hạn mức của gói): chụp sổ, đếm ngoài transaction, khoá dòng rồi chụp lại; chỉ
  ghi khi sổ không đổi, thử lại tối đa 3 lần.
- **Dời số liệu giữa hai kho**: cùng database thì xoá + chèn trong một transaction; khác database thì chèn (bỏ trùng)
  rồi xoá.

### Migration
- **Bộ chạy của kernel**, không `sea-orm-migration`: mỗi migration schema chạy cùng dòng lịch sử trong MỘT transaction
  trên cả hai database; data upgrade (`Manifest::upgrades`) chạy ngoài transaction, chạy lại được. Bảng `<m>_migrations`
  giữ cột `version` + `applied_at` (giây Unix).
- **`Migration` + `Plan` không lộ sea-query / SeaORM**, để chữ ký ổn định qua bản lớn của thư viện: `up` / `down` đồng
  bộ chỉ ghi bước, kernel dựng SQL. Kế hoạch là dữ liệu: `rollback` chạy thử `down`, gate `migration-safety` đọc thân
  `fn up`.
- **Dựng lại bảng bằng `Plan::rebuild_table`** (hạng ổn định, cùng `migration::Rebuild`), không tự ghép tạo → chép →
  bỏ → đổi tên. Trên SQLite, migration có bước này chạy trên một kết nối riêng mở với foreign key tắt, soát
  `PRAGMA foreign_key_check` toàn database trước khi commit; trên Postgres kernel gỡ rồi gắn lại foreign key của bảng con.
  Giữ index, trigger, bộ đếm của cột tự tăng và (SQLite) `rowid`, vì chỉ mục FTS5 trỏ theo `rowid`. Cột bị bỏ phải nêu
  tên, và không còn index, trigger hay foreign key nào dùng nó (thân hàm trigger của Postgres thì không dò được). Bảng
  Postgres có row level security, phân mảnh hay view đọc nó thì từ chối.
  `drop_table` không bị chặn: `down` cần nó. Gate `migration-safety` đòi lý do cho mọi `rebuild_table` trong `up`.
  Vì: SQLite đang bật foreign key thì `DROP TABLE` xoá ngầm từng dòng, kéo theo `ON DELETE` của bảng con, và trong
  transaction không tắt được. Kết nối riêng thay vì tắt / bật kết nối ghi chung: không nhánh lỗi, panic hay huỷ nào để
  sót foreign key tắt, và không câu ghi nào khác lọt vào lúc tắt.
  Giới hạn: foreign key tắt cho cả migration đó nên `DELETE` trong nó không kéo theo bảng con (soát cuối sẽ chặn); chạy
  thử lùi bản qua bước này luôn đo trên bản sao SQLite, kể cả khi máy chủ đã dừng.
- **Bước dữ liệu là `DataStep`** (`db::MigrationDb`, quét mọi khách, trong transaction của migration): đọc `find`, ghi
  theo lô `update_by_key` (record cấp khách khớp cả `tenant_id`), thêm bằng `insert_many`, qua record riêng tư khai **trong file migration**
  (chỉ cột cần, theo schema lúc đó, không khai `Manifest::records`, không dùng record của module); `sql(…)` chỉ cho việc
  record không diễn đạt được. Test bằng `TestDatabase::run_upgrade` trên cả hai database. Gate `raw-sql` không tính
  file migration (`src/migration.rs`, `src/migration/**`), `record-registered` không tính record riêng tư ở đó;
  `raw-database` vẫn áp.
  Vì: entity đổi theo bản, còn migration cũ phải chạy mãi trên schema của thời nó.
- **Viết lại mã Rust của migration đã commit** chỉ khi ảnh chụp `xtask/migration-schema/<module>.<sqlite|postgres>.txt`
  không đổi (sinh lại: `cargo xtask migration-schema`); chỉ có DDL thì được sinh máy móc `plan.sql_for(…)` từ câu cũ.
  Tên migration không bao giờ đổi.
- **Sở hữu bảng kiểm sau khi migrate** (`schema_ownership_violations`): bảng thiếu tiền tố, foreign key sang module
  khác.
- **Gộp migration trước bản phát hành đầu**: mỗi module một `m0001_create_<module>` (không có database cũ cần nâng); từ
  bản phát hành đầu, migration đã phát hành không sửa — thêm migration mới (chủ dự án, 09/12/2026). `audit` thêm
  `u0001_sign_chain_heads` vì ký đầu chuỗi cần khoá chương trình. Bảng phụ của kernel tạo bằng hàm ghi vào `Plan` ở dạng
  cuối (`helper_tables` với `HelperTable`; `unstable::{tokens, sync}::create_table`).
- **"Đã phát hành"** = có trong `crates/app/migration-releases.json` (nhúng binary; phát hành chạy
  `cargo xtask migration-releases record X.Y.Z`). Bản đang cài suy từ migration đã áp, không có cột phiên bản.
- **Khoá migration** `MigrationLock` cho mọi đường migrate; placement có khoá riêng + một lượt `active` trong
  `kernel_migration_runs`, để lượt dài trên placement không chặn máy chủ chỉ migrate database chính. `migrate up --all`:
  placement hỏng thành `behind`, không chặn placement sau (mã thoát 1); chạy lại tiếp từ chỗ dừng.
- **Migrate lúc khởi động tắt mặc định** (`AUTOXIDE_MIGRATE_ON_START`); production chạy `autoxide upgrade` mỗi deploy.
  Mật khẩu quản trị viên đầu tiên chỉ ghi vào file `0600` (`AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_OUT`, không ghi được thì
  lỗi khởi động), không vào log; đọc / xoá bằng `autoxide initial-password [--remove]` vì image distroless không có
  shell.
- **Nâng cấp bảng phụ trợ của kernel** (`HelperTable::Events` / `Jobs`, `data/migration/helpers.rs`): migration của module
  đã phát hành không sửa, nên khi kernel cần thêm index / cột cho bảng phụ thì khai một bước `h<số>_<việc>` ở `UPGRADES`
  (chỉ thêm cuối). Migrator chèn nó ngay sau migration tạo bảng phụ, trong cùng transaction, ghi vào
  `<module>_migrations` như migration của module — module ở repo khác cũng nhận mà không thêm migration. Bước `h` chạy lại
  được (`IF NOT EXISTS`) và tự giữ luật mở rộng rồi thu hẹp (gate `migration-safety` không quét nó).
  Rollback: bước `h` do bản của KERNEL quyết (kể cả với module bản phát hành không theo dõi): bản đích của kernel chưa có
  nó thì gỡ, để binary bản cũ không thấy tên lạ; và nó đi theo migration tạo bảng, gỡ trước khi bảng bị bỏ.
  Vì: kernel biết các migration tạo bảng phụ bằng cách ghi `up` một lần với backend SQLite, nên `helper_tables` phải được
  gọi giống nhau trên cả hai database.

### Nâng cấp, lùi bản, backup
- **`autoxide upgrade` là đường nâng cấp**: kiểm bảng tương thích (`OLDEST_UPGRADE_FROM`, `MANUAL_STEPS`), backup
  database còn migration chờ, migrate, chạy `doctor`; chạy lại tự làm tiếp; báo cáo không bao giờ chứa URL database.
  Compose chạy service `upgrade` trước `app`; Kubernetes chạy `Job` `upgrade --backup recent --backup-max-age-hours 30`.
- **Pool cỡ lệnh cho CLI** (`upgrade`: tối đa 2 ghi + 2 đọc mỗi database); mọi lệnh CLI đóng bằng `Runtime::close()`.
  Vì: pool cỡ máy chủ phình khi máy bận (sqlx trả kết nối bằng task nền), từng làm Postgres `too many clients`.
- **Lùi bản bằng binary MỚI** (`autoxide rollback --to X.Y.Z`, cần `--yes`, mất dữ liệu cần `--accept-data-loss`);
  migration `irreversible()` thì từ chối → khôi phục backup. Chờ `events_pending` về 0 trước khi lùi qua bảng thử lại
  event.
- **Một định dạng backup trung lập** (`autoxide backup|restore`: SQLite + file, quyền `0700`) cho mọi cách cài, không
  cần công cụ ngoài; `backup.json` ghi sau cùng (thiếu thì restore từ chối); restore từ chối symbolic link.
- **Bảng không có chủ không chép được** (không có migration dựng lại): `backup` / `upgrade` dừng và kể tên, trừ khi
  `--leave-out-unowned`; backup theo lịch bỏ qua kèm cảnh báo, vì dừng thì mất cả bản backup. Cài đặt của module đang
  tắt được giữ.
- **Chép giữa hai database**: `autoxide copy --to <URL>` / `--to-stdin`, đích phải trống, một transaction ở đích.
- **`doctor` kiểm bản mới** qua `Location` của `/releases/latest`; tắt bằng `AUTOXIDE_UPDATE_CHECK=false`.

### Event (transactional outbox)
- **Tên và đăng ký.** Event `<module>.<việc>`, payload JSON; nghe event không ai khai là lỗi khởi động. Payload không
  bao giờ chứa mật khẩu, hash, secret, token, API key.
- **Giao từng bên nhận độc lập**: bên lỗi không chặn bên sau, thử lại / dead-letter riêng bên đó; event `NEVER_GIVE_UP`
  (xoá người dùng, xoá chủ thể, thu hồi truy cập / API key / OAuth) không bao giờ vào dead-letter. Lỗi tra khách tạm thời thì hoãn,
  không đánh dấu hỏng (mất event vì lỗi tạm). Đã giao xoá sau 7 ngày; dead-letter giữ 90 ngày để người vận hành xem.
- **Không giữ thứ tự.** Giao ít nhất một lần và không theo thứ tự, kể cả event của cùng một bản ghi: lượt giao lỗi
  thử lại riêng trong khi event sau đi tiếp, nhiều tiến trình cùng giao, id lấy lúc ghi chứ không lúc commit. Bên nhận
  so `occurred_at` (hay phiên bản trong payload) với thứ đã lưu, bỏ cái cũ hơn; doc `Subscription`,
  `StartContext::subscribe`.
  Vì: giữ thứ tự thì một bên nhận lỗi chặn mọi event sau của nó, ngược với "giao từng bên nhận độc lập".
- **Event lỡ lúc module tắt không giao bù; module tự đối chiếu.** Module khai `Manifest::after_missed_events(<loại job>)`;
  bộ phát xếp một job loại đó cho khách, cùng transaction với lúc đánh dấu event đã giao mà thiếu module (máy chủ tắt
  module, gói không có module, gói chỉ đọc). Job tự nằm chờ tới khi module bật lại; mỗi khách tối đa một job chờ.
  Vì: giao bù phải giữ outbox theo module tắt lâu nhất và vẫn sai khi event đã dọn; đối chiếu theo trạng thái hiện tại thì
  đúng dù tắt bao lâu, không thêm bảng, và hạn giữ outbox không đổi.
  Giới hạn: không cho biết đã lỡ event nào; module tắt ở máy chủ không `start` nên không biết nó nghe gì — event nào của
  khách cũng tính; lần cài đầu tiên không tính là bật lại.
- **Trường băm** `EventInfo::hashed(&["after.email"])`: trường payload (đường dẫn chấm) mà bên lưu lâu (audit) chỉ giữ
  dạng băm; xuất `hashed` trong `docs/events.json`. Danh mục từ chối đường dẫn sai cú pháp, trùng, hay không có trong
  schema payload (`EventInfo::of`); `api-diff` cảnh báo khi bỏ một trường khỏi `hashed`. Bên nhận ngắn hạn (webhook,
  stream) vẫn nhận nguyên payload — chặn bằng `personal`.
- **Nguồn request** `Delivered::origin: Option<RequestOrigin>` (`request_id`, `client_ip`, `client_port`; kiểu thuộc
  bề mặt ổn định, `xtask/stable-surface.txt`): lớp HTTP (`client::attach`, chung cho REST, GraphQL, MCP) đặt
  task-local mỗi request, `Outbox::record` ghi vào ba cột NULL `request_id VARCHAR(64)`, `client_ip VARCHAR(45)`, `client_port INTEGER` của `<module>_events` (bước nâng cấp bảng
  phụ `h0002_events_request_origin`). Lệnh idempotency chạy tách vẫn mang nguồn; lời gọi trong (GraphQL, lô sync) giữ
  nguồn request ngoài; job, CLI, handler event → `None`. IP theo cấu hình proxy tin cậy hiện có. Cổng: cổng kết nối khi
  client nối thẳng; sau proxy chỉ từ CHÍNH phần tử header đã cho ra IP (`AUTOXIDE_HTTP_CLIENT_IP_HEADER=Forwarded` →
  `for="ip:port"`; `X-Forwarded-For` → `ip:port`), không có cổng thì `None`, không bao giờ đọc header khác.
  Vì: đọc `Forwarded` cạnh `X-Forwarded-For` thì proxy chuyển nguyên `Forwarded` (nginx mặc định) để client tự chọn
  cổng. `request_id` client gửi tối đa 64 ký tự (bằng cột), để id trong log và trong event là một. Bảng event bị tạo
  lại sau `h0002` (thiếu cột): sổ bảng đọc từ schema lúc khởi động, kernel không ghi / đọc ba cột đó (như
  `traceparent`).
  Căn cứ: NĐ 333/2026/NĐ-CP Điều 16 khoản 6 điểm b, c (hiệu lực 19/08/2026, Điều 30; Công báo số 499 ngày 04/09/2026):
  nhật ký hệ thống có tài khoản, thời gian, địa chỉ IP, cổng nguồn; truy xuất được ít nhất 12 tháng. Do AI rà
  17/12/2026, đọc bản PDF Công báo số 499 (congbao.chinhphu.vn).
  Giới hạn: bảng event chỉ giữ ngắn (đã giao xoá sau 7 ngày, dead-letter 90 ngày); giữ ≥ 12 tháng là việc của bên lưu
  lâu (audit).
- **Đơn vị của event** đọc duy nhất qua `Delivered::org_id()`, chỉ với event khai `EventInfo::about_unit()`: event khác
  trả `None` dù payload có `org_id` (có thể mang nghĩa khác), để người nhận theo nhánh không nhận nhầm. `Outbox::record`
  từ chối event `about_unit` thiếu `org_id`; test của crate `autoxide` bắt event chưa khai của module có bảng mang
  `org_id`. Event nhiều đơn vị lấy đơn vị nắm việc (`null` nếu không có đơn vị chung); `about_tenant` chỉ cho event
  không thuộc một đơn vị (bảng không có cột đơn vị, việc gom nhiều đơn vị, file riêng của người dùng).
- **Đổi event** = phát `<tên>_v2` song song, khai cũ `EventInfo::deprecated(since, successor)`, phát tiếp tới bản major
  sau; hợp đồng ở `docs/events.json`. Khai trên `EventInfo` vì event không có route; không thêm header webhook vì thân
  đã nêu `type`.
- **Payload có kiểu**: `EventInfo::of::<Payload>(…)`, schema khai một lần cạnh kiểu; `Outbox::record` từ chối kiểu khác.
  `api-diff` coi thêm trường bắt buộc là phá vỡ, vì event bản cũ còn trong outbox được giao sau nâng cấp. Event của
  kernel và mọi module bắt buộc có schema (`event-payload`, với module thử nghiệm là `event-payload-experimental`);
  không có danh sách miễn.

### Audit
- **Module `audit` nhận mọi event**, khoá chính = ID event, chỉ thêm. Mỗi khách một chuỗi HMAC có khoá (`audit-v2`; khoá
  bọc bằng khoá bản cài để xoá khách vẫn kiểm được), mọi đầu chuỗi có chữ ký; cách băm đã dùng không sửa, đổi thì thêm
  phiên bản. Xoá dữ liệu cá nhân giữ `payload_hash` nên chuỗi vẫn kiểm được. Chi tiết: `modules/audit/src/chain.rs`.
- **Neo ra ngoài**: job `audit.anchor` mỗi 15 phút ký checkpoint Ed25519, gửi qua `AuditAnchor` (module bộ nối `provides`,
  `audit` `optional`) hay `AUTOXIDE_AUDIT_ANCHOR_DIR`; có cả hai là lỗi khởi động (như máy quét của `files`), không có thì tắt.
  Giới hạn: hở các dòng ghi sau checkpoint mới nhất (≤ 15 phút), và mọi thứ khi không cấu hình nơi lưu.
- **Xoay khoá chuỗi chỉ bằng task người vận hành** (`audit.rotate_chain_key`); không đường tự động nào ký lại bằng
  chứng, lượt dở chỉ làm tiếp khi nêu `resume=true`. Vì: trạng thái "vừa xoay khoá" thì kẻ có khoá cũ bị lộ cộng quyền
  ghi database dựng lại được, tự ký lại là "rửa" bằng chứng giả. Chi tiết: `modules/audit/src/{forgotten,rotation}.rs`.
  Giới hạn (chấp nhận): `resume=true` cho lượt dở không do mình bắt đầu có thể ký lại bằng chứng giả khi không có
  checkpoint ngoài; bộ ghi tra bằng chứng không kiểm chữ ký (kiểm chuỗi vẫn báo); sau một lần lùi `u0001`, lần nâng kế
  tiếp tin dữ liệu `v1` lúc đó, và bằng chứng của khoá cũ mất hiệu lực ở dòng ghi kế tiếp trừ khi chạy task với
  `resume=true` trước (lượt lùi chỉ cho bản trước 0.0.1).
- **Thời hạn giữ audit**: `AUTOXIDE_AUDIT_RETENTION_MONTHS`, mặc định 12 tháng, tháng tính 31 ngày; sàn là dữ liệu có
  ngày hiệu lực (`LEGAL_FLOORS` trong `modules/audit/src/retention.rs`: luật đổi thì thêm dòng): dưới sàn đang hiệu lực
  thì không khởi động, job dọn dùng số lớn hơn giữa cấu hình và sàn hôm nay. `audit.purge` xoá theo đoạn đầu chuỗi,
  không giữa chuỗi; không bắt xuất trước khi dọn.
  **Khách bị xoá hẳn**: ba bảng audit nằm trong `retained_tables` — nhật ký còn đủ thời hạn rồi job mới xoá theo tuổi
  (không kiểm chuỗi), hết dòng thì bỏ đầu chuỗi; khi nhận `kernel.tenant_deleted` (và lại ở mỗi lượt job, lưới an toàn
  khi cache sổ khách còn cũ — handler báo lỗi để giao lại) bỏ `before` / `after` / payload trong `details`, giữ `access`
  (loại + ID đường vào khách) và mọi cột "ai, làm gì, bản ghi nào, lúc nào". Vì: phần giữ lại theo NĐ 333 là nhật ký
  hoạt động; giá trị trước / sau là dữ liệu của bản ghi (có dữ liệu cá nhân của khách hàng của khách) mà mục đích xử lý
  đã hết khi khách bị xoá — Luật 91/2025/QH15 Điều 3 khoản 3 (dữ liệu lưu trong thời gian phù hợp với mục đích xử lý,
  trừ trường hợp pháp luật có quy định khác; do AI rà 17/12/2026, đọc bản Công báo số 971+972, congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf). Dữ liệu audit không mã hoá bằng khoá khách nên huỷ khoá không làm mất khả năng đọc.
  Gộp khách: dòng đã ghi lại ở khách nhận, module dọn ở khách nguồn (`clean_from`); event tới muộn ở khách `merged` /
  `deleted` không được ghi (bộ ghi bỏ qua, có log). Chi tiết: `modules/audit/src/erased.rs`.
  **Niêm chuỗi trước khi xoá**: audit đóng góp `BeforeTenantErased` (chạy trước khi kernel xoá dòng và huỷ khoá; lỗi
  → không xoá gì) ký checkpoint cuối của đầu chuỗi ra nơi lưu ngoài (`erase_seal.rs`; không có nơi lưu thì bỏ qua);
  khoá chuỗi và khoá ký giữ cùng bảng (`retained_keys`), bỏ khi khách đã xoá không còn dòng (event
  `kernel.tenant_deleted` hay job dọn). Giới hạn: chuỗi lỗi khi có nơi lưu thì chặn xoá tới khi người vận hành sửa.
  Giới hạn (chấp nhận): chuỗi trong database của khách đã xoá không kiểm lại trọn (dữ liệu dòng đã bỏ mà không có dòng
  xoá tài khoản); bằng chứng là checkpoint cuối. Doctor bỏ qua nó — máy có cache sổ khách cũ có thể báo hỏng tạm thời
  tới khi cache hết hạn; truy xuất phần giữ lại chỉ bằng SQL của người vận hành (API trả `tenant_not_found`); dòng ghi
  lại khi gộp có `recorded_at` cũ nằm cuối chuỗi nên bị dọn muộn hơn hạn (giữ thừa, không thiếu).
  Căn cứ: NĐ 333/2026/NĐ-CP (Công báo số 499 ngày 04/09/2026) Điều 16 khoản 6 điểm c — thời gian lưu trữ nhật ký hệ
  thống bảo đảm truy xuất được ít nhất 12 tháng — áp cho doanh nghiệp trong nước và nước ngoài cung cấp dịch vụ trên
  mạng viễn thông, Internet, dịch vụ gia tăng trên không gian mạng tại Việt Nam (Điều 16 khoản 1; đối tượng chung Điều
  2); Điều 20 khoản 3 — nhật ký hệ thống phục vụ điều tra, xử lý vi phạm (điểm b khoản 2 Điều 25 Luật An ninh mạng) lưu
  tối thiểu 12 tháng; hiệu lực 19/08/2026 (Điều 30); Điều 31 chỉ giữ NĐ 53/2022 cho hồ sơ thẩm định / đánh giá nhận
  trước ngày hiệu lực. Luật không miễn nghĩa vụ lưu khi khách hàng thôi dùng dịch vụ, nên nhật ký của khách đã xoá vẫn
  phải truy xuất được đủ 12 tháng kể từ lúc ghi. Do AI rà 16/12/2026: đọc toàn văn bản Công báo ký số
  (congbaocdn.chinhphu.vn, Công báo số 499/2026, trang 46–84) — Điều 1, 2, 16, 20, 30, 31; chưa thấy văn bản sửa đổi /
  thay thế (tìm trên chinhphu.vn và các trang tin luật ngày 16/12/2026; vbpl.vn không vào được từ máy rà).
- **Nguồn request trên dòng audit** (NĐ 333/2026 Điều 16 khoản 6 điểm b: nhật ký hệ thống có tối thiểu tài khoản, giờ
  đăng nhập / đăng xuất, IP, cổng nguồn khi đăng nhập / đăng xuất, nhật ký xử lý thông tin đăng tải; điểm c: truy xuất
  được 12 tháng): bộ ghi lưu `Delivered::origin` (request id, IP, cổng nguồn; trống với job / lệnh) vào cột riêng của
  `audit_entry` (`m0005_request_origin`), cả `auth.signed_in` / `signed_out` / `session_expired`. Ký HMAC riêng
  (`origin_mac`, khoá đã ký dòng; dòng mới nào cũng có, kể cả khi không có nguồn) và `origin_mac` nằm trong mã băm `v2`
  của dòng, nên sửa hay xoá nguồn đều bị kiểm chuỗi phát hiện, mà bỏ dữ liệu khi xoá tài khoản / khách (chỉ
  `before` / `after` / `details`) không đụng tới — nguồn mất cùng dòng khi hết hạn lưu (sàn 12 tháng). Bản xuất dữ liệu
  cá nhân kèm nguồn của chính thao tác của người đó. Lùi qua `m0005`: data upgrade `u0002_origin_out_of_chain` (`down`,
  chạy trước khi gỡ cột) kiểm chuỗi rồi băm lại các dòng không kèm chữ ký nguồn và ký lại đầu chuỗi; data upgrade đã
  phát hành (`u0001`) kiểm chuỗi ở schema của thời nó (`chain::verify_without_origins`). IP và cổng chỉ hiện với `audit.read_origin` ở nút gốc; lọc
  `request_id`. Khai `RetentionPolicy` `audit.request_origin` (`security`).
  Vì: nguồn trong `details` sẽ mất khi bỏ dữ liệu tài khoản (chuỗi đòi `details` trống), mà luật bắt giữ nó.
  Căn cứ: do AI rà 17/12/2026, đọc Điều 16 bản Công báo ký số số 499 ngày 04/09/2026 (congbaocdn.chinhphu.vn).
- **Băm theo khai báo của event:** bộ ghi băm các trường event khai `EventInfo::hashed` (giá trị đã trim, chữ thường;
  không phải chuỗi thì văn bản JSON của nó) bằng HMAC-SHA256 với khoá dẫn xuất theo khách
  (`SecretKey::derive_for(tenant, "audit.hashed_field")`), lưu `hmac:<hex>`; đọc từ danh mục event — thêm module không
  sửa audit (`auth` khai cho lời mời và số điện thoại). Cùng giá trị trong một khách ra cùng mã, khác khách ra mã khác.
  Dòng bản cũ ghi SHA-256 không khoá (`sha256:<base64url>`): bản nâng cấp `u0003_unkeyed_hashes` kiểm chuỗi rồi bỏ dữ
  liệu của dòng đó, ký bằng chứng bỏ dữ liệu riêng dòng (`audit_forgotten`, subject
  `audit.entry:<id>`): kiểm chuỗi nhận dòng như dòng của tài khoản đã xoá, tách / gộp chép bằng chứng theo dòng.
  Bản nâng cấp chỉ xét đúng các trường bản đã phát hành từng băm (danh sách viết cứng trong `u0003`), để nguyên khách
  có chuỗi / khoá chuỗi không kiểm được (có log; doctor `audit.unkeyed_hashes` báo số dòng còn lại, task
  `audit.clear_unkeyed_hashes` làm lại sau khi sửa chuỗi), và từ chối lùi khi đã bỏ dữ liệu dòng nào. Job dọn xoá bằng
  chứng riêng dòng cùng dòng. Đọc theo lô keyset 500 dòng theo `id` (không nạp hết dòng của khách); kiểm và sửa
  vẫn một transaction mỗi khách (kiểm phải giữ khoá đầu chuỗi). Chạy chen với task xoay khoá chuỗi không bỏ sót bằng
  chứng: lô bàn giao cuối (giữ khoá đầu chuỗi) kiểm lại bằng chứng từ đầu và ký lại bằng chứng còn mang khoá chờ bàn
  giao, mỗi transaction tối đa một lô rồi trả lô kế (đọc theo index `audit_forgotten_key_idx` `(tenant_id, key_id,
  subject)`, `m0007_forgotten_key_index`); bước bỏ dữ liệu thấy chuỗi "hỏng" mà danh sách khoá đã đổi thì đọc lại khoá
  và làm lại, tới khi khoá đứng yên, tối đa 5 vòng — quá thì báo khách "còn việc" (lý do riêng, task trả lỗi — mã thoát
  khác 0 để người vận hành hay cron chạy lại; doctor nêu lý do), không gọi là chuỗi hỏng. Giới hạn: lượt bàn giao có
  nhiều khoá cùng chờ (xoay thêm lần nữa khi bàn giao còn dở, chỉ qua `resume=true`) lọc `key_id IN (…)` rồi phải sắp
  lại theo `subject`, mỗi lô đọc phần còn lại của các khoá đó. Kiểm chuỗi tra bằng chứng theo từng lô dòng (chỉ subject và
  bằng chứng riêng dòng của dòng đã bỏ dữ liệu trong lô, theo index): bộ nhớ theo cỡ lô, không theo số bằng chứng. Trên SQLite nên chạy lần lượt (một kết nối ghi: bên xoay khoá chờ, có thể hết giờ).
  Vì: băm lại cần giá trị gốc (không còn); đổi dữ liệu dòng làm mã băm dòng gãy; băm lại cả chuỗi làm checkpoint đã
  neo ra ngoài không khớp. Giới hạn: xoay khoá gốc thì mã mới khác mã cũ của cùng giá trị (không so khớp qua mốc xoay);
  dòng bị bỏ dữ liệu mất cả `access` trong `details` (như dòng của tài khoản đã xoá); dòng chép sang khách khác khi
  tách / gộp giữ mã theo khoá của khách nguồn; bản cài để khoá gốc trong database (không
  đặt `AUTOXIDE_SECRET_KEY`) thì ai có bản sao database có cả khoá.
- **Lọc `from` / `to` theo khoảng `id`.** `id` dòng audit là UUIDv7 outbox sinh lúc ghi event; bộ ghi lấy `occurred_at`
  là lúc sớm hơn giữa `occurred_at` của event và thời điểm trong `id` khi sớm hơn quá 1 giây — event ghi bù với `id` cố
  định (bản xuất dữ liệu của kernel: `id` từ lúc đổi bản ghi, ghi bù tới 6 ngày sau) mang `occurred_at` là lúc ghi bù,
  còn lúc đổi thật là thời điểm trong `id`. Nhờ vậy `id` và `occurred_at` mọi dòng mới lệch không quá vài mili giây, bộ
  lọc thời gian thành khoảng `id` nới 60 giây mỗi bên trên index `(tenant_id, id)` — index sắp trang — kèm so
  `occurred_at` cho đúng biên; không còn index `occurred_at` (`m0003_drop_occurred_index`). Có test EXPLAIN, test `id` lệch.
  Giới hạn: dòng ghi trước thay đổi này với `id` lệch `occurred_at` quá 60 giây có thể lọt ngoài bộ lọc (0.x).
- **Kiểm chuỗi qua API là job** `audit.verify_chain`: `POST /audit/verification` xếp (yêu cầu tới lúc job đang chạy thì
  job xếp thêm một lần khi xong; job vào dead-letter thì bỏ cờ chờ), `GET` trả kết quả lần gần
  nhất ở `audit_verification`. Hai khoá chống trùng (nhiều nhất hai job): job đang chạy giữ một khoá tới khi hàng đợi
  đánh dấu xong, yêu cầu tới lúc đó xếp ở khoá kia. Kết quả ký HMAC bằng khoá chuỗi của khách: bị sửa hay mất chữ ký →
  `broken`; khoá đã ký đã nghỉ → `unchecked`. Vì: đọc cả chuỗi trong request quá lâu với khách lớn.
  Giới hạn: kẻ ghi được database có thể xoá dòng (→ `unchecked`) hay đặt lại một kết quả cũ đã ký (lộ qua `checked_at`
  cũ); bằng chứng thật vẫn là checkpoint ngoài database và `autoxide doctor`.
- **Kiểm chuỗi định kỳ** (24/12/2026, do AI chọn): lịch theo khách `audit.scheduled_check`, 01:00 giờ Việt Nam, rải bốn giờ,
  mỗi khách một lần mỗi tuần (ngày lấy theo ID khách; vừa kiểm tay thì bỏ qua, lỡ lượt thì kiểm đêm sau), chạy cả khi
  khách chỉ đọc. Vì: kiểm là đọc mọi dòng của khách; mỗi đêm chỉ một phần bảy số khách. Thấy hỏng (lịch hay bấm tay) thì
  ghi event `audit.chain_broken` (chỉ `broken_sequence`, `checked_at`) cùng transaction với kết quả. Không lặp ở lần kiểm sau;
  báo thêm khi hỏng ở chỗ sớm hơn, hay hỏng sau một lần kiểm nguyên vẹn. "Đã báo" chỉ tin kết quả còn đúng chữ ký, nên ghi
  sẵn "đã hỏng" vào database không bịt được event, và ghi một giờ kiểm mới vào đó không hoãn được lịch.
  Giới hạn: kẻ ghi được database còn có thể xoá chính event hay job, hay phá khoá chuỗi đang dùng rồi ghi sẵn kết quả "khoá bị
  sửa" (kết quả đọc ra vẫn là `broken`); đặt lại một kết quả "đã hỏng" thật, cũ, thì lần hỏng
  sau ở cùng chỗ hay muộn hơn không báo lại (kết quả ở `GET /audit/verification` vẫn là `broken`).
- **Event không module nào khai thì che** (24/12/2026): dòng của module đã tắt hay đã gỡ còn tên event, người làm, bản ghi và
  `access`; `before`, `after`, phần còn lại của `details` không trả, ở mọi đường đọc và file xuất, với mọi người. Vì: chính module
  đó khai payload có dữ liệu cá nhân hay không và cần quyền nào; không còn ai khai thì không biết. Bật lại module là thấy lại.
  Ngoại lệ: bản xuất dữ liệu cá nhân của chính chủ tài khoản vẫn có trước / sau về tài khoản của họ — đó là dữ liệu của họ.
- **Tách / gộp khách chép audit theo lô** 1000 dòng (keyset `sequence`) trong snapshot đã kiểm chuỗi nguồn, mỗi lô một
  transaction ở đích (khoá đầu chuỗi, ghi, ký lại đầu chuỗi); chạy lại bỏ dòng đã có (`id`). Hợp đồng
  `RelocateTable::copy_into`: chạy sau khi phần kernel tự chép đã commit, bảng tự mở transaction mỗi lô
  (`RelocationContext::begin_target`), chạy lại được từ đầu, trả số dòng của phần đang ở đích (ghi lần này hay đã có:
  lượt chạy lại báo cùng số với lượt không dừng); lỗi chắc chắn (chuỗi bị sửa) báo ở `check` chỉ đọc, chạy
  trước khi kernel ghi gì ở đích (gộp không để khách nhận nửa chừng). Chuỗi đích kiểm trọn một lần ở `check`;
  `copy_into` chỉ kiểm dưới khoá đầu chuỗi (đầu chuỗi ký đúng, lượt xoay khoá dở) — nối thêm không che được chỗ sửa
  bên trong chuỗi. `clean_from` (gộp) chạy sau khi kernel commit phần dọn của nó, tự mở transaction mỗi lô
  (`RelocationContext::begin_source`), chạy lại xoá phần còn lại. `plan` gộp: một câu đếm. `plan` tách: ID thứ đi theo
  nằm trong chữ `subject`, tập thứ đi theo tới hàng nghìn ID — không viết được thành một câu đếm — nên database đếm số
  dòng mỗi `subject` khác nhau (`GROUP BY subject` trên index (`tenant_id`, `subject`, `id`), lô 10 000 nhóm, keyset
  `subject`), module lọc nhóm theo ID trong chữ rồi cộng. Đo 18/12/2026 (bản release, 4 CPU, 1 triệu dòng, phân bố của
  `audit.bench_seed`, 192 000 `subject`): cả lượt `plan` tách 4,0 s → 1,05 s SQLite, 1,35 s → 0,47 s Postgres (bảng đã
  vacuum; ngay sau khi nạp hàng loạt, trước autovacuum: 2,0 s). Không thêm cột / bảng ID chủ thể: đếm theo tập thứ đi
  theo cần đưa tập đó (tới hàng trăm nghìn ID) vào câu lệnh, còn đếm theo nhóm vẫn quét cả index như bây giờ.
  Khoá chính `audit_entry` là (`tenant_id`, `id`) (`m0006_entry_tenant_key`): tách ghi lại dòng với cùng `id` cho khách
  mới, nên gộp nhánh đó vào khách khác cùng database với khách nguồn cũ vẫn giữ đủ nhật ký ở cả hai khách; `down` từ
  chối khi đã có hai dòng cùng `id`. Postgres đổi khoá tại chỗ (index unique mới + `ADD CONSTRAINT … PRIMARY KEY USING
  INDEX`, khoá ACCESS EXCLUSIVE từ câu đầu — nâng khoá giữa chừng thì deadlock với bộ ghi đang chạy; 1 triệu dòng:
  0,55 s lên, 0,7 s lùi, dựng lại bảng mất 13 s); SQLite không đổi được khoá chính bằng `ALTER` nên dựng lại bảng
  (16–17 s / 1 triệu dòng); số đo ở ghi chú nâng cấp.
- **Quyền đọc audit**: `audit.read` là permission `scoped`, lọc theo `audit_entry.org_id` (NOT NULL; nút của bản ghi lúc
  ghi event) ở danh sách, từng dòng (→ 404), bản xuất, MCP; API key chỉ bản ghi đã chọn không thấy dòng nào (dòng audit
  chứa dữ liệu mọi bản ghi). Dữ liệu `personal` xét quyền tại nút của dòng. `audit.verify` cần ở nút gốc. Xuất
  `GET /audit/export` (file tải, ≤ 20000 dòng / 32 MB) và tool MCP `audit.export_entries` (cùng service, cùng
  `audit.read`, cùng ghi event `audit.log_exported`; nội dung nằm trong câu trả lời nên trần ≤ 2000 dòng và file đã
  dựng ≤ 1 MiB, cỡ `files.read_file`, kiểm trước khi ghi event; lớn hơn thì `audit.export_too_large_for_tool`, thu hẹp
  `from` / `to` hay tải REST; không cần người duyệt vì cùng dữ liệu, cùng che với
  `audit.list_entries`). CSV chặn công thức.
- **"Hoạt động gần đây"** (`GET /audit/activity`) lọc trong câu truy vấn theo permission đọc của event, không cần module
  công bố trait kiểm quyền. Chủ ý chặt hơn REST: `own` tính theo người làm, chia sẻ bản ghi không mở dòng activity.
  Event có câu hoạt động với permission đọc `scoped` phải khai `about_unit` (mang `org_id`). Câu điền trường từ dòng đã
  che dữ liệu cá nhân như danh sách audit (`shown_all`), như lịch sử theo bản ghi; chỗ trống không điền được hiện `—`.
  Giới hạn: dòng cũ giữ nút lúc xảy ra (dời nút, gộp khách không cập nhật).
- **Lịch sử theo bản ghi chỉ ở audit log** (trait `RecordHistory`, `audit` cung cấp):
  `GET /kernel/records/{kind}/{id}/activity` kiểm đọc được bản ghi TRƯỚC rồi mới báo 404 khi không có audit. Không có
  endpoint "event theo bản ghi": dùng `GET /audit?subject=`.

### Stream event (SSE)
- **Chỉ event khai `EventInfo::streamable(permission)`**, không `personal`; không stream thay đổi theo bảng; không có
  tool MCP. Tắt mặc định (`AUTOXIDE_EVENTS_STREAM`). Hỏi vòng bảng outbox, không LISTEN/NOTIFY.
- **Event "chỉ tới người nhận"** (`EventInfo::to_recipient`, chủ dự án chọn cho hộp thư realtime 10/12/2026): chỉ gửi
  đúng `recipient` của payload (so `Principal::user_id` như `/me/inbox`), không cần permission, người có quyền cả khách
  cũng không thấy. Phiên "xem như" nhận tin hộp thư của người đang được xem — chấp nhận vì người được phép xem như đã
  thấy hộp thư đó qua REST. Không giao cho `Subscription::ALL` (audit, webhook): việc thường xuyên, không rời máy chủ. Đi chung
  outbox, không dựng đường thứ hai; `webhooks` không cho đăng ký event này.
- **Quyền trên luồng**: phạm vi hẹp hơn cả khách chỉ thấy event mình gây ra hay mình là người nhận (cố ý: thiếu chứ
  không lộ); API key có rào nút chỉ nhận event cần permission khi event khai `about_unit` và
  `org_id` nằm trong nhánh; event `to_recipient` vẫn tới mọi credential của chính người nhận (khớp REST). Module không khai `streamable` cho event mà
  REST còn lọc theo chia sẻ / visibility.
- **Xét lại người gọi định kỳ** (`AUTOXIDE_EVENTS_RECHECK_SECONDS`) thay vì nghe event thu hồi, vì membership hết hiệu
  lực (giờ, địa chỉ) không phát event; 429 đóng stream như 401, vì người giữ key tự làm cạn hạn mức được.
  Giới hạn: mỗi lần xét lại tính một lượt vào giới hạn theo API key; khung đã giao cho socket không lấy lại được.
- **Hạn mức mỗi máy chủ** (phiên và API key của một người đếm riêng, nhân sự và người dùng cuối đếm riêng); không trần
  theo IP.
- **Hỏi vòng chung nhớ "đã đọc tới ID nào"** (`Position::high`), không chỉ dựa tập ID đã phát: event mới là ID trên
  mốc, mỗi lượt chỉ đọc lại từ `GRACE` trước lượt trước (event commit muộn), bỏ ID có trong `seen`; mốc dọn `seen`
  trùng đúng sàn đọc lại. Trần `POLL_MAX` mỗi lượt, `SEEN_MAX` ID mỗi database.
  Vì: con trỏ dừng ở trần mà sàn tính theo đồng hồ thì máy chậm (lượt cách nhau > `GRACE`) đọc lại cả đợt đã quên.
  Giới hạn: hơn `SEEN_MAX` (50000) event có ID trong khoảng đọc lại (`GRACE` + nhịp hỏi vòng + một lượt, cỡ 7000
  event/s) thì ID cũ nhất bị quên và được gửi lại mỗi lượt tới khi ra khỏi khoảng (giao ít nhất một lần, client bỏ
  trùng theo `id`); chọn trùng thay vì bỏ sót event commit muộn. Đồng hồ máy lùi cũng có thể gửi lại (giữ mốc cũ
  thì sót). Giả định đồng hồ các máy chủ lệch ít hơn `GRACE` (ID "tương lai" làm event tới lúc đó không tính vào
  trần `POLL_MAX`).

### Job queue
- **Job trong database** (không Redis), bảng `<module>_jobs`, đưa vào bằng `JobQueue::enqueue` trong transaction của
  thay đổi; loại job `<module>.<việc>` (chủ dự án). Chạy ít nhất một lần.
- **Lease và gia hạn**: gia hạn lỗi liên tục thì job tự dừng trước khi hết giữ, để hai máy không cùng chạy một job.
  Giới hạn: giả định đồng hồ các máy lệch ít hơn biên (lease/10, tối đa 10 giây).
- **Thử lại và dead-letter**: backoff có jitter, một hàm chung cho job và event; quá `max_attempts` thì dead-letter
  trong bảng (`autoxide jobs failed|retry`). Job xong ghi payload `null` ngay (link chứa token không nằm lại);
  dead-letter giữ 90 ngày (đủ một quý để đối soát).
- **`unique_key` mặc định "làm một lần"** (khoá còn giữ khi job đã xong, nên event giao lại không sinh việc thứ hai);
  `unique_while_pending` = "không xếp trùng khi đang chờ". Lịch định kỳ "mỗi N giây" với
  `unique_key = schedule:<tên>:<số khoảng>` để nhiều worker chỉ sinh một job; không cron. `unique_aliases`: cách viết
  khác của cùng khoá (khoá làm bằng HMAC theo khoá gốc cũ) cũng tính là đã có, đọc ngay trước lần chèn — xoay khoá gốc
  không làm việc đã xếp bị xếp lại, khi khoá cũ còn cấu hình. Giới hạn: không nguyên tử với một lần xếp đồng thời ghi
  bí danh làm khoá chính (chỉ khi các máy chạy khoá gốc khác nhau, lúc khởi động lại lần lượt).
- **Lịch theo giờ địa phương và theo khách** (`Schedule::daily`, `for_each_tenant`): không có biểu thức cron, chỉ "mỗi N
  giây" và "mỗi ngày lúc HH:MM ở múi giờ". Khoá của lượt ngày là ngày địa phương, nên đổi giờ mùa hè không làm trùng hay
  bỏ lượt. Lỡ nhiều lượt thì chạy bù lượt gần nhất, một lần.
  Job theo khách do MỘT job ở database điều khiển xếp, đi hết sổ khách theo trang 200, dù khách ở placement nào.
  Vì: chia theo placement thì khách dời giữa lượt có thể không trang nào thấy; đi một sổ thì mỗi khách được thấy đúng một
  lần. Khách tạo sau lúc lượt bắt đầu chờ lượt sau.
- **Vai tiến trình** `AUTOXIDE_PROCESS_ROLE`: `all` (mặc định), `api`, `worker`.
- **Tắt máy**: quá hạn `AUTOXIDE_HTTP_SHUTDOWN_SECONDS` thì job dừng và về hàng đợi ngay (vẫn tính lượt). Thời gian chờ
  của orchestrator (`terminationGracePeriodSeconds`, `stop_grace_period`) phải ≥ rút + `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`
  + 10 giây.
- **Job có người yêu cầu** xong hay hỏng hẳn thì kernel phát `kernel.job_finished`; `notifications` gửi tin trong ứng
  dụng (không email). Job API chung `/api/v1/kernel/jobs`.
- **Job tự hoãn** (`Deferred::until(t)`, `unstable::job`): về hàng đợi tới `t`, không tăng số lần thử, không vào
  dead-letter; không thêm mã lỗi. Dùng cho việc chờ hạn mức (mail).
- **Job hỏng hẳn vẫn bị giữ (`claimed_until`) tới khi móc `gave_up` chạy xong** (28/12/2026, do AI chọn): tiến trình
  chết trước đó thì worker khác chạy lại móc, khoảng hai phút sau, nên móc phải lặp lại được. Vì: móc là chỗ mở lại khách
  của lượt tách / gộp; mất nó thì khách không phục vụ cho tới khi có người vào sửa. Lượt dời khách thì `gave_up` chỉ đánh
  dấu, khách vẫn `moving` chờ người vận hành chạy tiếp hay huỷ.
  Khách đang được dời thì để lại, kết thúc ở nơi mới sau khi dời xong; lượt tách / gộp chờ các job đó như chờ việc tới hạn
  (khách bị gộp rồi thì không còn ai kết thúc chúng). Dòng theo dõi và event chỉ ghi khi job còn hỏng và
  còn do bên này giữ, cùng transaction với lần nhả: người vận hành chạy lại job lúc móc đang chạy thì kết quả lần sau thắng.
  Giới hạn: móc chạy xong mà bên trong nó gặp lỗi thì không chạy lại (chỉ ghi log).
- **Dead-letter theo khách:** `GET /kernel/dead-letter/jobs` và lần giao event hỏng, quyền `kernel.jobs.read` /
  `kernel.jobs.manage`; nhân sự nền tảng dùng header `Autoxide-Tenant`; ops toàn database dùng CLI `autoxide jobs`.
  Chạy lại job / lần giao event không cần duyệt (chỉ đưa lại hàng đợi, bên nhận chịu được nhận lại) nhưng tool MCP đánh
  `open_world`. `kernel_job_runs`, `kernel_event_deliveries` là `Record` scope tenant.
- **Claim:** Postgres dùng CTE `MATERIALIZED` + `FOR UPDATE SKIP LOCKED` để `LIMIT` giữ khi nhiều worker; SQLite nhánh
  riêng sau trait `Claim`.
  Danh sách job hỏng đọc qua index từng phần `(tenant_id, id)` trên job `failed_at IS NOT NULL AND completed_at IS NULL`,
  thêm bằng bước nâng cấp bảng phụ `h0001_jobs_dead_letter_idx` (mục Migration).
- **Chọn khách có job tới lượt** (`job/worker/due.rs`): CTE đệ quy nhảy theo `<m>_jobs_tenant_pending_idx`, mỗi bước
  một lần dò index tới khách kế tiếp có job tới hạn — chi phí theo số khách, không theo số job. SQL viết tay vì SQLite
  cần `INDEXED BY` (bộ dựng không có): chưa `ANALYZE` thì nó chọn index khác và chậm 2,5 giây; Postgres câu y hệt, bỏ
  `INDEXED BY`. Test `due::tests` chạy cả hai database.
  Vì: `SELECT DISTINCT tenant_id` đọc hết job tới hạn mỗi lượt claim. Đo 17/12/2026 (Postgres 16 / SQLite 3.5x, máy 4
  nhân; 100k job tới hạn của một khách + 100k job xong): Postgres 18–20 ms → 0,27 ms; SQLite chưa `ANALYZE` 11–16 →
  0,01 ms. Trường hợp xấu nhất của cách mới (10k khách chỉ có job hẹn giờ, 100 khách tới hạn): Postgres 1,4 ms, SQLite
  5 ms (cách cũ 0,8 / 6 ms).

### Tìm kiếm
- **Ô tìm `q` của danh sách**: `search::TextSearch` trên cột `search_text` (`search::word_key`), khớp khi mọi từ gõ là
  đầu một từ; xếp ba tầng, trong tầng theo id, vì điểm không làm khoá keyset được. Không dùng `SearchIndex` cho danh
  sách (ghi sau commit nên không thấy ngay, lặp dữ liệu cá nhân, phá bộ lọc / phạm vi / thứ tự). Đo:
  `docs/BENCHMARKS.md`.
- **Tìm rồi sắp theo cột khác, hay đếm: `TextSearch::matches` trả `Cond`**. Trên SQLite điều kiện mang kèm một gợi ý (câu
  chọn dòng khớp của chỉ mục) và `Find::filter` đổi `FROM` theo nó, vì bộ lập kế hoạch của SQLite không tự chọn đường đó;
  gợi ý chỉ đi theo trong nhóm AND, rơi mất ở `any`, `!`, câu con, `UPDATE` mà không đổi kết quả. Không viết thành `rowid IN
  (…)` ngay trong điều kiện: không buộc được SQLite đi từ đó, và phải nới chốt chặn khách. `matches` là `async` vì đi
  chỉ mục hay không do mẫu dòng của chính khách quyết. Test kế hoạch: `text_search_condition.rs`.
- **Không phân biệt hoa thường / dấu, tính trong Rust**: khoá tìm lưu `search::fold` (cột `<cột>_folded` hay
  `search_text`) ghi cùng lúc với cột gốc, khoá chặn trùng `search::normalize`; không `LOWER` của SQL — SQLite chỉ hạ
  ASCII, Postgres theo locale, nên `ưu` tìm ra `Ưu đãi` ở bên này mà không ở bên kia. Kernel không có bộ lọc dựa
  `LOWER` (đã gỡ `Col::contains` / `Col::starts_with` kiểu cũ); muốn bỏ qua hoa thường thì thêm cột đã fold (migration
  có bước dữ liệu điền dòng cũ).
- **`LIKE` an toàn**: mẫu từ dữ liệu người dùng qua `Col::contains_verbatim` / `starts_with_verbatim` /
  `ends_with_verbatim` của `db` (kernel tự thoát `%`, `_`, `\`; thêm `REPLACE` / `SUBSTR(…) = …` để phân biệt hoa thường,
  vì SQLite `LIKE` không phân biệt hoa thường với ASCII).
- **Chỉ mục "chứa" sau trait `TextIndex`** (SQLite FTS5 `trigram`, Postgres GIN `gin_trgm_ops`), chỉ trên cột `fold`;
  chỉ mục chỉ thu hẹp, `LIKE` vẫn quyết. Vì: giữ "chứa chuỗi con" — `tsvector` / FTS5 `unicode61` chỉ khớp nguyên từ,
  Postgres không có cấu hình tiếng Việt. Bảng module lớn thì mở `TextIndex` cho chính cột đó, không chuyển sang
  `SearchIndex`.
- **Chọn đường theo dữ liệu của chính khách** (`TextIndex::narrow`), không đếm trong bảng chỉ mục chung mọi khách — đếm
  thì khách khác quyết đường đi.
  Giới hạn: khách lớn tìm chữ hiếm với mình nhưng phổ biến ở khách khác thì chậm hơn, và thời gian trả lời phần nào phản
  ánh dữ liệu khách khác; hướng lâu dài trên Postgres là index ghép `(tenant_id, fold_key)` (`btree_gin`). Index tạo
  không `CONCURRENTLY` (khoá ghi bảng lúc migrate) — chấp nhận trước bản ổn định 1.x.
- **Bảng ảo `<bảng>_<cột>_text` và bảng phụ FTS5 không phải dữ liệu**: backup, chép / tách / gộp khách, rollback bỏ qua
  (tự dựng lại qua trigger). Module không đặt tên bảng ảo giữ dữ liệu đuôi `_text`, không đặt bảng thường tên
  `<bảng ảo>_<hậu tố bảng phụ FTS5>` (`_content`, `_data`, `_idx`, `_docsize`, `_config`, `_node`). Lệch `rowid` sau
  `VACUUM`: `autoxide task kernel.reindex`.
- **Tìm xuyên module** (`GET /kernel/find`) hỏi tối đa 2 nguồn cùng lúc, một hạn chung `AUTOXIDE_SOURCE_TIMEOUT_MS`, mỗi nguồn
  nhiều nhất nửa hạn khi có nguồn phải chờ lượt (hai nguồn treo không chặn các nguồn sau). Vì:
  hỏi mọi nguồn song song làm vài chục request tìm rút cạn pool đọc (đo: `auth/me` chạy cùng lúc 500 → 780 request/s).
- **Số liệu tổng quan** (`GET /kernel/figures`) chạy cùng cách (`ops/sources.rs`), không cache: mỗi số một câu có index, và chỉ
  đọc số của trang. Là `Page<T>`; số không lấy được vẫn có dòng với `available: false` thay cho danh sách `incomplete` riêng.
  - Số có permission không theo đơn vị là số của cả khách: chỉ hiện cho người giữ permission ở nút gốc. Vì: permission như
    vậy giữ ở một nhánh vẫn tính cả khách ở chỗ khác, nên người một nhánh sẽ biết tổng của mọi nhánh. Chọn một nhánh thì số
    này không hiện, vì nó không phải số của nhánh.
  - Khác hộp việc (`WorkSource`): hộp việc là từng việc để làm, số liệu là con số để nhìn (có cả tiền), không có danh sách kèm.

### Kiểm thử chịu lỗi
- **Thử hỏng là test tích hợp trong gate** trên cả hai database (mất kết nối, failover, đầy đĩa, giết tiến trình giữa
  job / giao event / migrate / backup), tạo sự cố bằng cơ chế thật của từng database; không thêm job CI.
- **"Nhiều máy chủ"** là ba bản (pool, module, worker riêng) trong một tiến trình test, trong gate trên cả hai database.

## HTTP, REST, OpenAPI

### Lỗi, đầu vào, i18n
- **Lỗi là Problem (RFC 9457).** Lớp ngoài cùng đổi mọi lỗi, kể cả lỗi thư viện (404, 405, 413…), về Problem; lỗi nội
  bộ ra ngoài luôn là `internal_error` + câu chung, nguyên nhân chỉ vào log. Không đọc được request → 400; thân JSON thiếu
  trường / sai kiểu / trường lạ → 422 `invalid_body`, mảng `errors` nêu MỌI trường sai hình dạng một lần (`required` /
  `invalid`). Vì serde dừng ở lỗi đầu tiên, khi serde từ chối thân (chỉ đường lỗi, thân đúng không tốn thêm) kernel đọc
  thân thành JSON và đối chiếu với JSON Schema của kiểu (`ValidJson<T>` đòi `T: Schema`, cùng schema OpenAPI), cộng
  trường serde nêu nếu schema bỏ sót; chỉ kiểm hình dạng (kiểu JSON, UUID / thời điểm / ngày, số ngoài dải của kiểu,
  bắt buộc, trường lạ — gộp một mục mỗi object), luật giá trị vẫn ở `Validate` / service. Có trần: tối đa 20 000 bước
  đối chiếu và 50 mục rồi một mục `more_errors`, `detail` chỉ nêu 3 mục đầu (thân xấu 1 MiB không sinh response hàng
  chục MB, `oneOf` đệ quy không tốn thời gian mũ). Schema có thể lệch serde ở `alias`, `skip_deserializing`, `minimum`
  khác 0: khi đó có thể báo thừa hay thiếu một trường; trường serde nêu luôn có mặt. `detail` là câu tiếng Anh cả khi
  `Accept-Language: vi` (như câu của serde trước đây); `errors[]` dịch theo `field` + `code`. Giới hạn: lỗi hình dạng
  và lỗi giá trị của service
  là hai lượt (chưa có `T` thì không gọi được service; không chép luật giá trị ra ngoài service), ghi ở OpenAPI; tham số
  đường dẫn sai kiểu → 400 `invalid_path_parameter` (giữ tên, giá trị, lý do để bản dịch nêu đúng chỗ sai); giá trị sai, query sai / thiếu → 422 `validation_failed` kèm ô sai. Không thêm trường `hint`: `detail` đã nói phải sửa gì.
- **`type` trỏ danh mục lỗi trên GitHub nhánh `main`** (`docs/error-codes.md#<code>`, sinh bằng `cargo xtask regen`);
  module ngoài repo khai trang riêng bằng `Manifest::error_docs`.
  Vì: URI tuyệt đối, giống nhau trên mọi bản cài (agent nhận ra cùng lỗi), không cần `AUTOXIDE_HTTP_PUBLIC_URL`.
- **Thân request là object đóng** (`#[serde(deny_unknown_fields)]`, gate `api-closed-body`): trường lạ → 422
  `invalid_body` nêu tên trường, vì gõ sai tên mà bị bỏ qua thì agent không thấy. Ngoại lệ: SCIM 2.0, thân dùng
  `#[serde(flatten)]`, JSON Merge Patch. SCIM và endpoint giao thức OAuth cũng là ngoại lệ của ba hình dạng response.
- **Trần số phần tử mảng / khoá object của đầu vào.** Mọi mảng JSON (số phần tử) và object (số khoá), kể cả lồng nhau,
  trong giá trị JSON tự do và map, của thân `ValidJson<T>` và tham số tool MCP kiểu `T` tối đa `Validate::MAX_ITEMS`,
  mặc định `DEFAULT_MAX_ITEMS` = 1 000; vượt → 422 `too_many_items` nêu chỗ vượt. Tool MCP ghi trần vào `inputSchema`
  (`maxItems`, `maxProperties`). Đếm trên byte trước khi serde đọc (`kernel/http/item_limit.rs`), không dựng cây giá
  trị. Ngoại lệ khai trên kiểu: `#[validate(max_items = N)]` kèm comment lý do; `#[endpoint]` thêm `x-max-items` vào
  operation, mặc định nêu một lần ở phần Conventions của OpenAPI. `DEFAULT_MAX_ITEMS` thuộc bề mặt ổn định
  (`xtask/stable-surface.txt`). (chủ dự án duyệt, 13/12/2026)
  Vì: trần byte 1 MiB vẫn chứa hàng chục nghìn phần tử; mặc định an toàn ở kernel để module không phải tự nhớ. 1 000
  khớp trần lớn nhất đang có (quyền của một role; cột import ≤ 1 000); chưa endpoint hay tool nào cần ngoại lệ.
  Giới hạn: không ghi `maxItems` vào schema OpenAPI (component dùng chung giữa request và response; `inputSchema` của
  tool là cây inline riêng nên ghi được). Thân đọc thô (`Body`, `RawBody`: SCIM, import, webhook nhà cung cấp) tự đặt
  trần; `variables` GraphQL và phong bì MCP chỉ có trần byte; tool MCP kiểm sau khi message đã thành cây. Thân lệnh trong `sync/batch` chịu trần của lô (1 000).
- **i18n: `en`, `vi`** (chủ dự án). Bản dịch tra theo `code` (khoá i18n), dịch ở lớp HTTP theo `Accept-Language`;
  thiếu giá trị chỗ điền thì rơi về tiếng Anh. `title` và `errors[].detail` luôn tiếng Anh — giao diện tự dịch theo
  cặp `field` + `code`. Module chỉ dịch `code` có tiền tố của mình; file dịch sai là lỗi khởi động.
- **Câu mẫu là khoá dịch.** `FieldError::new` nhận câu tiếng Anh viết sẵn (`{tên}` + `.with_param`), khoá là chính câu
  với tiền tố `field:`; mô tả permission / event dùng `text:`. Gate `i18n-field` chặn câu dựng bằng `format!`.
- **Lệnh trong thông báo mang tên chương trình đang chạy.** `Autoxide::name` đặt tên một lần
  lúc chạy (`autoxide_kernel::program`, mặc định `autoxide`). Lỗi và bản dịch viết `{program} …` (kernel tự điền khi
  lỗi không gán); câu khác dựng bằng `program::command("…")` (`name`, `command` thuộc bề mặt ổn định). Mô tả tĩnh (setting, `--help`, tool MCP) nêu lệnh con
  không kèm tên (the `serve` command). Gate `program-name` chặn `` `autoxide … `` trong code và `locales/`.
  Vì: binary của người viết module tên khác (`acme`); bảo gõ `autoxide …` là lệnh không tồn tại.

### Route, endpoint, OpenAPI
- **Module không khai `axum`, `utoipa`, `validator`, `jiff`, `async-trait`:** dùng `#[derive(Schema)]` / `Params`,
  extractor, response, `time::*`, `async_trait` của kernel. Chữ ký ổn định của lớp HTTP chỉ nhắc kiểu kernel
  (`http::Routes`, `http::OpenApiDocument`, `http::Schema`, `http::Headers`); `From<OpenApiRouter>` chỉ ở `unstable`.
  Vì: đổi hay nâng thư viện sinh tài liệu không được phá module hay đổi `openapi.json`.
- **OpenAPI 3.2**, lỗi mặc định `$ref` tới `components.responses.Problem` / `TooManyRequests`; gate `api-*` và
  `http::lint` giữ hình dạng, ngoại lệ ở `xtask/api-shape-allow.txt` kèm lý do.
- **Tên schema trùng mà khác nội dung giữa module là lỗi;** module đặt tên riêng bằng `#[schema(as = <Module>…)]`.
- **Module thử nghiệm:** kernel gắn `x-stability: experimental` và "**Experimental**" cho mọi operation và tool MCP.
- **Phần mở rộng `x-*`:** danh mục và luật phá vỡ ở `docs/COMPATIBILITY.md`; tên mới dạng `x-autoxide-<tên>`.

### Danh sách và pagination
- **Không endpoint nào của core + module nền là ngoại lệ của `Page<T>`;** ngoại lệ chỉ cho tra cứu theo khoá client gửi
  (không phải danh sách lớn dần), ghi ở `xtask/api-shape-allow.txt` (chủ dự án).
- **Một cách chia trang:** `Find::page` / `page_by` / `page_by_keyed` / `page_tiers`; `limit` 1–200 (mặc định 50); chỉ
  đếm khi `count=true`, ở trang đầu, không ước lượng. `page_of` chỉ cho danh sách bị chặn trên theo cấu trúc. Thứ tự
  chữ do collation quyết; chỉ cam kết không trùng / sót trong một lần duyệt. Khi `page_by` tách hai nhánh, database sắp
  lại phần hợp của hai nhánh (đúng collation của nó) và kernel bỏ dòng trùng theo TẬP (giá trị sắp, khoá), không chỉ dòng
  liền kề, vì collation không phân biệt hoa thường có thể để hai bản của một dòng không nằm cạnh nhau. Gate
  `api-unpaged-list` xét cả endpoint ghi (`POST` / `PUT` / `PATCH` / `DELETE`) trả mảng.
- **Con trỏ gắn với `order` đã phát ra nó:** con trỏ theo id mang tiền tố `a-` / `d-`, con trỏ theo cột / khoá mang `o`;
  gửi với `order` khác → 422 `validation_failed` với `errors[].code` `order_mismatch` trên `cursor` (đổi giữa chừng từng làm
  mất dòng im lặng); đổi `sort` vốn đã là 422. UUID trần không còn là con trỏ hợp lệ.
- **`sort=created_at` keyset theo id** khi `created_at` luôn đặt lúc sinh id; bảng đặt `created_at` khác (nhập, dời
  khách) thì keyset theo `created_at`. Index cũ là tiền tố của index mới thì xoá trong cùng migration.
- **Trường thêm lấy theo lô cho cả trang** (`include=…`), không gọi từng dòng.
- **Danh sách "phạm vi HOẶC được chia" (`Principal::scope_on`) chạy hai nhánh có LIMIT trong một `UNION ALL`**
  (`Cond::either`, `data/db/split.rs`); mọi cách đọc khác giữ `a OR id IN (…)`.
  Vì: với `OR` SQLite đọc và sắp mọi dòng thấy được (đo 09/12/2026: trang 50 ghi chú 2,7 → 0,9 ms).

### Phân quyền ở lớp HTTP
- **`x-permissions` là hợp đồng được thi hành,** kể cả với module ngoài repo: kernel kiểm trước mọi extractor (403
  trước 422). Phạm vi nút, bản ghi, step-up do service kiểm. Thứ tự lớp: giới hạn theo khách → permission → tham số
  query → gói → duyệt của agent → đếm hạn mức `kernel.api_requests` → handler; tool MCP cùng thứ tự. Router không có lớp này chỉ
  có sau feature `permission-audit` (chỉ testkit bật).
  Vì: lệnh gói từ chối không được tạo yêu cầu duyệt hay tiêu lượt duyệt đã có (mỗi lượt chỉ chạy một lần).
- **Lệnh còn chờ người duyệt (`202`) hay bị lớp duyệt từ chối không tính vào hạn mức `kernel.api_requests`** (28/12/2026,
  do AI chọn): lệnh chưa chạy; đếm nằm ngay trước handler nên không phải trả lại lượng. Các giới hạn theo phút vẫn tính
  nó, nên hỏi dồn vẫn bị chặn. Khách đã hết lượng thì lệnh nhận `quota_exhausted`, không phải `202`.
- **`POST` chỉ đọc khai `Routes::reads_only()`** (28/12/2026, do AI chọn): endpoint dùng `POST` chỉ vì đầu vào không vừa
  URL (`address` kiểm địa chỉ, `notifications` xem trước mẫu) chạy cho người vào bằng quyền chỉ đọc và khi khách chỉ
  đọc, như tool MCP `read_only` cùng việc. (Kiểm địa chỉ là endpoint công khai nên vốn đã chạy; khai để nói rõ.) Dấu gắn theo từng route + method; route không khai thì mọi `POST` / `PUT` /
  `PATCH` / `DELETE` của người chỉ đọc vẫn nhận `read_only_access`. Chỉ cho handler không lưu, không gửi, không xếp job.
- **Endpoint chỉ người đăng nhập mới gọi được khai `x-session-only: true`** (`extensions(…)`): tài liệu OpenAPI chỉ nêu
  `bearer`, không nêu `apiKey`. Service từ chối API key trước khi tra khách hay bản ghi: câu trả lời cho key không cho
  biết bản ghi nào tồn tại. Endpoint chưa khai vẫn được nhận ra qua mã lỗi trong lời mô tả (`http/openapi.rs`).
- **Endpoint cho end user mà nhân sự cũng gọi** khai thêm `x-end-users: true`.
- **Cache số việc chờ (`/kernel/work/count`) khoá theo dấu vân tay quyền của người gọi** (SHA-256 của `PrincipalSnapshot`),
  không chỉ `user_id`: hai người cùng id nhưng khác quyền / phạm vi (vd key hẹp hơn, vào từ khách khác) không dùng chung số
  đếm. Kết quả thiếu nguồn không được giữ.

### Idempotency và chống ghi đè
- **`Idempotency-Key` cho `POST/PUT/PATCH/DELETE` mọi endpoint, ở lớp HTTP, chỉ request đã xác thực;** phạm vi = khách +
  người gọi (user, API key) + key; giữ 24 giờ qua trait `IdempotencyStore` của module `idempotency`. 5xx, 429 / 408, lệnh agent đang chờ duyệt, response
  `no-store` và lời từ chối vì trạng thái khách sẽ qua (`tenant_read_only`, `module_not_enabled`) không lưu; lỗi 4xx được lưu và phát lại 24 giờ (sửa nguyên nhân thì dùng key mới). Chi tiết: `http/idempotency.rs`, `docs/guides/web-app.md#saving-errors-retries`.
- **Key bắt buộc với `POST` của người đã đăng nhập** (`400 idempotency_key_required`) ở thao tác có `x-permissions`;
  endpoint công khai (SCIM, OAuth, webhook…) giữ key tuỳ chọn. SDK tự sinh key cho mỗi `POST`.
  Vì: `POST` là method duy nhất không idempotent (RFC 9110 §9.2.2); `PATCH` ở đây đặt giá trị và nhận `If-Match`.
- **MCP không bắt buộc key** (đặc tả MCP không có): `/mcp` vẫn nhận `Idempotency-Key` tuỳ chọn; tool tạo mới chỉ `idempotent` khi `reference` bắt buộc.
- **Upload dùng lại key đã có kết quả → 409 `idempotency_key_used_streamed`,** không phát lại: thân luồng không giữ để so
  khớp nên không chứng minh được hai lần gửi là một.
- **Rào theo `id` lần chạy, không thêm cột run token** (nhận lại khoá hết hạn thì đổi `id` dòng; ghi theo `id` cũ không
  trúng). Lệnh có key chạy trong task `http::DetachedTasks`; `serve` chờ chúng trước khi đóng database.
- **Group commit kho key** (`modules/idempotency/src/batch.rs`): ghi đồng thời của cùng khách chung một transaction.
  Vì: mỗi lần một transaction làm lệnh có key chờ khoá ghi SQLite ba lần — thông lượng giảm gần một nửa.
  Giới hạn: vẫn chậm hơn không key khoảng 25%; bỏ hẳn cần ghi kết quả trong transaction của lệnh (chưa làm).
- **ETag mạnh = `"<micro giây của updated_at>"`;** `If-Match` nằm ngay trong câu `UPDATE` → 412 `precondition_failed`.
  Không gửi thì sửa bình thường; `*` không kiểm; ETag yếu không khớp; bản nén mang hậu tố `-gzip` / `-br`.
  `organizations` và `privacy` kiểm trong transaction ghi, sau khi khoá dòng (lệnh chạm nhiều dòng), cả với xoá và lệnh đổi
  trạng thái. Hồ sơ và mục đích của `privacy` đã có trường `version` nghĩa khác, nên phiên bản để sửa nằm ở trường `etag`.
- **`no-store` cho lệnh ghi:** chỉ route trả secret / token mang `Cache-Control: no-store`, để lớp idempotency không lưu
  thứ đó mà vẫn phát lại được response của mọi route ghi khác. (Mọi `GET` có `Authorization` / cookie mà handler không
  đặt header đã nhận `private, no-store`, xem mục Cache ở Vận hành.)
- **Response của lô `/kernel/sync/batch` không lưu** (luôn `no-store`, như GraphQL): gửi lại thì từng lệnh trả lời theo
  `idempotency_key` riêng. Vì: lô gộp thân của nhiều route, mỗi route có luật lưu riêng; lưu cả lô còn giữ luôn lỗi tạm
  (429, chưa chạy, chờ duyệt) nên gửi lại không chạy. Giới hạn: lô bị cắt vì hết giờ vẫn giữ "không rõ kết quả" theo
  header của lô, nên tài liệu bảo client dùng header mới mỗi lần gửi.
- **Câu trả lời WebAuthn (credential) miễn `writeOnly`**: nó ký trên thử thách dùng một lần, không phải secret lưu lâu.

### Máy chủ HTTP
- **Kernel tự phục vụ kết nối bằng `hyper-util` có timer** chống slowloris; `AUTOXIDE_HTTP_MAX_CONNECTIONS` (4096) hết
  chỗ thì chờ trước `accept`, không từ chối (`http/server.rs`). CORS mặc định không cho origin nào.
- **Giới hạn kết nối theo mạng nguồn** `AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (mặc định 256, `0` tắt): đếm theo địa chỉ
  TCP (không theo header), một IPv4 hay một khối IPv6 /56; địa chỉ trong `AUTOXIDE_HTTP_TRUSTED_PROXIES` miễn; vượt thì
  đóng ngay, đếm `http_connections_refused_total`. Manifest Kubernetes đặt `0` (mọi kết nối đến từ ingress).
  Vì: một IP mở hàng nghìn kết nối im lặng giữ hết trần chung (test xâm nhập 0.0.5).
  Giới hạn: nhiều địa chỉ (16 IPv4, một IPv6 /52) vẫn lấp được trần chung; sau proxy chỉ khai số lượng thì phải tự
  nâng hay đặt `0` (cảnh báo lúc khởi động).
- **Byte đầu trong `AUTOXIDE_HTTP_FIRST_BYTE_SECONDS`** (mặc định 10 s), tách khỏi 30 s đọc header: kết nối im lặng giữ
  một chỗ mà client không tốn gì, nên trả chỗ sớm hơn.
- **Health ngoài `/api/v1`:** `/health/live` không chạm database; `/health/ready` 503 khi database chính không trả lời 2
  giây. Readiness chỉ kiểm database chính: bản sao đọc (`DATABASE_READ_URL`) được hỏi nền vài giây một lần, ghi gauge
  `database_read_replica_up` và có cảnh báo, vì bản sao treo không được làm cả bản chạy ra khỏi cân bằng tải.
- **Kết nối nằm không bị đóng êm** (`http/server.rs`): không handler chạy và thân response không tiến triển 30 giây thì
  HTTP/2 gửi `GOAWAY`, HTTP/1 để response hiện tại xong; còn đứng yên thêm 30 giây thì cắt. Handler đang chạy giữ kết
  nối — thời gian chạy tối đa do request timeout của router giới hạn, không phải `serve`. Response vẫn gửi dữ liệu
  (tải file, SSE có keep-alive) không bị cắt.
  Vì: chống kết nối chiếm chỗ (slowloris sau request đầu, client bỏ đọc).
- **Giới hạn bộ nhớ mỗi kết nối.** HTTP/1: bộ đệm header 32 KiB, vượt → 431. HTTP/2: danh sách header 32 KiB, cửa sổ
  nhận 256 KiB mỗi stream và 512 KiB mỗi kết nối, 100 stream, bộ đệm gửi 64 KiB mỗi stream (xấu nhất ≈ 6,4 MiB so với ≈ 80
  MiB mặc định của hyper). Vì: một kết nối không đọc chỉ giữ được nửa MiB; upload thường (thân mặc định 1 MiB) vẫn đủ.
- **Không hỗ trợ WebSocket qua HTTP/2** (RFC 8441 tắt): core không có WebSocket, và stream đã nâng cấp không gửi thân
  response nên sẽ bị coi là nằm không. WebSocket qua HTTP/1 `Upgrade` không bị chặn.
- **`AUTOXIDE_HTTP_HTTP2`** (mặc định `true`): `false` thì phục vụ HTTP/1.1 thuần (client mở HTTP/2 bị từ chối, không giữ
  trạng thái HTTP/2 mỗi kết nối), cho trường hợp proxy phía trước nói HTTP/1.1. Chỉ HTTP/1.1 dùng thẳng builder HTTP/1
  của hyper, vì `http1_only` của hyper-util không áp cho kết nối nâng cấp (WebSocket).

### Đồng bộ, tải thẳng
- **Đồng bộ khi mất mạng:** module khai `sync_resources()`, bảng `<module>_changes` chỉ giữ ID, ghi bằng `SyncLog` cùng
  transaction. Xung đột → 412 kèm `current` và `ETag`, không tự gộp. Cursor quá `AUTOXIDE_SYNC_RETENTION_DAYS` hay cũ
  hơn mốc `~reset` (ghi khi tách / gộp khách) → 410 `sync_cursor_expired`. Lô ghi `POST /api/v1/kernel/sync/batch`
  chạy từng lệnh qua đúng handler.
- **Tải thẳng lên nơi lưu** qua hợp đồng `Storage` (presign, multipart ký sẵn); chỉ `files` nhận file. Không tin nơi
  lưu: R2 không nhận checksum từng phần, nên cỡ phần kiểm bằng `ListParts`, cả file đọc lại và băm.

### Nhập dữ liệu hàng loạt
- **Một khung chung ở kernel** (`autoxide_kernel::imports`, `ops/imports/`) cho mọi module nhập CSV / `.xlsx`
  (chủ dự án, 10/12/2026): module khai `Importer` trong `Manifest::importers`, đăng ký `ImportHandler`; `write` chạy
  qua đúng hàm service REST dùng. Hướng dẫn: `docs/guides/bulk-import.md`.
- **Hạng ổn định** (24/12/2026, chủ dự án duyệt đợt): mọi thứ module cần để khai và cài một importer. Hợp đồng `UploadedFiles` giữa
  kernel và module `files` vẫn thử nghiệm (`unstable::imports`): chỉ một module cài, module nghiệp vụ không cần.
- **Nguồn:** thân request (không cần `files`) hay `file_id` qua trait `UploadedFiles` do `files` cung cấp (đúng luật
  tải xuống của `files`, kể cả quét virus). `.xlsx` bằng `calamine`, có trần giải nén chống zip bomb; CSV tự viết.
- **Route nhập của kernel tự áp chốt gói của module đích** (403 `module_not_enabled` / `tenant_read_only`); hạn mức là
  của module đích, áp qua handler. Người thấy lượt: người tạo và người có `kernel.imports.manage` cùng khách.
- **Nhóm dòng** (`Importer::grouped_by`, vd các dòng của một chứng từ; theo yêu cầu của module ở repo riêng, do AI chọn, 27/12/2026): các dòng liền
  nhau cùng giá trị ở một cột luôn nằm trọn một lô, nên cùng một transaction và lần chạy lại không bao giờ đứng giữa nhóm; một dòng sai
  thì cả nhóm bị từ chối. File để nhóm rời nhau, thiếu giá trị nhóm hay nhóm quá 1000 dòng thì cả lượt dừng trước khi ghi: báo lỗi từng
  dòng là ghi một chứng từ thiếu dòng mà không ai thấy. Không tự gom nhóm rời nhau: phải giữ cả file trong bộ nhớ.
- **Lượt và lỗi dòng giữ `AUTOXIDE_IMPORT_RETENTION_DAYS` (30)** (`Manifest::retention` `kernel.imports`, loại `basic` —
  lỗi dòng có thể trích giá trị trong file), dọn bằng job theo khách tự hoãn mỗi ngày. Xoá tài khoản thì xoá ngay lượt của
  người đó cùng lỗi và file còn giữ (`ops/imports/personal.rs`); bản xuất dữ liệu cá nhân liệt kê các lượt (`imports`), không chép
  nội dung file hay lỗi dòng vì đó thường là dữ liệu của người khác. Dòng module đã ghi từ file là của module.
  Mọi giao dịch ghi lỗi hay khối đều cập nhật dòng của lượt trước, và mọi chỗ xoá xoá dòng của lượt trước: lô hay phần tải lên
  đang chạy không để lại gì sau khi lượt bị xoá. Người nhập được kiểm lại sau khi dòng của lượt commit, nên tài khoản bị xoá lúc
  còn chờ phần đầu của file cũng không để lại lượt.
  Giới hạn: request đứt đúng giữa hai bước đó thì còn dòng `uploading` (không có nội dung file) tới lần dọn kế, sau 24 giờ.
  Căn cứ thời hạn: Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 (hiệu lực 01/01/2026) Điều 3 khoản 3: lưu trong khoảng
  thời gian phù hợp với mục đích xử lý; do AI rà 17/12/2026, đọc bản Công báo số 971+972, congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf.
- **Lỗi dòng giữ câu mẫu và tham số, không giữ câu đã điền** (`message` + `params`, `ops/imports/message.rs`): dịch lúc đọc theo
  ngôn ngữ người xem, vì người nhập và người xem lỗi có thể khác nhau. `params` là `NULL` ở dòng của bản trước: trả nguyên câu.
- **Tách / gộp khách:** ba bảng nhập là `ephemeral`; lượt đang chạy khi gộp thì dừng, phần thiếu nhập lại ở khách nhận.
- **Lô 200 dòng** (`ops/imports/run.rs` `BATCH_ROWS`), kiểm lại người nhập trước mỗi lô: thu hồi quyền thì ghi thêm
  nhiều nhất một lô. Vì: đo 100k dòng 17/12/2026 (bản debug, bộ xác thực giả của testkit) lô 50 / 100 / 200 / 500:
  Postgres 2,6 / 2,1 / 1,6 / 1,2 s, SQLite 1,8 / 1,3 / 1,1 / 0,9 s; 200 lấy gần hết lợi của lô lớn, số lần kiểm lại
  (vài câu của module `auth` mỗi lần) còn 1/4 so với lô 50. Không kiểm theo thời gian: một con số dễ hiểu, dễ test.
  Với `auth` thật (e2e `import_recheck`, 10k dòng, phiên hay API key): mỗi lô tốn ~2 ms trên Postgres, ~1,5 ms trên
  SQLite (gồm lần kiểm lại); lô 50 → 200: Postgres ~650 → ~350 ms, SQLite ~470 → ~240 ms.

### Xuất dữ liệu hàng loạt
- **Một khung chung ở kernel** (`autoxide_kernel::exports`, `ops/exports/`, hạng ổn định; chủ dự án duyệt đợt 24/12/2026), đối xứng với
  khung nhập: module khai `Exporter` trong `Manifest::exporters`, đăng ký `ExportHandler` trả từng trang bằng chính hàm danh
  sách REST dùng. Hướng dẫn: `docs/guides/bulk-export.md`. Chỉ CSV.
- **Bộ lọc do exporter khai, kernel kiểm** (25/12/2026, thiết kế do AI chọn; `ops/exports/filter.rs`): năm kiểu (`text`, `uuid`, `choice`, `date`,
  `boolean`), `many` cho danh sách, khoảng ngày là hai bộ lọc nối bằng `not_before`. Tham số lạ, sai kiểu, `null`, rỗng đều 422:
  bỏ qua lặng lẽ là ra file rộng hơn ý người xuất. Cùng lý do: handler đọc tên không khai, hay trả dòng mà chưa đọc bộ lọc đã gửi, là lỗi; lượt có bộ lọc chạy bằng loại job
  riêng (`kernel.run_filtered_export`) để bản cũ chạy cùng lúc nâng cấp không giành được; lùi migration xoá lượt còn mở có bộ lọc; và lượt đang chờ mà exporter
  không còn nhận bộ lọc của nó thì hỏng (`export_filters_changed`).
  Bộ lọc không quyết quyền: phạm vi vẫn do hàm danh sách của module áp; kernel không biết cột nào là đơn vị nên không kiểm thay được.
  Giá trị lọc coi như dữ liệu cá nhân: chỉ ở dòng của lượt (`kernel_exports.filters`), mất cùng dòng; không ra event, job, log;
  chỉ người xuất còn quyền của exporter thấy, còn lại (quản lý lượt xuất, người "xem như", API key chỉ vài bản ghi hay chỉ một đơn vị,
  kể cả lượt chính key đó tạo: dòng của lượt không ghi nó lọc trong phạm vi nào) thấy `null`; bản xuất dữ liệu khách bỏ cột này; bản xuất dữ liệu cá nhân chỉ nêu tên bộ lọc (giá trị có thể nói về người khác).
  Lỗi handler trả ở lượt có bộ lọc chỉ giữ phần viết sẵn trong chương trình (mã, câu mẫu), giá trị thành `•••`, bỏ nguyên nhân gốc
  (`Error::without_values`): câu lỗi có thể chép giá trị lọc mà người quản lý và người vận hành đọc được. Đổi lại người vận hành phải
  xuất lại không bộ lọc để đọc nguyên nhân.
  Giới hạn: tên người đã xoá gõ trong bộ lọc của người khác còn tới khi lượt hết hạn, như trong file; câu trả lời lưu theo
  `Idempotency-Key` chép bộ lọc tới 24 giờ, cả khi lượt bị xoá sớm hơn (bảng đó không vào bản xuất dữ liệu khách); hai bản
  chạy chung quá khoảng nửa giờ thì bản cũ có thể dùng hết lượt thử của lượt có bộ lọc: lượt đứng ở `queued` tới khi hết hạn hay
  người xuất xoá, không ra file sai.
- **File nằm ở nơi lưu file chung** (`dyn Storage`, `row-exports/<lượt>/<lần chạy>.csv` dưới tiền tố của khách), không phải bảng khối
  như file nhập: không phình database và backup, không giữ bên ghi duy nhất của SQLite. Đổi lại phải tự lo file mồ côi: mỗi lần
  chạy ghi một tên riêng, ghi tên đó vào dòng trước khi ghi file; job dọn của khách xoá file không còn lượt nào cần.
- **Người xuất kiểm lại trước mỗi trang; file chỉ giao cho chính người đó** khi họ còn với tới MỌI thứ lúc bắt đầu file
  (`ops/exports/reach.rs`: toàn bộ quyền, rào, role; không đơn vị nào bị dời khỏi nhánh; không chia sẻ bản ghi nào kết thúc; key
  "chỉ bản ghi đã chọn" thì phải đúng key đó), không chỉ còn permission của exporter. Vì: hàm đọc có thể mở thêm cột
  theo permission khác mà kernel không biết; thà bắt xuất lại còn hơn giao file rộng hơn quyền hiện tại.
  Giới hạn: một bản ghi tự đổi đơn vị hay chủ thì file cũ không đóng (kernel không biết bản ghi nào nằm trong file).
  `kernel.exports.manage` thấy và xoá mọi lượt, không tải được: người giữ nó có thể không có quyền xem dữ liệu của module.
- **Hạn giữ `AUTOXIDE_EXPORT_RETENTION_DAYS` (7, tối đa 30)**, `Manifest::retention` `kernel.exports`, loại `sensitive` vì kernel không
  biết module khai cột nào. Cùng căn cứ thời hạn với lượt nhập (Luật 91/2025/QH15 Điều 3 khoản 3). Không dài hơn `AUTOXIDE_SYNC_RETENTION_DAYS`, vì
  chia sẻ đã kết thúc chỉ còn dấu vết chừng đó ngày. Xoá tài khoản thì xoá lượt và
  file của người đó (lỗi xoá file thì event giao lại).
  Giới hạn: file người khác đã xuất vẫn chứa dòng về người vừa bị xoá tới khi hết hạn; vì vậy hạn ngắn.
- **Tách / gộp khách xoá mọi lượt xuất của khách nguồn** (`ops/exports/relocation.rs`): file cũ có thể chứa dòng nay thuộc khách kia.
- **Chặn công thức là phép đi về đủ cặp** (`ops/imports/csv.rs`): chữ mà bỏ các dấu `'`, `"`, khoảng trắng ở đầu đi là công thức thì
  thêm một dấu khi ghi, gỡ đúng một dấu khi nhập; làm vậy ở đầu ô và ở mỗi phần đứng sau `;`, tab hay xuống dòng (bảng tính đặt tách ở `;`
  không hiểu ngoặc kép của ta, cắt ô ở đó thành ô mới) — mọi chuỗi, kể cả chữ vốn có sẵn `'=`, nhập lại ra đúng nó. Chỉ áp cho cột chữ: số âm vẫn là số. Nhập gỡ dấu ở
  mọi file, cả `.xlsx`: người dùng hay mở file xuất bằng Excel rồi lưu lại dạng đó.

### GraphQL
- **GraphQL là lớp thứ hai gọi cùng service như MCP; REST + OpenAPI vẫn là hợp đồng chính và nguồn sinh SDK**
  (chủ dự án). Schema chiếu từ OpenAPI lúc chạy bằng `async-graphql` (API `dynamic`, chỉ kernel khai); mỗi field chạy
  chính handler REST qua router con. Không subscriptions, không batch. Giới hạn, mã lỗi: `docs/guides/graphql.md`.
- **Mỗi field gốc / lô quan hệ là một request REST,** đếm ở cả ba giới hạn tốc độ. Extension chép sang field theo danh
  sách trắng (`http::kept_extensions`): mỗi field xác thực lại; thân, điều kiện, `Idempotency-Key`, duyệt là đối số
  của từng field; đối số path mã hoá chặt để không đổi được route.
- **Chống DoS ngoài giới hạn của `async-graphql`** (kiểm độc lập). Vì: parser đệ quy không giới hạn (tràn stack = cả
  tiến trình chết), "fragment bomb" nổ lũy thừa khi kiểm hợp lệ, thư viện không có trần số lỗi, alias / introspection
  nhân giá trị mà độ phức tạp không thấy, dựng introspection tốn CPU mà không cần đăng nhập. Nên: quét, đếm trước khi
  parse / kiểm (`graphql/limits.rs`, `graphql/prune.rs`, `http/graphql.rs`); ngân sách byte đầu ra, số lời gọi REST
  (`graphql/execute.rs`, `graphql/introspection.rs`); cache introspection và tính thêm lượt rate limit
  (`graphql/introspection_cache.rs`). Lý do từng trần ghi tại code.
  Giới hạn: chi phí dựng introspection (~170 ms) là ước lượng, chưa đo bằng bản release.
- **Introspection bật mặc định:** schema chỉ chiếu lại `/api/v1/openapi.json` vốn công khai, tắt không giấu thêm gì.

## MCP và agent dùng API

### Bề mặt cho agent
- **Agent dùng REST (OpenAPI), MCP, `/llms.txt`, `/llms-full.txt`, `/.well-known/api-catalog` (RFC 9727),
  `docs/arazzo.json`.** Chưa làm A2A / agent card: xét lại khi Autoxide tự chạy agent nhiều bước hay client chỉ nói A2A.
- **API key loại `agent`** (gắn một người, permission tập con, có hạn, có duyệt) là đường cho agent không dùng OAuth.
- **Eval agent:** việc mẫu ở `crates/app/evals/agent/tasks/`, chỉ tính xong khi request kiểm trạng thái máy chủ đúng;
  chạy trong `e2e::agent_eval` trên cả hai database. Không có chế độ mô hình thật; agent ngoài ghi kết quả theo
  `docs/quality/agent-eval.schema.json`.

### MCP server
- **Kernel tự cài MCP, không `rmcp`** (nó kéo `chrono`), ở `/mcp` và `/mcp/<module>`: không giữ phiên, trả một JSON,
  phục vụ cả `2026-07-28` lẫn bản cũ (`initialize`). Xác thực chung `Authenticator` với REST; `Origin` kiểm theo
  `AUTOXIDE_HTTP_CORS_ORIGINS`. CI job `mcp-oauth` chạy SDK TypeScript chính thức qua trọn luồng OAuth, cả hai database.
- **`docs/mcp-tools.json` là hợp đồng tool,** `api-diff` so với tag trước; từ `1.x` tool bỏ dần khai `Deprecation::tool`.

### Tool, resource, prompt
- **Tool tên `<module>.<động_từ>_<danh_từ>`,** đầu vào phẳng (không kiểu lồng, không `$ref`, vì client không đọc
  `$ref`), khai permission hoặc `for_any_signed_in()`. Tool sửa nhận `version` (= `ETag`) thay `If-Match` (gate
  `mcp-parity`, không có danh sách miễn); `updated_at` như câu trả lời ghi cũng được, vì tool không có header `ETag`.
- **Gợi ý tool ghi đủ bốn, cả `false`** (mặc định của đặc tả là `destructiveHint` / `openWorldHint` = `true`).
  `open_world` xét theo tác dụng cuối (người ngoài nhận tin, đối tác bị gọi — trực tiếp, qua job hay event); phân vân
  thì đánh open world. `idempotent`: tạo mới chỉ khi khoá chống trùng bắt buộc trong đầu vào; chuyển trạng thái khi gọi
  lại không làm gì thêm; không khi gọi lại vẫn ghi event, hay bỏ dở phần còn lại mà báo thành công.
- **Dấu "qua MCP" (`Principal::via_mcp`)** đặt ở đúng một chỗ, lớp xác thực của `/mcp`, và đi theo `PrincipalSnapshot`
  vào job; client không khai hay bỏ được; module là mã tin cậy, phải chuyển nguyên actor của event (mục dưới). Không đổi `actor_kind` thành `agent`: loại bên gọi
  nói về credential và quyết định duyệt lệnh, nhật ký; một người gọi tool bằng phiên của mình vẫn là người đó.
  Event mang dấu này riêng (`Actor::via_mcp`; cột `actor_via_mcp` của `<module>_events`, bước bảng phụ
  `h0004_events_via_mcp`, chỉ ghi khi có dấu), và nhật ký kiểm toán ghi `details.access.via = "mcp"`: người đọc nhật ký thấy
  "người này, qua một agent hay client MCP", mà `actor_kind` giữ nghĩa cũ. Vì: không có dấu thì lệnh agent làm bằng phiên của
  một người trông y như chính tay họ làm. Dòng nhật ký cũ không có dấu; bảng event bị tạo lại sau `h0004` thì thiếu cột,
  kernel không ghi / đọc (như nguồn request). Event ghi thay người bấm (hoàn tất lượt tải file, kết quả duyệt role và quyền
  hỗ trợ) mang dấu của lệnh gốc.
  Giới hạn: các bước chạy nền của lượt dời / tách / gộp khách dựng lại người làm từ dòng lượt nên không có dấu (event mở lượt
  thì có); webhook và luồng SSE chỉ đưa loại người làm, chưa đưa dấu; lúc triển khai cuốn chiếu, tiến trình bản cũ giao event
  thì dòng nhật ký không có dấu.
- **`Principal` của việc chạy theo event** (`Principal::from_actor(&event.actor, khách)`, hạng ổn định; do AI chọn, 26/12/2026):
  giữ người, API key / grant OAuth, đường vào, loại và dấu MCP, để event ghi tiếp có cùng `Actor`; KHÔNG có permission hay
  role nào, không phải phiên, không qua `require_fresh`; `None` khi sau actor không có tài khoản (hệ thống, khách vãng lai).
  Vì: actor không ghi quyền, tra lại quyền hiện tại của người đó thì rộng hơn thứ họ đã dùng (API key hẹp, scope OAuth). Việc
  nền cần quyền thì chụp `Principal::snapshot` vào job rồi `recheck`.
  Giới hạn: chỉ dùng để nói ai làm. Actor không cho biết người dùng cuối, chỉ-đọc, rào của key, khách gốc của nhân sự nền tảng,
  "xem như" (khi đó người làm là người xem) hay lối vào giấu khách, nên không được quyết theo các thuộc tính đó.
- **`tools/list` chỉ hiện tool người gọi dùng được** (cùng điều kiện lời gọi, `Tool::listed_for`); tool khác như không
  tồn tại. Người gọi / khách / gói chỉ đọc không thấy tool ghi.
- **API key chỉ mang permission mức đọc vẫn gọi được tool và endpoint chỉ cần `signed_in`** (việc của chính người dùng
  trên dữ liệu của mình) và `tools/list` liệt kê chúng; "chỉ đọc" của key là tập permission, không phải cờ chặn mọi
  lệnh ghi (chủ dự án, 11/12/2026).
- **Danh sách MCP trang 500 mục** (`cursor` mờ), vì nhiều client chỉ đọc trang đầu.
- **Kết quả cùng envelope REST;** `outputSchema` sinh từ kiểu trả về; gate `mcp-tool-contract` chặn JSON tự do. Lỗi
  `isError` không có `structuredContent` (SDK TypeScript kiểm cả kết quả lỗi): thân lỗi JSON nằm trong khối `text`.
- **Chống chèn lệnh qua dữ liệu do kernel đánh dấu, module không khai gì:** chuỗi tự do trong kết quả mang `_meta`
  `autoxide/untrusted` + khối chữ `audience: ["assistant"]`; OpenAPI gắn `x-autoxide-untrusted`. Đánh dấu rộng có chủ
  đích (thừa vô hại, thiếu thì có hại). Dùng `_meta` vì đặc tả `2026-07-28` chưa có trường chuẩn (SEP-1913 / SEP-1561):
  đổi khi có. Hướng dẫn: `docs/guides/untrusted-content.md`.
- **Việc chạy lâu là task MCP** (extension `io.modelcontextprotocol/tasks`), không bảng task: `taskId` là token mờ không
  ký; mỗi lần dùng gọi tool trạng thái / huỷ như người gọi, qua cùng chốt (`http/mcp/tasks.rs`).
  Giới hạn: giải base64 đọc được nội dung id — chấp nhận vì id không trao quyền gì.
- **Không `notifications/progress` qua SSE:** tiến độ ở `statusMessage` của `tasks/get`; tool đồng bộ đều ngắn.
  Vì: việc lâu trả task ngay, không còn request mở; giữ POST mở hàng phút là thứ extension tasks tránh. Xét lại khi có
  tool đồng bộ chạy lâu hay cần `notifications/tasks`.
- **Tool trạng thái / huỷ của việc nền không được deprecated khi tool bắt đầu chưa deprecated:** task gọi chúng thay
  client nên client không thấy cảnh báo.
- **Huỷ lượt xuất dữ liệu khách:** chỉ người đã xin hay nhân sự nền tảng, để quản trị khách không dừng được lượt xin
  theo yêu cầu pháp lý / khi huỷ thuê bao; không cần duyệt khi agent gọi (xin lại được). Event xin / huỷ có id cố định,
  ghi bằng `Outbox::record_once`; không ghi được event thì lượt `failed`, không có file nào ra mà thiếu event.
  Giới hạn: job xếp bởi bản trước (payload không có người xin) không kiểm event.
- **Elicitation chỉ dạng form, chỉ trường phẳng,** không `requestState`; khởi động báo lỗi nếu trường trông như bí mật —
  không bao giờ hỏi mật khẩu, key, thanh toán. Không dạng `url`, không sampling / roots.
- **Resource `autoxide://<module>/<path>`, prompt `<module>.<tên>`** khai qua `Module`; không có / không được dùng trả cùng
  lỗi `invalid_params`. Đối số prompt là dữ liệu (`PromptArguments::fenced`).
- **Lỗi ghi có điều kiện (412) của tool** mang `current` (bản ghi hiện tại, như `current` của Problem trong REST) và
  `version` (chuỗi để gửi lại trong tham số `version`), cùng nguồn `Error::current`.
- **Ngôn ngữ của lời gọi MCP** (`Accept-Language` của request MCP, như REST) đi qua `task_local` của kernel
  (`mcp.rs`), vì tool không có chỗ nhận ngôn ngữ ở chữ ký. Ngoại lệ có chủ đích của "không `task_local!`" (mục Nền đa khách):
  khách vẫn là tham số tường minh. Module đọc nó bằng `autoxide_kernel::mcp::language()` (đường ổn định trong
  `xtask/stable-surface.txt`): tool trả câu chữ theo ngôn ngữ người gọi như REST cùng việc.
- **Gate `mcp-parity`** (`crates/cli/src/mcp_parity.rs`; `cargo xtask check` đọc `docs/openapi.json` và `docs/mcp-tools.json`): mỗi operation REST
  (không công khai, không phải SCIM của IdP) có tool cùng việc, và tool với operation nhận ĐÚNG cùng tập permission
  (`x-permissions` và `Tool::requires` + `or_requires` — `or_requires` gọi được nhiều lần, mỗi lần một permission thay thế — đều nghĩa "bất kỳ một"; `also_requires` không thuộc tập này). "Cùng việc" theo tên (`<module>_<tên>` ↔
  `<module>.<tên>`) hay cặp khai tay ở `xtask/mcp-parity-pairs.txt` khi tên khác nhau. Ngoại lệ ở
  `xtask/mcp-parity-allow.txt` (`rest-only`, `permission`), chỉ giảm. Tool được hẹp hơn REST, không bao giờ rộng hơn.
  Module ở repo riêng: `cargo autoxide check` dựng máy chủ của repo đó, chạy `openapi` và `mcp-manifest` không cài đặt nào, so
  phần của từng module; ngoại lệ và cặp tên ở `mcp-parity-allow.txt` / `mcp-parity-pairs.txt` cạnh `Cargo.toml` của module.
  Vì: permission, đường dẫn và schema chỉ đủ khi chương trình đã dựng; bản dựng dùng lại cho `cargo build` của `check.sh`.
  Cài đặt bắt buộc của module không cần mặc định: lệnh in tài liệu đọc biến KHÔNG đặt bằng ví dụ đã khai (`Setting::with_example`), hay chữ
  ngẫu nhiên với secret không có ví dụ (`ConfigReader::for_documents`); biến đặt sai vẫn là lỗi. Cần một giá trị đúng kiểu vì route và tool
  chỉ có sau `start`. `runtime::start` từ chối chạy thật với cấu hình đọc kiểu đó. Biến bắt buộc không phải secret mà không khai ví dụ thì
  luật đỏ và nói cách sửa.
- **Tool cần nhiều permission cùng lúc khai `Tool::also_requires`:** người gọi cần một permission "bất kỳ một"
  (`requires` / `or_requires`) VÀ mọi permission `also_requires`; áp cả `tools/list` (`Tool::allows`) lẫn lúc gọi
  (`Tool::authorize`, từng cái qua `Principal::require` như service REST, kể cả xác nhận lại). Tách khỏi tập "bất kỳ
  một" để `mcp-parity` vẫn so tập đó với `x-permissions`; `docs/mcp-tools.json` ghi trường `also_requires` (chỉ khi có),
  mô tả tool trong `tools/list` thêm "Also requires …", danh mục module trả `also_requires`. Gọi `requires` hai lần với
  hai permission khác nhau là lỗi khai (lần hai từng âm thầm thay lần một: `send_group_notification` thực chất chỉ cần
  `notifications.send_group`) — module không khởi động được. Vì: service kiểm cả hai, nhưng tool vẫn hiện với người
  thiếu một permission (vd `retry_message` cần `send` và `messages.read`), mời một lời gọi chắc chắn hỏng.

### Duyệt lệnh rủi ro khi agent gọi
- **Lệnh rủi ro mang `x-approval: "agent"`:** mọi `DELETE`, lệnh có đuôi là động từ chạm tiền / không hoàn tác (`RISKY`
  của gate, gồm `approve`), `RISKY_OPERATIONS`, mọi lệnh cấp quyền. Agent nhận 202 `approval_required`, gửi lại kèm
  `Autoxide-Approval` + cùng `Idempotency-Key`; duyệt dùng một lần, hạn 24 giờ, gắn đúng credential; như nhau REST và
  MCP. Gate `api-approval` / `mcp-approval`; ngoại lệ `xtask/approval-allow.txt` chỉ cho thu hồi quyền, dữ liệu nhỏ của
  chính người gọi, trạng thái an toàn, bước duyệt chỉ phiên đăng nhập làm được.
- **Một yêu cầu chờ cho mỗi lệnh và credential:** gửi lại đúng lệnh (cùng method, địa chỉ, thân) khi yêu cầu cũ còn chờ trả
  lại chính yêu cầu đó, không tạo thêm; chỉ mục duy nhất từng phần (`status = 'pending'`, lệnh của agent) chặn hai request song
  song, yêu cầu quá hạn được đánh `expired` trước khi tạo mới. `summary` mang đường dẫn đầy đủ. "Credential" là API key
  hay grant OAuth; không có cái nào (phiên đăng nhập, automation, job: `Principal::credential_id` là `None`) thì mọi
  lời gọi của cùng người gom thành MỘT nhóm, cả khi chặn trùng lẫn khi dùng bản đã duyệt (NULL chỉ khớp NULL). Cả hai
  database coi hai NULL là khác nhau trong chỉ mục duy nhất, nên nhóm này có chỉ mục từng phần riêng
  (`api_key_id IS NULL`), không dùng `NULLS NOT DISTINCT` (SQLite không có).
- **Người duyệt thấy nội dung lệnh (`details`):** lớp duyệt dựng từ CHÍNH byte query + thân đã băm, hiện MỌI trường (không
  cho endpoint chọn trường); không cắt — quá 50 trường hay 32 KiB thì từ chối 422.
  Vì: lệnh chỉ chạy lại được với đúng byte đó nên tóm tắt không lệch lệnh; trường không hiện / bị cắt vẫn chạy mà
  người duyệt không thấy (tên khai sai, `alias`, nhồi trường rác, bcc dài).
  Che `•••` mọi độ sâu: trường schema thân đánh `writeOnly` / `format: password` (module đánh `#[schema(write_only)]`), và
  lưới an toàn theo tên (`mcp::sensitive_name`) chỉ cho tên schema có khai — key trong object tự do (tham số mẫu thư)
  không che theo tên, vì thứ gửi ra ngoài phải thấy được (agent giấu link dưới key `otp`). Giá trị bị che là phần
  người duyệt không kiểm được. Giá trị hiện dạng JSON, ký tự ẩn / đổi chiều viết `\uXXXX` (ngoài BMP: cặp surrogate, để vẫn là
  JSON đúng giá trị): đủ `Default_Ignorable_Code_Point` và `Bidi_Control` của Unicode, bảng tự viết trong `details.rs`.
  `body_hash` là HMAC với khoá máy chủ (`SecretKey::derive`), không SHA-256 trần: thân có thể là mật khẩu.
  Chỉ đúng credential đã xin (hay chủ trong phiên) và người quyết được, phủ phạm vi agent, thấy `details`; chỉ khi xem
  MỘT yêu cầu (GET, MCP `get_approval`, 202, câu trả lời khi quyết), danh sách không mang (khỏi xét phạm vi từng dòng,
  khỏi response vài MB). Dọn: job `kernel.clean_approvals` của từng khách (xếp khi có yêu cầu đầu, tự hoãn mỗi ngày) xoá
  `details` 30 ngày sau hạn (`RetentionPolicy` `kernel.approval_details`); có trong bản xuất của người xin
  (`approval_requests`); tài khoản người xin bị xoá thì xoá `details` và cho lệnh đang chờ hết hạn.
  Giới hạn: ID (role, file…) chưa được tra ra tên cho người duyệt.
- **Dữ liệu cá nhân trong yêu cầu duyệt tìm bằng cách so chữ** (`ops/approvals/mention.rs`): email, số điện thoại (mọi
  cách viết, cả dạng nội địa `0…`), ID bản ghi / người dùng, ở mọi trường. Xoá theo người (`SubjectData` của kernel,
  `USER_DELETED`): xoá cả `details`, che trong `summary` / `reason`, lệnh chưa chạy (chờ hay đã duyệt) hết hạn; ai duyệt,
  lúc nào, lệnh gì còn lại. Email / số điện thoại trong đường dẫn không vào `summary` (chỉ ở `@path` của `details`).
  Lý do từ chối cùng hạn lưu 30 ngày. Căn cứ: Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 4 khoản 1.
  Bản xuất: lệnh còn nêu người khác (email, số, UUID) thì chỉ đưa phần nêu người đó, liệt kê trường đã bỏ. Audit chỉ giữ mã
  băm của lý do từ chối (`EventInfo::hashed`).
  Vì: `details` chép mọi trường kể cả map tự do, chờ module khai trường nào là dữ liệu cá nhân thì sót; không biết
  trường nào nói về người đó nên xoá cả, và lệnh không xem được nữa thì không được chạy.
  Giới hạn: chỉ có tên người thì không tìm ra (cả khi tìm lẫn khi bỏ người khác khỏi bản xuất), số nội địa thiếu số 0 đầu; email của người dùng (kernel chỉ biết ID) chờ hạn lưu.
- **Lượt duyệt gắn với phiên bản bản ghi:** endpoint khai header `If-Match` thì agent phải nêu một `ETag` (thiếu hay `*`
  → 428 `kernel.approval_version_required`), vào băm lệnh và hiện ở `@if_match`; chạy mà handler trả 412 thì thành
  `kernel.approval_outdated`. Endpoint không khai header thì không đòi, header thừa vẫn băm nhưng không hiện (khỏi tưởng
  là đã gắn). Vì: lệnh chờ tới 24 giờ, bản ghi đổi thì người duyệt xem một bản mà lệnh ghi lên bản khác.
- **Lệnh "tạo lần đầu hoặc thay":** chưa có bản ghi thì chưa có `ETag` để nêu, nên agent gửi `If-None-Match: *` ("tôi thấy
  chưa có gì"; RFC 9110 §13.1.2), vào băm và hiện ở `@if_none_match`; lúc chạy đã có bản ghi thì 412 `kernel.approval_outdated`.
  Chỉ endpoint khai header `If-None-Match`; handler nhận `unstable::version::Precondition` thay `IfMatch`.
  Giới hạn: tool MCP chỉ có `version`, chưa có cách nói "tôi thấy chưa có gì"; không gửi `version` là không kiểm.
  Handler nhận `IfMatch` gặp `If-None-Match: *` ở lệnh ghi thì 412, để khai nhầm kiểu không thành ghi đè lặng lẽ.
- **Đọc và so tham số `version` của tool ở một chỗ:** `version::{text, expected, require}` (trường `version` của câu
  trả lời, tham số `version` đọc như `If-Match`, 412 khi dòng đã khoá khác bản đã đọc). Module không tự chép.
- **Phiên bản nằm trong thân (`version`) khi câu trả lời không phải đúng một bản ghi:** danh sách cài đặt khách, gói của khách
  (kèm lượng đang dùng). Vì: danh sách không có một `ETag`; `ETag` theo lần gán gói sẽ làm `If-None-Match` trả 304 với lượng
  dùng cũ.
- **Một lượt duyệt chạy nhiều nhất một lần:** đánh `used` TRƯỚC khi handler chạy, transaction riêng. Tiến trình chết ở
  giữa thì lệnh có thể chưa chạy, agent xin lại. Vì: kernel không biết handler đã commit chưa; chạy sót thì xin lại
  được, chạy hai lần thì không gỡ được. Lời từ chối của chính lớp duyệt không giữ theo `Idempotency-Key`.
- **Lệnh chỉ rủi ro với một số thân** khai thêm `approval_unless(granted = false)` (`x-approval-unless`; tool:
  `requires_approval_for_agent_unless`): thân là object JSON có đúng các giá trị đó thì chạy ngay, mọi thân khác, kể cả thân không
  đọc được, chờ duyệt. Lệnh đã duyệt mang `Principal::approval` (yêu cầu, người duyệt, lúc xin) để module ghi vào bản ghi.
  Vì: tách endpoint chỉ để tách bước duyệt thì "đồng ý" và "rút" thành hai đường khác nhau cho giao diện.
- **Agent không tự duyệt;** lệnh không cần permission do chính chủ agent duyệt.
- **Người duyệt phải với tới ít nhất bằng agent lúc xin:** giữ MỌI permission của lệnh mà agent giữ, mỗi cái phủ mọi
  grant của agent (`access::covered`, `ops/approvals/who.rs`); thiếu → 403 `kernel.approval_out_of_scope`.
  Vì: agent chạy với mọi permission và cả phạm vi của nó; "có permission ở đâu đó" là chưa đủ.
  Agent giữ permission ở nút gốc (`require_at_root` cho qua) thì người duyệt cũng phải giữ ở gốc, kể cả permission không
  theo nút (điều phối, 29/12/2026). Vì: lệnh có đòi gốc hay không chỉ code của handler biết, lúc duyệt chưa chạy nó, nên
  chọn phía chặt; muốn người ở nhánh duyệt được thì cấp quyền cho agent (hay gắn key) ở đúng nhánh đó.
  Phần chung của hai lần xét quyền (`Principal::bounded_by`) cũng ở gốc chỉ khi cả hai bên ở gốc: quyền có thêm sau lúc xin
  không đưa lệnh đã duyệt lên gốc. Grant giữ nguyên là phần chung đúng về bản ghi, "không tính là ở gốc" ghi riêng
  (`Principal::off_root`): dời grant về nút khác thì có lúc rộng ra (`own`), có lúc mất nhánh (`subtree`).
- **Lệnh đã duyệt chạy với phần chung của ba bên:** agent lúc này, agent lúc xin, người duyệt (thứ họ có ở cả lúc duyệt lẫn lúc
  này; người vào từ khách khác: như lúc họ duyệt; chủ agent tự duyệt lệnh không khai permission: cũng vậy)
  (`within_approved`, `Principal::bounded_by`). Vì: lúc duyệt chỉ biết permission
  endpoint khai; handler còn xét thêm (quyền của role được trao, địa chỉ ngoài, bản ghi của ai), nên xét trên phần chung thì
  không ai duyệt được việc chính họ bị từ chối. Cần cả bản chụp lúc duyệt: quyền thường trực gồm cả role mà điều kiện (giờ, địa
  chỉ) lúc đó không cho dùng. Không chọn khai trước ở permission "lệnh này xét cả người gọi": quên khai là hở, mà khai thì
  chặn cả người duyệt được (tạo tài khoản dịch vụ không trao gì). Phần chung không viết được bằng grant thì bỏ (phía chặt), vd
  `own` của agent với một nhánh của người duyệt.
- **Luật không phải permission thì hỏi riêng từng người đứng sau lệnh** ("của mình", "không tự làm cho chính mình", "chỉ người
  của chính khách", bản ghi được chia sẻ cho ai): `Principal::behind` / `each_behind` / `refusal_about` (agent, rồi người
  duyệt, mỗi người với quyền của riêng họ). Vì: phần chung không trả lời được loại luật này; agent tới file vì là chủ, người
  duyệt tới vì có `files.manage` thì cả hai đều được, dù không có quyền nào chung. `check_on` / `require_on` / `scope_on` /
  `access_on` của kernel tự hỏi cả hai. Dùng ở `auth` (`require_home_account`, rào khách con, `role::behind`) và `files`
  (`visible`). Giới hạn: job do lệnh đó tạo ra mang phần chung và role chung (trừ thư có file đính kèm: quyền của riêng agent, xem dưới); bản ghi chia sẻ thẳng cho chủ agent thì job vẫn
  tới được (chưa lệnh chờ duyệt nào trong repo đi đường này).
- **Lệnh đã duyệt bị từ chối thì nói đúng ai thiếu:** luật vừa từ chối phần chung được hỏi lại với riêng agent lúc này
  (`Principal::alone`); agent qua được → 403 `kernel.approval_too_narrow` (agent có thêm quyền sau lúc xin, hay người duyệt
  thiếu: xin lại là có ích); agent cũng không qua → câu từ chối của chính agent. Quyết định vẫn chỉ xét phần chung. Mọi hàm kiểm quyền
  của kernel tự làm; service có luật riêng về "người gọi có tới đâu" thì hỏi bằng `Principal::ask`, luật chạm database thì
  `who_lacks`. Vì: đoán từ mã lỗi hay tên permission sau khi handler chạy xong thì sai khi cả hai cùng thiếu, hay khi lời từ chối
  không nêu permission (422, 404). Giới hạn: module ngoài tự viết luật mà không hỏi như vậy thì vẫn an toàn, chỉ là agent
  đọc câu của module.
- **403 và 404 của lệnh đã duyệt không giữ theo `Idempotency-Key`:** lượt duyệt đã dùng, agent xin lại bằng cùng key. Vì: người
  khác duyệt thì có thể được (bản ghi ngoài tầm người duyệt là 404), nên không phải câu cuối.
- **Xét duyệt đọc bản vừa commit:** yêu cầu và phạm vi của agent đọc cùng một câu, lúc quyết thì qua kết nối ghi: thiếu phạm vi nghĩa là "yêu cầu cũ, không so",
  nên đọc riêng trên bản sao trễ sẽ nới quyền người duyệt. Cây tổ chức lúc quyết, lúc dùng lượt duyệt và lúc
  cắt quyền của agent theo phạm vi lúc xin cũng đọc bản vừa commit.
- **Lúc agent dùng lượt duyệt, người duyệt phải vẫn còn duyệt được lệnh đó** (điều phối, 28/12/2026): tài khoản còn hoạt động,
  còn đủ permission và phạm vi như lúc duyệt, hỏi qua `Authenticator::principal_of` (quyền thường trực: ngoài giờ làm việc
  thì lần duyệt vẫn đứng); không còn → 409 `kernel.approval_approver_revoked`, lượt duyệt thành
  `expired` hẳn, agent xin lại. Không để dành cho lúc người đó có lại quyền: agent đã xin lượt khác, lệnh sẽ chạy hai lần.
  Bộ xác thực không trả lời được thì coi là không còn. Vì: lệnh chạy được tới hạn của yêu cầu, có khi gần 24 giờ sau lúc duyệt; người bị khoá hay hạ quyền
  trong lúc đó không để lại lệnh chạy bằng thẩm quyền đã mất.
  Lệnh không đòi permission thì không hỏi: người duyệt là chính chủ agent, credential của họ vừa xác thực nên quyền lúc này đã nằm
  trong quyền của agent; chỉ xét thêm quyền họ có lúc duyệt. Lượt duyệt không có bản chụp người duyệt (duyệt bằng bản cũ hơn) cũng
  là không còn duyệt được: 409, agent xin lại.
  Giới hạn (giữ có chủ ý): người duyệt vào từ khách khác (nhân sự nền tảng, hỗ trợ, uỷ quyền) không bị hỏi lại; quyền của họ
  chỉ có qua lối vào của một request (`Authenticator::enter`, xét cả địa chỉ máy khách), không hỏi được khi không có request
  của họ. Lối vào của họ ghi ở `decider` lúc quyết. Hỏi xong mới đánh `used`, không chung transaction (dữ liệu tài khoản thuộc
  module khác): quyền mất đúng khe đó thì lệnh vẫn chạy, như khi mất ngay sau lúc lệnh bắt đầu.
  Lần xác nhận lại danh tính (step-up) tính theo chính sách của khách lúc duyệt: khách siết `auth.step_up` sau đó thì lượt đã
  duyệt vẫn dùng được tới hạn của yêu cầu (24 giờ từ lúc xin), yêu cầu còn chờ thì theo chính sách mới. File đính kèm của thư: người duyệt được xét
  lúc nhận lệnh, không xét lại lúc job gửi thư đọc file.
- **Lệnh của agent đã duyệt mà quá hạn đọc là `expired`** (một yêu cầu, danh sách, bộ lọc): không dùng được nữa thì không hiện
  `approved`. Yêu cầu do module tạo giữ `approved`: quyết định đã có hiệu lực, hạn chỉ là hạn chờ quyết.
- **Thu hồi chia sẻ (`kernel.revoke_share`) không chờ duyệt,** như REST: chỉ thu hẹp quyền, và agent chỉ có MCP phải gỡ được chia
  sẻ sai ngay.
- **Yêu cầu duyệt do module tạo đi chung một cơ chế** (`unstable::approvals::raise` cùng transaction). Người xin không
  tự duyệt; người duyệt phải step-up. Kernel giữ quyền người quyết LÚC QUYẾT, không đưa vào payload (event ra webhook /
  audit); module kiểm lại bằng `unstable::approvals::decider`.
- **Tách nhiệm vụ:** `Manifest::conflicts([PermissionConflict…])`; role giữ cặp xung đột vẫn lưu, câu trả lời có
  `conflicts` để cảnh báo. Giới hạn: báo cáo trong rà soát quyền chưa làm.
- **`RecordLabels`:** nhãn hiển thị cho yêu cầu duyệt theo tên trường cấp đầu, xét theo quyền của người đọc, không lưu
  (đổi quyền hay nhãn là thấy ngay). Map `writeOnly` giữ khoá, che giá trị.
- **Từ chối yêu cầu duyệt: kiểm `reason` SAU mọi kiểm quyền** (trong `decide`), để người không được quyết nhận 403 / 404 như
  khi duyệt chứ không lộ rằng lý do thiếu.

### Không gọi nhà cung cấp AI
- **Không module `ai`, không trait mô hình** (`TextModel`, `Embedder`…), không sinh nội dung, dịch hay tìm theo ý nghĩa
  bằng mô hình; agent bên ngoài gọi VÀO bằng MCP + OpenAPI (chủ dự án, 09/12/2026).

## Xác thực, phân quyền, bảo mật

### Tài khoản và mật khẩu

- **Tài khoản ở module `auth`**, kernel không giữ người dùng (module khác đọc qua `autoxide_auth::api`). Tài khoản theo
  từng khách, không có bảng tài khoản toàn nền tảng (chủ dự án, 09/12/2026). Realm `staff` / `end_user` (người dùng cuối
  của khách, B2B2C): cùng email là hai tài khoản; end user không có permission.
- **Không đăng nhập bằng số điện thoại**, vì core không có bên gửi SMS; mọi tài khoản cần email (chủ dự án, 09/12/2026).
- **Số điện thoại đã xác minh là kênh liên lạc, không phải cửa vào.** `auth_user_phone` (một dòng mỗi tài khoản): chủ
  tài khoản nhận mã 6 số qua `SmsSender` của kernel (`context.later`, vì bộ nối SMS ở repo khác có thể đăng ký sau
  `auth`), mã lưu HMAC theo khách, sống 10 phút; hạn mức 5 mã/giờ/tài khoản, 5 mã/giờ/số, 10 lần thử/giờ (`Throttle`).
  Quản trị viên (`auth.users.manage` + phủ quyền, agent cần người duyệt) đặt thẳng số đã xác minh; khoá tài khoản bỏ
  số. Module khác đọc qua `autoxide_auth::api::VerifiedPhones`.
  Đổi / xoá số có thư bảo mật tới chủ; số chờ hết hạn do job dọn bỏ; `verified_by` ghi `sms` hay `administrator`.
  Vì: SMS OTP dễ bị chiếm (đổi SIM), nên không dùng để đăng nhập, đặt lại mật khẩu hay làm yếu tố thứ hai.
  Trần chung mỗi số toàn máy chủ (`AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`, mặc định 10/giờ) đếm ở khách nền tảng (lý do
  `auth.platform`): nhiều khách không nhân được SMS tới một số; sandbox (SMS giả lập) không đếm bậc này. Bậc sau từ
  chối thì hoàn bậc trước. Gửi SMS lỗi thì bỏ số chờ; `Validation` (tin chắc không đi) hoàn mọi bậc, lỗi khác chỉ hoàn
  bậc tài khoản (tin có thể đã đi và tính tiền); lỗi giữa lúc đếm và lúc gửi (database, tài khoản vừa xoá) hay bộ
  đếm một bậc lỗi thì hoàn mọi bậc đã đếm (chưa tin nào đi). Trần tổng mỗi khách (`AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT`, mặc định
  200/giờ, tới mọi số): nhiều tài khoản xin mã cho nhiều số không đẩy được hoá đơn SMS.
  Giới hạn (đánh đổi của trần chung, bỏ thì mất chính tác dụng chống SMS pumping): người dùng ở khách này làm số hết trần
  chung thì số đó bị chặn ở mọi khách tới hết giờ; bảng `auth_throttle` của khách nền tảng giữ HMAC số của mọi khách
  (~25 giờ, không vào xuất / xoá dữ liệu khách — không đọc ngược ra số); database của khách nền tảng hỏng thì không khách
  nào gửi được mã (cố ý đóng: mở khi lỗi là bỏ trần đúng lúc không đếm được); ở khách cho tự đăng ký, ~40 tài khoản
  giả dùng hết trần khách, người dùng thật của khách không xác minh được số tới hết giờ (đánh đổi để chặn hoá đơn SMS;
  nhà vận hành nâng trần nếu cần).
  Không có trần tổng toàn máy chủ (mọi khách, mọi số): tổng SMS tối đa ≈ số khách × trần khách mỗi giờ; kẻ gian rải
  yêu cầu qua nhiều khách cho tự đăng ký tài khoản thì hoá đơn lên tới mức đó. Vì: một trần chung thì một khách dùng
  hết là chặn xác minh số của mọi khách (chống hoá đơn thành cách đánh sập); chỉ nhà vận hành tạo khách
  (`kernel.tenants.manage`), sandbox chỉ giả lập SMS; trần chi tiêu thuộc bộ nối SMS.
  Căn cứ: NĐ 147/2024/NĐ-CP (ký 09/11/2024, hiệu lực 25/12/2024 theo Điều 83) buộc nhà cung cấp mạng xã hội xác thực
  tài khoản bằng số di động tại Việt Nam — nước ngoài xuyên biên giới ở Điều 23 khoản 3 điểm e, trong nước ở Điều 27
  khoản 3 điểm b (chỉ tài khoản đã xác thực mới đăng bài). Core không phải mạng xã hội: chỉ cung cấp số đã xác minh
  (`verified_by = sms`) cho sản phẩm như vậy dùng. NĐ 116/2026/NĐ-CP (hiệu lực 08/04/2026) sửa NĐ 147 nhưng không sửa
  hai điểm này. Do AI rà 17/12/2026: đọc bản gốc ký số của NĐ 147 trên datafiles.chinhphu.vn (trang 1, 31–33, 45,
  106); danh sách điều NĐ 116/2026 sửa đọc qua bản tóm tắt của luatvietnam.vn, chưa đọc được bản gốc.
- **Module hỏi "tài khoản đã xác thực số điện thoại chưa" qua `access::AccountVerification` của kernel, hạng ổn định**
  (22/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng). `auth` cài; trả `PhoneVerification` (chủ tự gõ mã
  hay quản trị viên đặt hộ; có phải số di động Việt Nam), không bao giờ trả số. `VerifiedPhones` (trả số, để gửi SMS)
  vẫn ở `api` của `auth`, không ổn định. `auth_user_phone` đã đủ dữ liệu, không thêm bảng.
  Vì: trait riêng chứ không `Principal::phone_verified()`, để request không cần câu trả lời thì không tốn câu đọc, và
  câu trả lời luôn là bản vừa commit (`read_latest`), không phải bản chụp lúc xác thực. Hỏi ở khách khác khách của tài
  khoản thì ra "chưa" (làm việc nhờ uỷ quyền / hỗ trợ không mang xác thực theo).
  Kèm theo: chủ tài khoản tự xác thực được chính số quản trị viên đã đặt hộ; quản trị viên lưu lại đúng số chủ đã tự
  xác thực thì giữ nguyên bằng chứng (không hạ thành `administrator`).
  Số di động Việt Nam = `+84` + 9 chữ số, đầu 3 / 5 / 7 / 8 / 9 (`PhoneNumber::is_vietnam_mobile`, chỗ duy nhất). Do AI
  rà 22/12/2026: theo đầu số đang dùng, chưa đọc được bản gốc quy hoạch kho số (TT 22/2014/TT-BTTTT; TT
  34/2026/TT-BKHCN đặt trình tự duyệt quy hoạch mới). Đầu số lạ bị coi là không phải di động; có quy hoạch mới thì sửa.
  Căn cứ: NĐ 147/2024/NĐ-CP (hiệu lực 25/12/2024) Điều 23 khoản 3 điểm e, Điều 27 khoản 3 điểm b: xác thực bằng số di
  động tại Việt Nam, chỉ tài khoản đã xác thực được viết bài, bình luận, livestream, chia sẻ. Do AI rà 22/12/2026: đọc
  bản gốc ký số (trang 33, 45); chưa thấy nghị định thay thế, bản sửa đổi mới ở mức dự thảo (hồ sơ thẩm định
  28/08/2026, theo báo chí).
  Giới hạn: số điện thoại KHÔNG phải mọi điều luật đòi. Người không có số di động Việt Nam xác thực bằng số định danh
  cá nhân, và livestream bán hàng bắt buộc số định danh (cùng hai điều trên); tài khoản còn phải liên kết định danh
  điện tử (mục dưới).
- **Chỗ cắm xác thực danh tính: core chỉ nhớ "đã xác thực, bằng cách nào", không nhớ người đó là ai** (22/12/2026, do AI
  chọn, theo việc chủ dự án giao; trung lập phương thức theo điều phối). Kernel, hạng ổn định: đọc qua
  `AccountVerification::identities`, ghi qua `IdentityRecorder` (module nối nhà cung cấp ở repo riêng gọi). `auth` cài,
  bảng `auth_identity_verification`: phương thức, chủ tự làm hay ghi hộ, tên nhà cung cấp, lúc xác thực, HMAC của mã
  tham chiếu. Không có chỗ cho số định danh, họ tên, ngày sinh; tên nhà cung cấp / phương thức sai dạng bị từ chối
  (chặn lỗi hay gặp như truyền nhầm số định danh, không chặn được mọi thứ).
  Phương thức (`IdentityMethod`): tài khoản định danh điện tử mức 1 / mức 2 / không mức, chip căn cước + khuôn mặt, chữ
  ký số, nhân viên đối chiếu giấy tờ, `Other(tên)` do module đặt (không bao giờ đọc thành phương thức có sẵn). Core
  không quyết phương thức nào đủ: module hỏi `used_any_of(&[…])`; luật mỗi lĩnh vực nhận một kiểu.
  Có sẵn một phương thức, không cần bên thứ ba (chủ dự án, 22/12/2026, qua điều phối): nhân viên có
  `auth.identity_verifications.verify` ghi "đã đối chiếu giấy tờ" (`in_person`), lưu loại giấy tờ, thời điểm, người ghi;
  không số giấy tờ, không ảnh. Chỉ trong phiên đăng nhập và tài khoản của chính khách (key, agent, người vào bằng uỷ quyền
  hay hỗ trợ thì không), không cho chính mình hay tài khoản cùng email; đòi xác nhận lại gần đây (step-up: máy
  ở quầy bỏ mở phiên thì không ghi được); ghi `by_owner: false`. Xoá tài khoản nhân viên thì
  bỏ ID của họ. VNeID, chip căn cước, chữ ký số chỉ là phương thức trong chỗ cắm.
  Vì: hợp đồng ghi tách khỏi hợp đồng đọc để module chỉ hỏi không cầm được quyền ghi. Mỗi phương thức một lần xác thực
  hiện tại (nhân viên ghi giấy tờ không xoá mất liên kết VNeID); lịch sử ở audit. Khoá chính ghép (khách, tài khoản,
  phương thức), không `id` riêng: trùng khoá chính thì gộp khách bỏ qua dòng, trùng unique khác thì chặn cả lượt gộp. Mã
  tham chiếu băm gắn với tài khoản: đối soát được với nhà cung cấp mà bảng bị lộ thì không nối được hai tài khoản của một
  người. Khoá tài khoản vì nghi bị chiếm thì gỡ luôn (danh tính có thể là của kẻ chiếm); tách / gộp khách thì đi theo tài
  khoản. Không bao giờ dùng để đăng nhập, khôi phục hay làm yếu tố thứ hai. Permission riêng
  `auth.identity_verifications.read` / `.manage` / `.verify`, cho cả nhân sự và người dùng cuối.
  Lượt xác thực gắn với phiên bắt đầu nó (`IdentityConfirmation`), kiểm lại dưới khoá dòng tài khoản lúc ghi. Vì: kẻ chiếm
  phiên bắt đầu, chủ khoá tài khoản, rồi nhà cung cấp mới trả lời — không gắn thì danh tính kẻ chiếm dính vào tài khoản.
  Luật nào nhận phương thức nào (do AI rà 22/12/2026):
  - NĐ 69/2024 Điều 40 khoản 9: chỉ tài khoản định danh điện tử, không nêu mức, không nêu cách thay thế.
  - NĐ 147/2024 Điều 23 khoản 3 điểm e, Điều 27 khoản 3 điểm b: số di động Việt Nam; chỉ khi người dùng xác nhận không có
    thì số định danh cá nhân theo pháp luật về định danh và xác thực điện tử; livestream có mục đích thương mại luôn phải
    số định danh cá nhân.
  - Luật Thương mại điện tử 122/2025/QH15 (hiệu lực 01/07/2026) Điều 17 khoản 1 điểm c (người bán), Điều 22 khoản 4
    (livestream bán hàng), Điều 25 khoản 1 điểm a (tiếp thị liên kết): xác thực điện tử theo pháp luật về định danh và xác
    thực điện tử; người nước ngoài thì qua giấy tờ hợp pháp. NĐ 248/2026/NĐ-CP Điều 18 khoản 1 (chỉ nói về người bán):
    trong nước đối chiếu họ tên, ngày sinh, số định danh; nước ngoài hộ chiếu còn hạn ít nhất 6 tháng. Nghĩa vụ với người bán và người livestream
    từ 01/01/2027 (Điều 52 khoản 2).
  - Không văn bản nào ở trên nhận chữ ký số, hay nhân viên đối chiếu giấy tờ của người trong nước, là đủ. Coi chip căn
    cước qua dịch vụ xác thực là "xác thực điện tử" của Luật Thương mại điện tử là cách AI hiểu, chưa có hướng dẫn nào nói
    rõ. NĐ 69/2024 Điều 40 khoản 9 với người bán đã áp dụng từ 28/09/2026, sớm hơn NĐ 248: theo mốc sớm hơn.
  Căn cứ (do AI rà 22/12/2026; đọc bản gốc ký số trên datafiles.chinhphu.vn bằng OCR vì là bản scan —
  `vbpq/2026/8/320_2026_nd-cp_13082026-signed.signed.pdf`, `vbpq/2024/6/69-cp.signed.pdf`,
  `vbpq/2024/11/147-nd.signed.pdf`, `vbpq/2026/7/248-ndcp.signed.pdf`, `vbpq/2026/01/356-nd.signed.pdf`; Luật
  91/2025/QH15 bản Công báo số 971+972; Luật 122/2025/QH15 bản Công báo số 41 ngày 22/01/2026):
  - NĐ 320/2026/NĐ-CP (ký 13/08/2026, hiệu lực 28/09/2026) Điều 19 thêm khoản 9 Điều 40 NĐ 69/2024/NĐ-CP: tài khoản giao
    dịch điện tử phải liên kết, xác thực với tài khoản định danh điện tử. KHÔNG chỉ mạng xã hội: cả giáo dục, chứng
    khoán, viễn thông, ngân hàng, thương mại điện tử (người bán, livestream bán hàng, tiếp thị liên kết), hoá đơn điện
    tử, vận tải, du lịch, dược, khám chữa bệnh. Không nêu mức. Tài khoản cũ: trước 31/12/2026, ngân hàng trước
    30/06/2027 (Điều 20 khoản 3).
  - NĐ 69/2024 Điều 7 (sửa bởi NĐ 320 Điều 3): công dân có mức 1, mức 2; người nước ngoài và tổ chức không phân mức
    (vì vậy có `ElectronicId`). Khác với bốn mức độ xác thực ở Điều 20 (số yếu tố của một lần xác thực).
  - NĐ 69/2024 Điều 19 khoản 3, Điều 22, 23, Điều 18 khoản 5 (sửa bởi NĐ 320 Điều 10): tư nhân phải qua tổ chức cung cấp
    dịch vụ xác thực điện tử (đơn vị sự nghiệp công lập, doanh nghiệp trong Công an nhân dân, có giấy xác nhận), và chủ
    thể đồng ý từng lần. Vì vậy core không nối thẳng.
  - NĐ 69/2024 Điều 19 khoản 4, Điều 18 khoản 7 (sửa): không chia sẻ kết quả cho bên khác, trừ khi chủ thể yêu cầu hay
    luật khác cho phép; kết quả không làm yếu tố xác thực trong giao dịch khác. Event vì vậy khai `personal`.
  - Tách / gộp khách: Luật 91/2025/QH15 Điều 17 khoản 1 điểm c cho chuyển giao để tiếp tục xử lý khi chia, tách, sáp nhập.
  - NĐ 356/2025/NĐ-CP Điều 3 khoản 7: số định danh cá nhân là dữ liệu cá nhân CƠ BẢN; nhạy cảm (Điều 4 khoản 1 điểm i) là
    tên đăng nhập, mật khẩu tài khoản định danh điện tử và ảnh thẻ căn cước.
  - NĐ 69/2024 và NĐ 320/2026 không buộc nền tảng giữ số định danh làm bằng chứng đã liên kết. Nghĩa vụ lưu ở luật khác
    (NĐ 147/2024 Điều 23 khoản 3 điểm đ, Điều 27 khoản 3 điểm a: mạng xã hội lưu họ tên, ngày sinh, số di động hay số định
    danh lúc đăng ký; thông tin người bán ở thương mại điện tử) là việc của module sản phẩm, core không làm.
  Giới hạn: hai nhân viên ghi cho nhau, hay một nhân viên ghi cho tài khoản thứ hai của mình bằng email khác, kỹ thuật
  không chặn được: ít người giữ permission, xem audit. Tách khách thì ID nhân viên đã ghi mà ở lại khách nguồn không sang
  khách mới (`split_access::forget_strangers`), cả người đã duyệt API key và người mời; lời mời còn chờ thì giữ người mời (rỗng nghĩa là người vận hành mời, không
  ai kiểm quyền người mời lúc chấp nhận). Người đã cấu hình nhà cung cấp đăng nhập thì còn sang (chỉ UUID, xoá nhân viên ở khách nguồn không dọn được bản đó). Core tin module ghi (chữ ký của nhà cung cấp, gắn câu trả lời với đúng tài khoản, không phát lại câu trả lời
  cũ là việc của module đó). Sau tách / gộp, hay khi khoá gốc cũ bị bỏ, mã tham chiếu không đối soát được nữa. Lịch sử
  khai thác phải cung cấp cho cơ quan quản lý (Điều 18 khoản 6, sửa) do người vận hành thoả thuận với nhà cung cấp.
- **Email trong core** (chủ dự án): SMTP qua job queue, đặt lại mật khẩu, xác minh email. Xác minh email không chặn
  đăng nhập.
- **Tài khoản do người vận hành tạo chưa xác minh email** (chủ dự án, 16/12/2026): `autoxide user create` và admin đầu
  tiên lúc khởi động có `email_verified_at` rỗng; chủ tài khoản tự xác minh mới nhận email thông báo. Vì: email gõ tay
  có thể sai, mà xác minh chỉ một lần.
- **Một luật email cho cả repo:** `autoxide_kernel::unstable::email` (cả `#[validate(email)]`). Mỗi nhãn (phần giữa
  dấu `.` trước `@`, nhãn tên miền dạng Unicode) một hệ chữ theo UTS #39 "Highly Restrictive" (`Script_Extensions` của
  `icu_properties`; Latin + Nhật / Hàn / Trung được), lỗi ô `email_mixed_scripts`. Chọn "Highly" thay "Moderately
  Restrictive": mức Moderately còn nhận Latin + một hệ chữ khác (Ả Rập, Thái…) trong một nhãn — vẫn giả mạo được, mà địa
  chỉ thật hầu như không trộn như vậy. Phần trước `@` có chữ ngoài ASCII phải giữ nguyên qua NFKC (như tên miền qua
  IDNA): chữ toán học / fullwidth / kiểu ký hiệu (`𝐚`, `ｐ`, `ℓ`) thuộc nhóm "chung mọi hệ chữ" nên phép kiểm hệ chữ
  không bắt được.
  Nhãn trọn một hệ chữ mà mọi chữ trông như chữ Latin hay chữ số (`аре` toàn Cyrillic, như `ape`; "whole-script
  confusable" của UTS #39) bị từ chối, lỗi ô `email_confusable`: bảng nhỏ tự viết (chữ Cyrillic / Greek / Armenian cả
  hai dạng hoa thường mà `confusables.txt` bản 18.0.0 — bản Unicode của dữ liệu `icu_properties` — đổi ra chỉ chữ / số
  ASCII; không thêm thư viện), áp cho cả phần trước `@` và nhãn tên miền, kiểm cả dạng gốc lẫn dạng chữ thường (`КОТ`
  chỉ giống Latin khi viết hoa; chỗ gọi có thể dùng tiếp dạng gốc). Ký tự ASCII không phải chữ (số, `-`, `!`…) không
  làm nhãn bớt giống. Đuôi tên miền thuộc chính hệ chữ đó thì bỏ qua, như cách trình duyệt hiển thị IDN: nhãn tên miền
  dưới đuôi viết bằng hệ chữ ấy có thật trong root zone của IANA (`.рф`, `.бг`, `.ελ`, `.հայ`, `.онлайн`, `.орг`… —
  danh sách tĩnh `ROOT_ZONE` trong `values/email/confusable.rs`, ghi nguồn và ngày tra, thiếu một đuôi chỉ làm luật
  chặt hơn) hoặc mã nước ASCII của nước dùng nó (`.ru`, `.bg`, `.gr`,
  `.am`…); phần trước `@` chỉ dưới đuôi viết bằng hệ chữ ấy (nhà đăng ký `.ru` không quản tên hộp thư). Đuôi không
  trong danh sách (`.со` như `.co`, `.сом` như `.com` — ai cũng viết được vào địa chỉ) không miễn gì, và đuôi giả chữ
  Latin bị bắt như một nhãn. Module dùng cùng một hàm (`email::checked` cho ô nhập, `email::accepts` cho chỗ khác, như
  `#[validate(email)]`) nên lỗi ô nói đúng phải sửa gì (`email`, `email_mixed_scripts`, `email_confusable`).
  Giới hạn: từ thật chỉ gồm các chữ đó bị chặn dưới đuôi khác — không hiếm với Armenian (17 chữ trong bảng, vd `հաց`) và
  Cyrillic (`шах`, `ухо`, `сор`), ít hơn với Greek (`ς` cuối từ không trong bảng); nhãn có một chữ không trông như Latin
  (`иван`) vẫn qua. Chấp nhận vì hộp thư có phần trước `@` ngoài ASCII (EAI) hiếm, tên miền hệ chữ đó thường nằm dưới đuôi
  của nước dùng nó, và lỗi nói rõ phải sửa gì.
- **Mật khẩu:** Argon2id (`argon2`, tham số OWASP); luật NIST SP 800-63B-4 — 15–128 code point, không luật ghép ký tự,
  không bắt đổi định kỳ, chặn danh sách phổ biến / đã lộ nhúng binary, kiểm offline (SecLists xato 10M, MIT, ghi ở
  `THIRD-PARTY-LICENSES`). Đổi `MIN_LENGTH` thì dựng lại danh sách theo cách ghi đầu `breached.rs`.
- **Tạo tài khoản:** quản trị viên tạo; tự đăng ký là tuỳ chọn, mặc định tắt (chủ dự án) — máy chủ
  `AUTOXIDE_AUTH_SELF_REGISTRATION`, khách `auth.staff_registration`; tài khoản tự đăng ký không có role.
- **Không đặt được mật khẩu chỉ bằng access token:** tự đổi cần mật khẩu hiện tại, quên thì đặt lại qua thư; quản trị viên
  chỉ đặt mật khẩu ĐẦU cho tài khoản chưa có.
- **Không lộ email đã đăng ký:** email lạ và mật khẩu sai cùng lỗi, sau cùng một lần Argon2; `auth.user_disabled` chỉ báo
  khi mật khẩu đúng; đặt lại mật khẩu / link đăng nhập chỉ xếp job, trả lời như nhau; đăng ký luôn 202 như nhau và hash
  mật khẩu ở cả hai nhánh.
- **Khoá thay vì xoá; xoá là xoá hẳn:** module khác nhận `auth.user_deleted` (chỉ id) và tự xoá phần mình; audit bỏ
  before / after / details của người đó.
- **Không mất quản trị viên cuối cùng** (`auth.last_admin`); đếm dưới khoá role toàn quyền để hai lệnh đồng thời không cùng
  lọt. Module `auth` có MỘT thứ tự khoá dòng (tránh deadlock Postgres), ghi ở `lock_admin_roles` (`role/service/admins.rs`).
- **Ghi mật khẩu (mọi đường) kết thúc mọi cửa mở bằng mật khẩu cũ** trong cùng transaction: phiên khác, mọi grant OAuth /
  MCP, mọi thứ đang chờ (`user::revoke_pending_in`: token đặt lại / link đăng nhập / xác nhận lại / xác minh email, lượt
  chờ MFA, nghi thức passkey, mã đồng ý "xem như"); đặt lại qua mail gỡ thêm passkey, API key, liên kết OIDC. Khoá tài
  khoản cũng gọi `revoke_pending_in`.
  Vì: grant cấp bằng mật khẩu cũ không được sống sau khi chủ đổi mật khẩu vì nghi lộ.
- **Đổi và đặt lại mật khẩu không đè nhau:** tự đổi chỉ ghi khi hash đang lưu vẫn là hash vừa kiểm (`write_password_if`,
  so trong câu `UPDATE`); đặt lại tiêu token trong CÙNG transaction ghi mật khẩu. Chạy song song thì đúng một bên thắng.
- **Đường chỉ cần hộp thư không gỡ yếu tố thứ hai:** đặt lại mật khẩu, báo "không phải tôi" sau đổi email, link đăng nhập
  giữ TOTP, và giữ passkey khi nó là yếu tố thứ hai duy nhất của role đòi MFA (`role::passkey_required_on`).
  Vì: gỡ thì người giữ hộp thư (kẻ chiếm, hay người giữ hộp thư cũ) vào thẳng không cần mã — đường vượt MFA.
  Giới hạn (giữ có chủ ý): TOTP của kẻ chiếm còn lại thì chủ nhờ quản trị viên tắt MFA; passkey của kẻ chiếm (trên tài
  khoản giữ role đòi MFA) còn lại và kẻ chiếm VẪN đăng nhập được, tới khi chủ đăng nhập bằng passkey của mình rồi gỡ, hay
  nhờ quản trị viên gỡ (`auth.passkeys.manage`, `autoxide user reset-mfa`). Vì: hộp thư không phải yếu tố thứ hai —
  đường chỉ cần hộp thư mà gỡ được TOTP / passkey thì kẻ chiếm hộp thư vào thẳng tài khoản đòi MFA; máy chủ không phân
  biệt được passkey nào của chủ, passkey nào của kẻ chiếm (gỡ "yếu tố thêm trong N ngày" cũng cho người giữ hộp thư
  vượt MFA mới bật). Gỡ chọn lọc cần chứng minh bằng chính yếu tố thứ hai hay quyền quản trị.
- **Đổi email báo địa chỉ cũ** kèm link "không phải tôi" 7 ngày: báo thì email về địa chỉ cũ, khoá mọi cửa vào (trừ yếu tố
  thứ hai), gửi mail đặt lại tới đó. Vì: kẻ biết mật khẩu đổi email thì chủ mất cả đường đặt lại.
- **Chống chiếm trước (pre-hijacking):** lần xác minh email đầu của MỌI tài khoản mà không kèm phiên còn sống của chính
  nó → chủ hộp thư nhận tài khoản (`pending_registration::claim_unverified_in`: gỡ mọi cửa vào đặt trước, gửi link đặt mật
  khẩu); link đăng nhập cũng vậy, và đặt lại mật khẩu với tài khoản tự đăng ký. Xác nhận email mới cần đăng nhập. Áp cho cả tài khoản quản trị viên
  tạo và tài khoản sang khi gộp khách (23/12/2026, do AI chọn). Vì: người tạo tài khoản biết mật khẩu mà chủ hộp thư
  không đặt, và email đã xác minh là điều kiện để nhà cung cấp đăng nhập tự liên kết. Một luật cho mọi tài khoản thì
  không cần cột đánh dấu nguồn gốc. Giá: mở link khi chưa đăng nhập thì đặt lại mật khẩu qua thư, và mất cả API key, client
  OAuth, token SCIM người đó tạo, vai người cấu hình nhà cung cấp, số điện thoại, xác thực danh tính, quyền tạm — nên thư
  xác minh khuyên mở link khi đang đăng nhập. Đặt lại mật khẩu của tài khoản không tự đăng ký giữ như cũ.
  Yếu tố thứ hai: của tài khoản tự đăng ký thì gỡ hết; của tài khoản khác thì giữ TOTP, và passkey là yếu tố thứ hai duy
  nhất của role đòi MFA thì từ chối, đòi đăng nhập (`auth.verification_sign_in_required`) — cùng lý do với mục trên. Cũng
  từ chối khi khách bật `auth.sso_only` mà tài khoản đang liên kết, hay là người cấu hình, một nhà cung cấp đang bật: gỡ thì không còn đường vào. Giới
  hạn: TOTP giữ lại không phải của chủ thì nhờ quản trị viên tắt MFA.
  Tài khoản tự đăng ký mang dấu `auth_pending_registration`: chưa xác minh thì không bật TOTP / passkey / liên kết OIDC;
  đăng ký bỏ dở bị xoá sau `AUTOXIDE_AUTH_UNVERIFIED_SIGNUP_DAYS` (mặc định 7) nếu chưa xác minh, chưa đăng nhập, không
  role. Tài khoản do quản trị viên / người vận hành (CLI) tạo vẫn bật được TOTP / passkey khi chưa xác minh email. Vì:
  email do người có quyền chọn. Chặn ở đây thì quản trị viên đầu tiên (email chưa xác minh, role `admin` đòi MFA, có thể chưa có
  SMTP) không bật được MFA nên không dùng được permission nào — khoá chết bản cài mới.
- **Cấp credential kiểm lại điều vừa chứng minh dưới khoá dòng người dùng** trong transaction cấp (`session/service/
  proof.rs`, `lock_grant`); cửa vào bền (duyệt client OAuth / MCP, tạo / duyệt API key, tự liên kết nhà cung cấp đăng
  nhập) còn kiểm phiên của access token còn sống; duyệt client OAuth đòi step-up với mọi client.
  Vì: đổi mật khẩu / đăng xuất / khoá xen giữa thì không cấp được gì.
  Giới hạn (giữ có chủ ý): duyệt API key của người vào từ khách khác (nhân sự nền tảng, uỷ quyền) chỉ dựa lần kiểm phiên
  lúc xác thực request (phiên ở khách nhà, `read_latest`), không kiểm lại dưới khoá trong transaction ghi; các cửa vào
  bền khác (OAuth, SCIM, lời mời) đã từ chối họ. Vì: phiên nằm ở khách nhà, transaction duyệt ở khách được vào; kiểm dưới
  khoá phải giữ hai transaction ghi cùng lúc — trên SQLite mặc định (hai khách chung một file) là hai writer trên cùng
  database: lệnh thứ hai chờ `busy_timeout` rồi lỗi. Khoảng hở chỉ là vài ms giữa lúc xác thực request và lúc commit.
- **Credential tự mang khách** (token SCIM, link token, state OIDC) qua `TenantDirectory::ensure_writable` trước khi ghi. Token
  SCIM và lời mời dùng quyền của người tạo / người mời LÚC DÙNG (mất quyền hay bị khoá → từ chối).
- **Khách chỉ đọc vẫn cho đăng nhập** theo mọi đường (kể cả ghi sổ của credential: phiên, `last_used_at`…), xác nhận
  email, đặt lại mật khẩu, báo "không phải tôi"; chặn việc đổi dữ liệu khách (tạo / nhận tài khoản, liên kết OIDC, nhận lời mời, SCIM).
  Vì: chặn đăng nhập thì người dùng không đọc hay xuất được dữ liệu — đúng điều chế độ chỉ đọc phải giữ.
- **Tự đổi quyền của chính mình** (kích hoạt role, nhận uỷ quyền, tự gán role) kiểm quyền LÂU DÀI trong transaction ghi:
  quyền tạm không dùng để tự nâng lên quyền lâu dài.
- **Chính sách đăng nhập theo khách** (`TenantPolicy`) chỉ siết hơn máy chủ; đọc lỗi thì thao tác lỗi.
- **Phiên lưu `country`** từ header proxy tin cậy; không lưu IP, không GeoIP.
- **CLI** chạy với quyền người vận hành, không nhận mật khẩu qua tham số, từ chối chạy khi còn migration chưa áp.
- **Tài khoản tự đăng ký chưa xác minh email không tạo được thông tin truy cập lâu dài:** API key (tạo, xoay), key tài khoản
  dịch vụ, duyệt client OAuth / MCP, TOTP, passkey, liên kết OIDC, token SCIM → 403 `auth.email_verification_required`.
  Kiểm sớm bằng `read_latest` TRƯỚC bước xác nhận lại (không tiêu reauth token, không mở nghi thức passkey); lần kiểm trong
  transaction ghi giữ làm lớp phòng thủ (trạng thái chờ chỉ đi một chiều). Chặn đua với việc chủ hộp thư nhận lại tài khoản:
  khoá dòng người tạo (`lock_grant`) rồi mới xét phiên khi ghi, cùng thứ tự khoá với đổi mật khẩu / khoá tài khoản; nhận lại
  chen giữa đã kết thúc phiên thì không tạo gì, đến sau thì chờ rồi thu hồi cả thứ vừa tạo.
- **Token SCIM cần xác thực gần đây** (`step_up_required` nếu không): nó là quyền bền làm thay người tạo như API key.
- **Token SCIM có hạn và dải IP như API key:** `expires_in_days` 1–365 (mặc định 365), `allowed_ips` tuỳ chọn (≤ 50 dải,
  cùng luật đọc với API key); quá hạn hay gọi từ ngoài dải → 401 SCIM như token lạ, log nêu lý do. Token có trước
  (`m0013_scim_token_limits`) được hạn 365 ngày tính từ lúc tạo, nhưng không sớm hơn 30 ngày sau lúc nâng cấp; dòng
  không có hạn coi như đã hết hạn; token hết hạn không tính vào trần 5 token. Vì: token lộ ra
  (cấu hình IdP, log) không được sống mãi hay dùng được từ bất kỳ đâu.

### Token và phiên

- **Access token: JWT HS256 tự viết**, chỉ nhận `alg = HS256`, sống ngắn (15 phút).
  Vì: `jsonwebtoken` kéo RSA / đường cong elliptic có lỗ hổng chưa vá; khoá cứng thuật toán loại lỗi `alg: none`.
- **Khoá ký access token** mặc định dẫn từ khoá gốc của kernel (`SecretKey::derive("auth.access_token")`, như mọi khoá
  của module); `AUTOXIDE_AUTH_TOKEN_SECRET` là tuỳ chọn, chỉ để xoay khoá token riêng. Vì: khoá ngẫu nhiên lúc khởi
  động làm nhiều máy sau load balancer từ chối token của nhau (401 ngẫu nhiên) và mọi token chết khi khởi động lại;
  khoá gốc đã bắt buộc khi `https://` / nhiều khách, không thì kernel giữ nó trong database, nên chung mọi tiến trình.
  Xoay: `AUTOXIDE_SECRET_KEY_PREVIOUS` (khoá dẫn), hay `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS` (khoá cấu hình).
- **Khoá ký theo khách**, dẫn xuất từ khoá ký ở trên cho mọi khách, kể cả khách mặc định (khoá ký không ký trực tiếp):
  đổi `tid` thì chữ ký không khớp. Xoay khoá qua `…_PREVIOUS` (một vòng sống access token); khoá bị lộ thì không đưa vào.
- **Quyền không nằm trong token:** mỗi request nạp người dùng + role + permission + "phiên còn sống" bằng MỘT câu, nên đổi
  role / khoá / đăng xuất có hiệu lực ở request kế. `GET /me` tổng 3 câu (chủ dự án). Cache quyền chỉ khi đo thấy đáng.
- **Đường xác thực đọc `read_latest()`**, không `read()`: phiên, API key, token OAuth / SCIM, uỷ quyền, lần cấp hỗ trợ,
  mật khẩu hiện tại. Vì: thu hồi phải có hiệu lực ngay cả khi bản sao đọc trễ; cùng số câu, chỉ khác kết nối.
  Giới hạn (giữ có chủ ý): đường xác thực không giảm tải được sang bản sao đọc. Vì: bản sao trễ thì phiên / API key vừa
  thu hồi còn dùng được tới hết độ trễ (giây tới phút khi bản sao tụt), trong khi chuẩn thu hồi (OWASP ASVS V7) đòi hiệu
  lực ngay; chi phí đúng MỘT câu mỗi request trên primary, mọi đọc dữ liệu khác vẫn sang bản sao.
- **Refresh token xoay vòng theo họ (họ = phiên):** gửi lại token đã dùng → thu hồi cả họ, không thời gian ân hạn.
- **Phiên có hạn tuyệt đối** tính từ lần đăng nhập mở họ (`session_started_at`): `AUTOXIDE_AUTH_SESSION_MAX_DAYS`, mặc
  định 30; khách chỉ siết được (`auth.session_max_days`), như `auth.session_idle_minutes` (theo phút; đổi tên từ `auth.session_days`, giá trị đã lưu chuyển × 1440 qua `OrgSetting::renamed_from`). Refresh token mới, access token cấp
  kèm (cả lúc xác nhận lại) không hết hạn sau mốc; refresh hay xác nhận lại quá mốc → 401 `auth.session_expired` và thu
  hồi cả họ, ghi event `auth.session_expired`. "Phiên còn sống" (mỗi request, kể cả phiên "xem như" của người xem) đòi
  token cuối của họ chưa hết hạn VÀ còn trong hạn HIỆN TẠI của khách: tạo trong `auth.session_idle_minutes`, phiên mở
  trong `auth.session_max_days` (đọc qua cache cài đặt, trúng cache thì không thêm câu nào; thêm điều kiện vào chính câu
  "phiên còn sống"). Khách siết giữa chừng thì access token cấp trước, phiên "xem như" / hỗ trợ dừng ở request kế (máy
  chủ khác thấy cài đặt mới sau tối đa một chu kỳ cache khách); họ bị thu hồi ở lần refresh / xác nhận lại kế. Dòng
  cũ thiếu `session_started_at` tính từ `created_at` của chính dòng đó rồi ghi mốc ấy vào token mới (phiên cũ sống tối
  đa thêm một hạn). Hạn mỗi refresh token (`AUTOXIDE_AUTH_SESSION_IDLE_MINUTES`, theo phút để đặt được ~1 giờ cho AAL2; biến cũ theo ngày còn đặt thì từ chối khởi động) vẫn là hạn không hoạt động.
  Vì: NIST SP 800-63B-4 §2.1.3 (AAL1) — phải có hạn xác thực lại tổng thể, nên không quá 30 ngày; AAL2 là 24 giờ
  (đặt 1), §2.2.3 (do AI rà 11/12/2026, nguồn: pages.nist.gov/800-63-4/sp800-63b.html). Không thì phiên refresh đều
  sống mãi.
  Grant OAuth là loại khác (người dùng duyệt riêng một client, tối đa `AUTOXIDE_AUTH_OAUTH_GRANT_DAYS`): refresh token
  của nó vốn hết hạn đúng `expires_at` cố định của grant, token-exchange không quá grant cha; không theo hạn phiên đăng
  nhập. Refresh đọc `auth.session_idle_minutes`, `auth.session_max_days` qua cache cài đặt của kernel (đọc song song;
  trúng cache thì không thêm câu nào).
- **Token một lần dùng chung `OneTimeTokens`** (kernel; chỉ lưu SHA-256, tiêu bằng `UPDATE` có điều kiện); token trong link
  mail mang khách (`tenancy::link_token`).

### MFA, passkey, xác nhận lại

- **TOTP bằng `totp-rs`**, mỗi mã dùng một lần, secret mã hoá bằng `Sealer`; core không vẽ QR.
- **Trần lần sai lớp thứ hai theo tài khoản** (`mfa/guard.rs`, cột `failed_attempts` / `locked_until` của `auth_totp`):
  mọi đường kiểm mã (đăng nhập, xác nhận lại, tắt TOTP, sinh lại recovery code) chung một bộ đếm, đếm trước khi kiểm dưới
  khoá dòng; 5 lần sai liền thì ngừng kiểm 5 phút, mỗi lần sai sau gấp đôi tới 24 giờ (429 `auth.mfa_locked`, event
  `auth.mfa_locked` mỗi lần khoá); đúng thì về 0; quản trị viên xoá MFA thì hết khoá.
  Vì: giới hạn theo cửa sổ / theo lượt đăng nhập bị lách bằng lượt mới hay xen kẽ đường.
  Đang khoá vẫn nhận recovery code ở đường cho phép nó (bước hai của đăng nhập, xác nhận lại bằng mã, tắt TOTP): không đếm, đúng
  thì về 0, sai thì vẫn 429 `auth.mfa_locked` (không lộ đúng / sai). Vì: mỗi mã 80 bit ngẫu nhiên nên trần lần sai
  không cần cho nó, và người chỉ biết mật khẩu không khoá được chủ khỏi chính tài khoản. Ô mã TOTP vẫn khoá được tới 24
  giờ: chủ vào bằng recovery code hay passkey (passkey không qua bộ đếm này); đặt lại mật khẩu không gỡ khoá (không thì
  hộp thư mở thêm lượt đoán). Chủ tài khoản nhận thư cảnh báo (tối đa một thư mỗi giờ, mục dưới).
- **Thư cảnh báo bảo mật tới chủ tài khoản** (`security_mail.rs`) khi bật / tắt TOTP (quản trị viên tắt: thư riêng),
  thay mã dự phòng, dùng một mã dự phòng (đăng nhập hay xác nhận; thư nêu số mã còn lại), thêm passkey, tạo API key
  (key của tài khoản dịch vụ: thư tới người tạo), liên kết OIDC (trừ lúc tự đăng ký bằng chính nhà cung cấp đó), dùng
  lại refresh token, gửi lại refresh token của phiên đã kết thúc, duyệt client OAuth / MCP (quyền bền tới 90 ngày mà kẻ
  chiếm phiên tự duyệt được), khoá mã MFA (`auth.mfa_locked`), khoá đăng nhập vì sai mật khẩu (`auth.login_throttled`),
  tạo token SCIM (thư tới người tạo: token làm việc bằng quyền của họ), đăng nhập từ quốc gia chưa phiên nào còn lưu
  từng có (`auth.new_country_sign_in`, ghi khi proxy tin cậy báo quốc gia; lần đầu, hay chưa phiên nào có quốc gia, thì
  không). Khoá MFA, khoá đăng nhập, quốc gia mới: tối đa một thư mỗi loại mỗi người mỗi giờ (người khác kích hoạt lặp
  lại được). Không báo "thiết bị mới": `User-Agent` do client tự khai, kẻ gian giả được, còn thư chèn chữ đó thì thành
  kênh lừa đảo. Đổi mật khẩu có thư của `notifications`, đổi email
  báo địa chỉ cũ (mục trên). `auth` nghe chính event của nó: event ghi cùng transaction với thay đổi nên rollback thì
  không có thư; thư gửi sau commit, gửi lỗi thì bộ phát thử lại, thao tác chính không bị chặn. Chống trùng bằng
  `dedupe_key` theo ID event; dùng lại refresh token tối đa một thư mỗi người mỗi giờ (mở nhiều phiên rồi phát lại
  từng phiên không làm ngập hộp thư); token của phiên đã kết thúc một khoá riêng, cùng nhịp. Giờ tính từ thư gần nhất,
  không theo khung giờ đồng hồ (hai event vài giây hai bên mốc xx:00 từng ra hai thư): `Throttle::take` của kernel trên
  `auth_throttle`, một câu "thêm hay cộng" nên event giao đồng thời chỉ một lượt nhận suất; gửi lỗi thì `clear` để lần
  giao lại gửi được. Giới hạn (giữ có chủ ý): tiến trình chết giữa lúc lấy suất và lúc gửi thì lần giao lại không có
  suất, thư đó mất (tối đa một giờ không có thư loại đó cho người đó; event vẫn trong audit). Vì: khoảng hở là một lượt
  khứ hồi database (~1 ms) giữa hai commit; đóng hẳn cần `Mailer::send_in` cùng `Throttle::take`
  trên một transaction — `Throttle` chưa có, không thêm cho một ca hiếm. Thư không mang token,
  mã, API key (cả `prefix`). Chữ tự đặt (tên passkey / key /
  tài khoản dịch vụ) viết một dòng, trong ngoặc kép, tối đa 60 ký tự (sau khi thay), bỏ ký tự vô hình (cả ZWJ: emoji
  ghép hiện kém đi), và không còn dạng link (dấu chấm / `@` dạng Unicode đưa về ASCII, rồi `.` → `[.]`, `@` → `[at]`,
  bỏ `://`; dãy từ 7 chữ số trở lên — số điện thoại, kể cả xen dấu cách / `-` / `.` / `()` / `+` / `/` / `_`, gạch
  Unicode, dấu và chữ số rộng — che phần giữa bằng `*`, giữ hai chữ số đầu và cuối, để trình đọc thư không biến thành link gọi), vì
  người đã chiếm phiên đặt được tên đó trong một thư bảo mật thật.
  `User-Agent` không vào thư (client tự khai); chỉ mã quốc gia hai chữ. Không thư cho tài khoản bị khoá, đã xoá, tài
  khoản dịch vụ, và tài khoản tự đăng ký chưa xác minh email (không thì ai cũng dùng địa chỉ người khác để bắn thư
  "cảnh báo" tới đó). Người nhận đọc `read_latest`.
  `auth.mfa_disabled` chỉ ghi khi TOTP ĐÃ xác nhận bị gỡ, đếm bằng số dòng của chính câu xoá (xoá bản chưa xác nhận
  trước, rồi xoá và đếm phần còn lại — không kiểm rồi xoá), dưới khoá dòng người dùng như `start_totp` /
  `confirm_totp`, nên lần cài / xác nhận chen giữa không làm mất hay làm giả event. Gỡ trong lúc
  khoá mọi cửa vào mang `after.locked_out = true` và không có thư (chủ không tự tắt, mật khẩu cũng đã bị gỡ).
  Event không mang IP / thiết bị, nên "từ đâu" chỉ là quốc gia lúc mở phiên trong thư dùng lại refresh token; thư khác
  chỉ tới danh sách phiên. Vì: IP là dữ liệu cá nhân (Nghị định 13/2023/NĐ-CP); lưu nó vào event bền (7 ngày tới 12
  tháng) chỉ để hiện trong thư là mở rộng mục đích xử lý, quốc gia đủ để chủ nhận ra lần đăng nhập lạ. Key đang chờ
  duyệt có thư lúc tạo (`auth.api_key_created`); duyệt (người khác làm) không gửi thêm. Người chưa chọn ngôn ngữ nhận
  thư theo `organizations.language` ở nút gốc của khách (qua cache cài đặt), chưa đặt thì tiếng Anh.
  Giới hạn: hai tab làm mới cùng lúc cũng ra thư dùng lại token (lời thư nêu khả năng này); key tài khoản dịch vụ do
  nhân sự nền tảng (quyền hỗ trợ) tạo không có thư (người tạo ở khách khác).
- **Refresh token của phiên đã kết thúc bị gửi lại** (`auth.revoked_refresh_token_used` + thư): chỉ khi token chưa hết
  hạn, phiên chưa quá hạn tuyệt đối, và phiên KHÔNG kết thúc vì chính người giữ token sống đăng xuất bằng nó (cột
  `auth_refresh_token.signed_out`, chỉ `logout` đặt, chỉ khi token gửi tới chưa dùng và chưa thu hồi, chỉ trên dòng
  chưa thu hồi — kẻ cầm token cũ đã đổi, hay token của phiên đã bị thu hồi, không "đăng xuất" để tắt cảnh báo).
  Vẫn báo khi phiên kết thúc từ danh sách phiên, đổi mật khẩu, quản trị viên, khoá tài khoản (thư không gửi cho tài
  khoản bị khoá), phát hiện dùng lại. Client nhận cùng lỗi `auth.invalid_refresh_token` như trước; ghi event lỗi thì
  chỉ log (client vẫn 401). Refresh thua cuộc đua với lệnh thu hồi / đăng xuất trả `auth.invalid_refresh_token`, không
  coi là dùng lại (thu hồi không do đăng xuất thì vẫn báo như trên). Logout quyết `signed_out` theo dòng đọc lại sau
  khi khoá dòng người dùng. Thư "dùng lại" và thư "phiên đã kết thúc" mỗi loại một khoá chống trùng (tối đa một thư mỗi loại
  mỗi giờ): thư nhẹ đến trước không chặn thư nặng.
  Vì: tab cũ làm mới sau khi đăng xuất là chuyện thường, báo thì thành thư rác; token hết hạn thì có thu hồi hay không
  cũng vô dụng (thiết bị để lâu). Thiết bị của chính người dùng sau khi đổi mật khẩu / "đăng xuất mọi nơi" vẫn ra thư —
  lời thư nêu khả năng này, giới hạn một thư mỗi giờ. Dòng cũ (trước m0008) là `signed_out = false`: báo thừa chứ
  không bỏ sót.
  Mỗi phiên tối đa một event mỗi giờ (`Throttle` khoá `revoked-use:<phiên>`; ghi lỗi thì trả suất): gửi lại liên tục
  không làm phình bảng event, client vẫn nhận 401 như cũ. Tab cũ đăng xuất bằng token đã đổi (tab khác vừa làm mới)
  không đặt `signed_out`, nên token mới nhất gửi lại sau đó ra thư. Vì: máy chủ không phân biệt được tab cũ của chủ với
  kẻ cầm token cũ đã xoay; cho token cũ đặt `signed_out` thì kẻ trộm tắt được cảnh báo cho token mới nhất. Cái giá là
  tối đa một thư báo thừa mỗi giờ, lời thư đã nêu khả năng này.
- **Việc đổi cửa vào cần chứng minh lại** (bật TOTP, thêm passkey, tạo API key, đổi email, xoá tài khoản): đúng MỘT trong
  `current_password` / `reauth_token`, chỉ trong phiên — API key không làm được.
- **Khôi phục do quản trị viên** (xoá MFA, gỡ passkey) không đổi mật khẩu, không đăng xuất; không có tool MCP cho khôi phục
  tài khoản.
- **Passkey** (chủ dự án mở): `webauthn_rp` (W3C WebAuthn L3, không OpenSSL); UV bắt buộc nên không hỏi TOTP.
  `auth.passkey_rp_id` của khách phải là tên miền khách đang xác minh, kiểm lúc đặt VÀ mỗi lần dùng, vì tên miền chuyển
  khách thì passkey không được dùng cho khách cũ.
- **Role đòi MFA** (`requires_mfa`): tài khoản chưa có yếu tố thứ hai vẫn đăng nhập để bật MFA nhưng permission của role
  bị giữ (403 `mfa_enrollment_required`); yếu tố hai duy nhất là passkey thì đăng nhập không qua nó bị từ chối. Áp cả uỷ
  quyền / hỗ trợ; uỷ quyền xuống khách con cũng báo `mfa_enrollment_required` cho permission của role bị giữ.
- **Role `admin` đòi MFA mặc định** (căn cứ: OWASP ASVS 5.0 L2 V6.3.3, NIST SP 800-63B-4 AAL2 cho quyền quản trị):
  khách mới được gieo `requires_mfa = true`; migration `auth/m0011_admin_requires_mfa` bật cho role toàn quyền của mọi
  khách có sẵn (cả khách mặc định do m0001 tạo). Không khoá chết: quản trị viên chưa có MFA vẫn đăng nhập, `GET /me`
  (`mfa_required: true`), bật TOTP / passkey, đăng xuất (endpoint chỉ cần đăng nhập); mọi permission chờ tới khi bật MFA
  (403 `mfa_enrollment_required`), kể cả API key của họ. Khách có sẵn mà admin chưa có MFA: sau nâng cấp admin phải tự
  bật MFA mới quản trị tiếp; muốn bỏ thì bật MFA rồi tắt `requires_mfa` của role `admin` (`PATCH /roles/{id}`). `down`
  của m0011 không đảo (không biết khách nào đã tự bật trước đó; giữ `true` chỉ chặt hơn). Test của `auth` không xét
  MFA tắt lại `requires_mfa` của role `admin` bằng `testing::admin_without_mfa` (cấu hình khách tự chọn được); test
  e2e của binary, hướng dẫn trong `docs/guides` bật TOTP qua REST như người thật (`e2e::usable::kit::admin_sign_in`,
  runner tính `$(oathtool --totp -b "$TOTP_SECRET")`).
- **Yếu tố thứ hai ĐẦU TIÊN của tài khoản bị role đòi MFA cần chứng minh giữ hộp thư** khi email đã xác minh: bật TOTP /
  thêm passkey lúc `mfa_required` chỉ nhận `reauth_token` phát qua mail (`POST /me/reauth`, `email_link`); mật khẩu
  hay token có bằng mật khẩu → 403 `auth.mfa_enrollment_mailbox_required` (mật khẩu bị từ chối trước khi kiểm, không
  tính lần sai). Bật xong có thư bảo mật như thường. Vì: kẻ chỉ biết mật khẩu của quản trị viên chưa bật MFA không
  được tự bật TOTP của chúng rồi giữ toàn quyền; mail là kênh ngoài đơn giản nhất core đã có, không thêm endpoint.
  Đổi email lúc đó cũng đòi token qua mail (không thì kẻ có mật khẩu đổi email sang hộp thư của chúng rồi qua bước này).
  Role được uỷ quyền bị giữ ở khách con (role đòi MFA, `auth.require_mfa` của khách nhà HAY khách con — cùng luật với
  lúc vào) cũng tính (`delegation::delegated_mfa_pending`).
  Giới hạn (giữ có chủ ý): email CHƯA xác minh (tài khoản người vận hành tạo — có thể chưa có SMTP) thì mật khẩu vẫn
  đủ. Vì: không có kênh ngoài nào đã được chứng minh, mật khẩu là bằng chứng duy nhất; đòi hộp thư thì khoá chết quản
  trị viên đầu tiên (email gõ sai hay chưa có SMTP thì kẹt tới khi người vận hành sửa bằng CLI). Với họ: bật MFA ngay khi
  tạo (`autoxide demo` tạo kèm TOTP); nghi lộ thì `autoxide user reset-mfa` và đổi mật khẩu.
- **`autoxide demo` bật sẵn TOTP cho quản trị viên demo** (điều phối, 16/12/2026): MFA của role `admin` vẫn bật; file
  `demo-state` giữ thêm secret TOTP (160 bit), `serve` của demo tạo quản trị viên KÈM TOTP bằng secret đó trong MỘT
  transaction (`AccountRecovery::create_with_totp`: lỗi thì không tạo gì, không còn quản trị viên thiếu TOTP mà lần
  chạy sau bỏ qua; việc của người vận hành — không có biến cấu hình, chỉ demo đặt
  `AdminBootstrap::totp_secret`), banner in secret, URI `otpauth://` và lệnh `oathtool --totp -b <secret>`: người thử
  nhập mã là vào được. Thư mục demo cũ (file trạng thái ba dòng) đã có quản trị viên: banner in cách tự bật.
- **`auth.require_mfa`** (cài đặt khách của kernel, đổi cần step-up): `true` thì mọi nhân sự là tài khoản người coi như
  mọi role đều `requires_mfa` — cùng luật ở mọi chỗ (dựng quyền, uỷ quyền / hỗ trợ theo cài đặt của khách nhà / nền
  tảng, người giữ quyền, `passkey_required`, cờ `mfa_required`). Người dùng cuối và tài khoản dịch vụ không bị (không bật
  MFA được). Mặc định `false`: phần nguy hiểm nhất (admin) đã đòi MFA; bắt mọi nhân sự thì khách đang mời người vào
  thấy ai cũng bị chặn tới khi tự bật MFA — để khách tự chọn siết. Đọc qua `TenantSettings` (có cache) vì cần ở mọi lần
  dựng quyền. Giới hạn: quyền "ngoài rào" (`unrailed_of`) không xét cài đặt này, nên chỉ mở rộng cho người còn dùng
  được ít nhất một permission (người bị giữ hết thì không mở rộng gì); người vào bằng uỷ quyền / hỗ trợ bị giữ khi khách
  nhà / nền tảng HAY khách đích bật (điều phối, 16/12/2026: không thì cài đặt của khách đích có lối vòng); bật / tắt có hiệu lực ở máy chủ khác sau
  tối đa một chu kỳ cache cài đặt khách; khoá tài khoản, đặt lại mật khẩu, link đăng nhập đọc cài đặt (thường từ
  cache) trong transaction ghi đang mở.
- **Cờ `mfa_required` nói về khách ĐANG VÀO** (`GET /me`, như `permissions`) và có ở từng dòng `GET /me/tenants`: uỷ
  quyền theo role được uỷ quyền và `auth.require_mfa` của khách nhà HAY khách đích, hỗ trợ theo role của lần cấp —
  cùng một hàm với lúc vào (`DelegationService::withheld_by_mfa`, `SupportService::withheld_by_mfa`). Vì: client cần
  biết vì sao một khách trong danh sách không dùng được và phải bật MFA, không đoán từ 403.
- **Mức xác thực `acr` (RFC 9470):** `mfa` chỉ khi có TOTP / passkey; OIDC là `pwd`.

### Step-up

- **Step-up ("sudo mode", RFC 9470):** permission `destructive` / `money` và permission khách đánh dấu
  (`auth.step_up_permissions`) chỉ dùng khi lần xác thực của phiên còn mới. `auth.step_up` = `true` | `multi_factor` |
  `false`. API key và job không bị hỏi khi DÙNG permission đó: key do người đã xác nhận tạo, việc nhạy cảm của agent
  đi đường duyệt. Client OAuth bị hỏi (không bao giờ xác nhận được), trừ trong lệnh đã có người duyệt: người duyệt đã xác
  nhận thay, nên lệnh đã duyệt chạy như nhau với API key và client OAuth.
- **Việc service đòi xác nhận riêng (`Principal::require_fresh`) từ chối API key và client OAuth** (403
  `step_up_not_delegable`, kể cả job chúng bắt đầu và khi khách tắt step-up); lệnh agent đã có người duyệt
  (`x-approval`, người duyệt vừa step-up) thì qua. Job do một người bắt đầu qua khi lúc bắt đầu người đó vừa xác nhận
  (hay khách không hỏi) — snapshot giữ điều đó; phiên cũ thì việc đòi xác nhận trong job bị từ chối (403
  `step_up_not_at_start`; snapshot cũ không có dấu tính là chưa xác nhận). "Xem như" bị từ chối (403 `step_up_viewing`): người xem không mang lần
  xác nhận nào của chính họ, kể cả việc chỉ đọc như tải bản xuất dữ liệu khách.
  Vì: chương trình không bao giờ xác nhận lại được; cho qua thì key giữ `kernel.settings.manage` tắt được chính
  step-up của khách, trao quyền, đổi nơi nhận tiền mà không người nào xác nhận.
- **`sensitive_data` không tự đòi:** phần lớn là XEM dữ liệu cá nhân, người làm cả ngày, còn client OAuth (MCP) không bao
  giờ có lần xác thực gần nên sẽ mất hẳn quyền đọc. Việc dưới nó mà trao quyền vào cho người / máy khác đòi rõ bằng
  `Principal::require_fresh` trong service; việc đó không bao giờ chạy qua luật tự động (`step_up_not_automatable`), vì
  lúc lưu luật chỉ thấy permission khai trên tool.
- **Lấy bản sao toàn bộ dữ liệu khách đòi step-up:** xin xuất, tải về, tạo link tải (`kernel.data.export`, cả nhân sự
  nền tảng dùng `kernel.tenants.operate`) gọi `require_fresh`; xem danh sách, trạng thái, huỷ thì không (không trao dữ
  liệu). API key / client OAuth không làm được (link do agent xin và người duyệt thì được).
- **Duyệt MỌI lệnh của agent đòi step-up:** chương trình chạy lệnh không bao giờ bị hỏi, và kernel không biết lệnh nào trao
  quyền rủi ro cao. Luật tự động không quyết yêu cầu duyệt.
- **Cài đặt nới step-up** (`auth.step_up`, `auth.step_up_permissions`, `auth.api_keys.require_approval`) đòi step-up theo
  mức HIỆN TẠI, để phiên cũ bị lấy cắp không tắt nó trước.
- **`auth.step_up = false` tắt hỏi cho MỌI người gọi**, kể cả client OAuth: khách tự chọn, có audit; hỏi riêng client OAuth
  chỉ làm nó mất việc người trong phiên làm được. Bật thì client OAuth không làm việc rủi ro cao — làm trong phiên.
- **Vào khách khác** (uỷ quyền, hỗ trợ) áp chính sách chặt hơn của hai khách (`StepUp::strictest`).
- **Permission khách đánh dấu còn được đòi ở lớp `x-permissions` của HTTP**, vì nhiều service quyết bằng `has`.
- **Trao quyền rủi ro cao đòi step-up** (`RoleService::require_fresh_grant`) ở mọi đường một NGƯỜI trao role (gán, lời
  mời, sửa role — kể cả role chưa ai giữ, vì luật SCIM / OIDC trỏ tới nó trao tự động —, gỡ role cấm, luật kích hoạt).
  Rủi ro cao khi trao rộng hơn khi dùng: `admin`, `destructive` / `money` / `sensitive_data` / khách đánh dấu / duyệt
  lệnh hai người. Đường dưới permission `destructive` (SCIM, OIDC, uỷ quyền, hỗ trợ, guardrail) đã đòi ở `require`.
  Vì: phiên cũ bị lấy cắp không được tạo tài khoản đồng phạm quyền cao rồi dùng phiên MỚI của nó (luôn qua step-up).
- **Tác động lên cửa vào tài khoản người khác đòi step-up** (đặt mật khẩu đầu, gỡ MFA, mở lại tài khoản, đổi
  `kernel.public_url` và cài đặt nhóm `link` / `domain` / `connection`), vì phiên cũ không được mở cửa vào tài khoản quản
  trị viên (vd chỉ đăng nhập bằng OIDC / SCIM) rồi dùng phiên mới.
- **Webhook:** `webhooks.manage` là `sensitive_data` (điểm nhận là chương trình nhận dữ liệu cá nhân); tạo, đổi `url` /
  `events`, bật lại đòi step-up.
- **Cài đặt theo nút nới kiểm soát** (`OrgSetting::needs_step_up`) đòi step-up khi đổi, xoá, hay dời nút làm đổi giá
  trị kế thừa của nó (dời không đổi giá trị nào như vậy thì API key, agent vẫn dời được); cài đặt module canh bằng
  permission riêng (`OrgSetting::guarded_by`) đòi permission đó. Đòi cả khi siết (một luật cho mọi giá trị).

### Role, permission, phạm vi

- **Quyết quyền theo trang có số câu cố định** (`Principal::access_on_many`): phạm vi, rào nhánh, "nút có thật" và chia
  sẻ mỗi thứ một câu cho cả trang (`Reach::covers_read_many`, `branch::within_many`), không một câu mỗi nút / chủ.
  `covers_read_many` lặp đúng từng bước của `Reach::covers`; đổi luật thì sửa cả hai, test `access_many` so từng dòng
  với `access_on`. Vì: đo trang 100 dòng ở 60 nút, chủ khác nhau: 55–215 câu → 1–4 câu (cả hai database).

- **Việc chạy nền thay người dùng kiểm lại người đó trước khi ghi** (`PrincipalSnapshot::recheck`, kernel
  `security/access/recheck.rs`) — một cách duy nhất, API ổn định: module lấy `access::Recheck` bằng
  `StartContext::recheck()` (bộ xác thực lấy muộn + danh mục permission), chụp `Principal::snapshot()` lúc hẹn, lúc chạy
  gọi `snapshot.recheck(&tenant, &recheck, Rights::…, &[&PERMISSION])`; `Recheck::new` / `authenticator` ở hạng thử
  nghiệm. Dùng ở: nhập hàng loạt (lúc tạo lượt và trước MỖI lô), thư gửi thay
  (`Mail::on_behalf_of`, lúc xếp hàng và lúc gửi), chủ endpoint webhooks (mỗi event). Bản chụp thu hẹp theo quyền
  HIỆN TẠI (grant và role chia sẻ), giữ key, rào, chỉ-đọc của bản chụp. Lỗi 403: `credential_revoked` (key / OAuth thu
  hồi, `credential_active`), `actor_revoked` (tài khoản xoá / khoá, phiên đăng nhập bắt đầu việc đã kết thúc —
  `Authenticator::session_active`, bản chụp giữ `session_id` — bản chụp khách khác hay người vào từ khách khác, không
  có bộ xác thực; tên khác event `auth.access_revoked` để một code một nghĩa), `permission_revoked` (thiếu permission việc cần). `Rights::Acting`
  (`acting_principal_of`, khung giờ áp lúc chạy) cho việc ghi ngay; `Rights::Standing` (`principal_of`) cho webhooks:
  endpoint tạm dừng là dừng hẳn, không được dừng chỉ vì ngoài giờ.
  Vì: gỡ role, thu hồi key, xoá tài khoản giữa chừng phải dừng lượt nhập hàng vạn dòng, không ghi tiếp tới hết file.
  Giới hạn: không có module nào công bố `dyn Authenticator` (máy chủ ghép bằng `autoxide::Autoxide` không có `auth`) thì
  ĐÓNG — lượt nhập, thư có đính kèm gửi thay, endpoint nhánh đều bị từ chối / tạm dừng; không có bộ xác thực thì cũng
  không request nào đăng nhập được, nên thực tế chỉ gặp ở test tự dựng (`TestAppBuilder::publish_users`). Bộ xác thực
  ngoài giữ mặc định `acting_principal_of` / `principal_of` (`None`), `credential_active` / `session_active` (`false`)
  cũng bị từ chối cho việc bắt đầu bằng key / phiên — mặc định đóng. Người vào từ khách khác (uỷ quyền, hỗ trợ) và
  người "xem như" không nhập hàng loạt được (từ chối ngay lúc tạo, `actor_revoked`): job không có request để kiểm lại
  lối vào. Phiên chỉ kiểm với `Acting` (webhook `Standing` không tắt vì người
  cấu hình đăng xuất); phiên hết hạn vẫn tính là còn (như credential). Module `auth` cài `session_active`: đăng xuất, "đăng
  xuất mọi nơi", đổi mật khẩu, khoá tài khoản, chạm hạn tuyệt đối (họ refresh token bị thu hồi) dừng việc ở lần kiểm
  kế tiếp; phiên chỉ hết hạn không hoạt động vẫn còn tới khi job dọn xoá token (`KEEP_EXPIRED_SESSION_DAYS`, 7 ngày); bộ xác thực
  ngoài không cài thì việc bắt đầu từ phiên bị từ chối. Bản chụp chụp lại từ principal đã khôi
  phục (job của duyệt lệnh / MCP) không mang phiên: chỉ bớt một lớp kiểm, không nới quyền. Ngoài
  khung giờ (với `Acting`) hay gói bỏ API key thì việc thất bại luôn, không chờ. Chậm nhất một lô (200 dòng, mục Nhập dữ liệu hàng
  loạt) sau lúc thu hồi vẫn được ghi.

- **Chia sẻ bản ghi có guard**: `ShareKind::guarded_by(permission)` — loại khai guard thì chia sẻ bản ghi mà người gọi không phải chủ (`OrgTarget::owner`), hay chọn nó cho API key "chỉ bản ghi đã chọn", đòi thêm permission đó (403 `kernel.share_guard_missing`); chủ luôn được, loại không khai thì như cũ. Vì: người chỉ thấy bản che không được trao bản đủ cho người khác.
- **Mô hình phân quyền** (chủ dự án): RBAC theo cây tổ chức có độ sâu + chia sẻ bản ghi + deny thắng allow + điều kiện
  ngữ cảnh; luật là dữ liệu có kiểu do module khai, không ngôn ngữ chính sách tự do, không thư viện chính sách ngoài.
- **Không ký tự đại diện, không role kế thừa** trong permission / role.
- **`money`** = trả / chuyển giá trị cho người khác hay duyệt việc đó (rà 05/12). Quyền làm cả ngày có dính tiền giữ
  `write`: đặt `money` sẽ bắt step-up cả ngày; kiểm soát của chúng là duyệt riêng / ngưỡng.
- **Luật quyền trên bản ghi viết MỘT lần trong `Reach`:** SQL cho danh sách và kiểm từng bản ghi sinh từ nó; test ngẫu
  nhiên đòi hai đường khớp nhau trên cả hai database.
- **Nút gốc nằm trong nhánh của chính nó kể cả khi khách chưa dựng cây** (`security/access/branch.rs`): grant `subtree`
  ở gốc phủ chính gốc dù bảng closure chưa có dòng nào — như `unit` / `own` / `tenant` ở gốc, và như sau khi dựng
  cây. Mọi đường quyết trong `access` (kiểm từng bản ghi, điều kiện SQL của danh sách,
  `reaches`, `default_unit`, `bounded_by`, chia sẻ) tra nhánh qua đây; `PermissionHolders` của `auth` coi chuỗi cha
  của gốc chưa dựng cây là chính gốc. Chỉ gốc được ngoại lệ: nút không có trong cây vẫn không nằm trong nhánh nào,
  kể cả của chính nó; gốc của khách khác không phải gốc. `OrgTree::is_within` giữ nghĩa tra closure thuần.
  Vì: kernel đã coi gốc là một nút có thật trước khi dựng cây (`OrgTree::contains`, `units_page`), nên người được cấp
  "cả nhánh" ở gốc bị từ chối ở chính gốc là lỗi, không phải chủ ý.
- **Thứ tự quyết: rào khách → deny → allow → từ chối;** deny thắng cả `admin`. `admin` dựng sẵn, chỉ ở nút gốc, chỉ sửa
  `requires_mfa`.
- **"Chỉ cấp cái mình có"** (chủ dự án): một chỗ quyết (`grant_problems`) cho mọi đường gán role, kể cả cho chính mình —
  so cả tên permission lẫn độ sâu; vượt quyền → 403 `auth.role_beyond_you`.
- **Gỡ / xoá role là bỏ lệnh cấm** nên cần mọi permission role cấm, ở độ sâu `tenant`, không rào nút (`lifts_ban`).
- **Tạo role mới không kiểm vượt quyền, không đòi step-up:** role chưa trao cho ai; mọi đường trao (gán, lời mời, luật
  SCIM / OIDC) qua `grant_problems` và step-up.
- **Không tác động lên người quyền cao hơn** (`require_covers`, `auth.target_has_more_permissions`). API key gắn đơn vị: mọi
  membership của người đó phải nằm trong nhánh của key, cùng mã lỗi; người chưa ở đơn vị nào là của cả khách. Vì: permission
  quản lý tài khoản không theo nút, và role không có permission nào thì không có gì để so.
- **Role có permission độ sâu `tenant` gán ở nhánh: cảnh báo, không chặn** — `MembershipResponse.tenant_wide_permissions`
  liệt kê permission có hiệu lực cho cả khách. Vì: role trộn permission theo nút và không theo nút là cách dùng hợp lệ;
  chặn (422) phá luồng gán đang có.
- **Giải thích quyền** (`POST /me/can`) không nêu gói nào mở được việc: mã / tên gói là nội bộ của nền tảng.
- **Guardrail cho khách con:** quyền thật = quyền theo role ∩ mọi rào từ gốc, áp mọi role kể cả `admin` và người vào từ
  khách khác; chỉ tài khoản của chính khách đặt (không qua uỷ quyền / hỗ trợ). Tách khách: khách mới nhận bản sao rào
  TRƯỚC khi mở. Áp cả cho thứ làm việc bằng quyền LÚC NÀY của một người (token SCIM, nhận lời mời, nhà cung cấp OIDC
  tự liên kết, duyệt kích hoạt role), đọc rào trước transaction ghi.
  Giới hạn: cache 30 s — máy khác thấy rào mới trễ tới 30 s.
- **Permission bị rào cắt khi xét "bao được"** (cấp, sửa, uỷ quyền role, bỏ cấm, tác động lên tài khoản khác —
  `role::Covering`): chỉ tính là có khi quyền LÂU DÀI (bỏ role đủ điều kiện) của chính người làm giữ nó đủ rộng. Không
  áp cho API key, rào nút, client OAuth, "xem như", người có membership điều kiện IP/giờ, người vào bằng uỷ quyền /
  hỗ trợ. Snapshot người gọi giữ lý do "ngoài rào" (`PrincipalSnapshot::outside_guardrail`). Cấp / uỷ quyền role
  `admin` đòi toàn quyền (quyền lâu dài khi bị rào cắt), không chỉ từng permission của danh mục hôm nay.
  Vì: không thì rào làm cả khách không ai khoá được admin; tính mọi permission ngoài rào là có thì role hẹp thành
  "ngang admin" và cấp được thứ mình không giữ, có hiệu lực khi rào nới.
- **Điều kiện ngữ cảnh trên membership** (IP, khung giờ): kiểm mỗi request, áp mọi credential của người đó; không thoả thì
  bỏ grant, cấm vẫn áp; cột hỏng → không thoả. Người có membership có điều kiện không tự cấp role, không tự đổi điều kiện.
  Là rào thao tác (NƠI và LÚC dùng quyền), không thay tách nhiệm vụ: tạo tài khoản thứ hai vẫn mở rộng được quyền (có
  audit), như Conditional Access của Entra ID. Người gán được role thì đặt / gỡ được điều kiện cho người khác, không có
  permission riêng: người đó đã trao được role KHÔNG kèm điều kiện, permission riêng không chặn thêm được gì. Việc chạy
  thay (luật tự động): khung giờ xét theo lúc chạy, IP coi là thoả — job không có địa chỉ client, coi là không thoả thì
  mọi luật tự động của người có điều kiện IP chết hẳn; IP đã được kiểm lúc lưu luật. Việc xét VỀ một người (người mời,
  chủ token SCIM, `require_covers`) tính là thoả.
  `PUT` membership thiếu `conditions` giữ điều kiện đang có ở nút đó (nút mới: không điều kiện); chỉ `null` mới gỡ. Vì:
  client đọc rồi gửi lại danh sách mà quên trường này không được lặng lẽ gỡ rào.
- **Role đủ điều kiện (`eligible`, nâng quyền đúng lúc):** chỉ có hiệu lực trong lần kích hoạt còn hạn (phiên, step-up,
  lý do, có thể cần duyệt). Cấm của nó luôn áp; không mở uỷ quyền xuống khách con; người giữ membership giới hạn không tự
  cấp role, không sửa role mình giữ; khi so "bao trùm" người bị tác động thì tính như đang có. Không có tool MCP.
- **Tài khoản khẩn cấp (break-glass):** chỉ người có MỌI permission, trong phiên, vừa step-up mới đặt / bỏ dấu; tài
  khoản phải giữ `admin` ở nút gốc; mỗi lần đăng nhập ghi event cùng
  transaction và báo mọi admin.
- **Chia sẻ bản ghi** (`kernel_shares`): chỉ mở rộng BẢN GHI NÀO một permission với tới, không thêm permission (như
  Salesforce profile + sharing); deny, rào khách, rào nút của API key vẫn áp. Chỉ người tự với tới bản ghi bằng phạm vi
  của mình và có mọi permission của quan hệ mới chia / thu hồi; người được chia không chia tiếp, không tự gia hạn. Lệnh
  chia do AI agent gọi chờ người duyệt.
- **Chia sẻ lúc đang giữ quyền tạm** (role kích hoạt có hạn): MỌI chia sẻ (cho mình, người khác, key "chỉ bản ghi đã
  chọn") có hạn không vượt hạn quyền tạm và mang dấu `kernel_shares.temporary_until`; quyền tạm kết thúc sớm thì module
  xác thực gọi `Shares::withdraw_temporary` trong transaction kết thúc đó — người giữ tự kết thúc, gỡ membership / luật
  kích hoạt, xoá role, xoá / tắt / khoá hết cửa vào tài khoản, SCIM cho nghỉ, mất yếu tố thứ hai cuối cùng (tự tắt
  TOTP, quản trị tắt MFA, gỡ passkey cuối, đổi mật khẩu kèm gỡ mọi cách vào, đặt lại mật khẩu gỡ passkey — mọi lần
  kích hoạt, vì chia sẻ không gắn với lần kích hoạt nào): rút mọi
  chia sẻ có dấu của người đó
  (event `kernel.share_revoked`); bật lại tài khoản không làm quyền tạm sống lại. Vì: không
  biết permission nào đến từ role tạm — đóng thay vì mở. Chia bằng quyền tạm không đè chia sẻ lâu dài đã có (cùng bản
  ghi, người nhận, quan hệ): rút quyền tạm không được lấy mất chia sẻ người khác đã cho.
  Khoá: mọi lệnh ghi nhiều dòng chia sẻ (kết thúc theo bản ghi / người chia / chủ thể, rút ngắn hạn, bỏ người chia) lấy
  chung một advisory lock theo khách trước khi đụng dòng (Postgres; SQLite vốn ghi tuần tự), và transaction kết thúc
  quyền tạm khoá lần kích hoạt trước: chúng chạy lần lượt trong một khách, không khoá chéo — kể cả transaction đụng dòng
  chia sẻ qua nhiều lượt (xoá role, xoá tài khoản). Chia lại khoá dòng chia sẻ trước khi quyết, nên thu hồi cùng lúc
  không bị "hồi sinh".
  Kích hoạt kiểm dưới khoá dòng người dùng rằng tài khoản chưa bị tắt, phiên còn sống, và role cần MFA (`requires_mfa`,
  hay `auth.require_mfa` với nhân sự) thì tài khoản còn yếu tố thứ hai (`auth.role_requires_mfa`): lần tắt / khoá / gỡ
  yếu tố chen trước thì không kích hoạt được (bật lại không làm quyền tạm sống lại). Lệnh gỡ TOTP / passkey khoá dòng
  người dùng trước khi gỡ. Dùng hết recovery code không tắt TOTP nên không tính là mất MFA.
  Thu hồi một key khoá dòng chủ key trước dòng key, như xoá / khoá tài khoản: thứ tự người dùng → key → khoá ghi chia
  sẻ ở mọi đường.
  Giới hạn: lệnh chia đang chạy đúng lúc quyền tạm kết thúc sớm (quyền đọc lúc xác thực) có thể ra chia sẻ sống tới hạn
  cũ của quyền tạm; lệnh chia chạy đúng lúc bản ghi bị xoá có thể để lại dòng chia sẻ còn sống của bản ghi không còn
  (không ai đọc được gì qua nó). Chia sẻ đó vẫn hết theo hạn quyền tạm (trần `max_minutes` của luật kích hoạt).
  Giới hạn: tách khách thì chia sẻ ở lại khách nguồn, gộp thì chia sẻ của khách bị gộp mất (kế hoạch nêu số).
- **Sync ngoại tuyến xét chia sẻ** khi tài nguyên khai `SyncResource::shared_as(kind)`: luồng thay đổi lọc như
  `scope_on` (phạm vi HOẶC được chia, key "chỉ bản ghi đã chọn" chỉ thấy bản ghi chia cho key); chia sẻ ghi một dòng
  thay đổi để thiết bị người được chia nhận ngay.
- **Chia sẻ kết thúc gửi dấu xoá theo người nhận:** thu hồi, rút quyền tạm, xoá bản ghi KẾT THÚC dòng
  (`kernel_shares.ended_at`, bỏ người chia `granted_by`) thay vì xoá; luồng thay đổi của người gọi thêm mục cho bản ghi
  có chia sẻ tới họ kết thúc (`ended_at`) hay hết hạn (`expires_at`, tính lúc đọc) sau con trỏ (key "chỉ bản ghi đã
  chọn" chỉ theo chia sẻ cho key) — module tải lại theo quyền hiện tại (`read_latest()`, bản sao trễ sẽ giữ bản ghi
  trên thiết bị mãi), không đọc được nữa thì là dấu xoá. Con trỏ gồm vị trí dòng thay đổi và vị trí keyset (lúc kết
  thúc, id chia sẻ) như mọi danh sách khác; mỗi người nhận (người, từng role, nút, key) hai nhánh trong
  MỘT câu `UNION ALL` (mỗi nhánh bọc `SELECT * FROM (…)`, như `db::split`): nhánh là khoảng index đã đúng thứ tự
  `(tenant_id, subject_kind, subject_id, object_kind, ended_at | expires_at, id)` có `LIMIT`, câu ngoài chỉ gộp top-k
  (Postgres `Merge Append`; SQLite trộn phần ra của nhánh) — số câu không tăng theo số người nhận, chỉ chia câu khi vượt
  1 000 người nhận (giữ câu dưới 2 000 nhánh: độ dài câu, thời gian lập kế hoạch) hay vượt trần tham số của SQLite
  (sớm hơn khi loại bản ghi có nhiều quan hệ). Không dùng một điều kiện OR / IN: OR không chứa cột đầu thì SQLite
  không dùng index; IN nhiều id thì phải đọc hết rồi sắp. Một trang không quá `limit` mục, mục chia sẻ kết
  thúc đi trước. Phần đã qua mốc ổn định (10 giây) phân trang keyset; phần mới hơn chỉ gửi kèm chỗ còn trống, vị trí
  (cả `next`) không vượt mốc — lệnh kết thúc commit muộn vẫn tới, mục mới có thể đến lại (vô hại); trang có dòng thay
  đổi mà còn mục mới chưa vừa thì báo còn trang sau, trang không còn chỗ thì phần dư tới khi qua mốc. Rào nút xét ngay
  lúc đọc, trước khi tính vị trí (đọc tiếp từng lô tới khi đủ mục): báo bản ghi có dòng thay đổi trong rào hay đang ở
  nút trong rào (tra nút theo lô `ShareTarget::targets`), không lộ id ngoài rào; vị trí chỉ dừng ở mục trả ra hay ở mốc
  ổn định, nên con trỏ không nêu id hay lúc kết thúc của chia sẻ bị rào lọc. Mọi trang (kể cả rỗng) mang
  `pagination.resume_cursor` (vị trí cuối trang). Không con trỏ (thiết bị vừa tải danh sách): dòng thay đổi và chia sẻ
  kết thúc đều từ đầu hạn giữ trừ giờ đầu (vị trí sát mép hạn giữ hết hạn trước khi thiết bị hỏi trang sau; danh sách
  vừa tải đã có các thay đổi đó), không trước mốc tách / gộp khách (vị trí dòng thay đổi "từ đầu" là UUID rỗng trong
  con trỏ) — chia sẻ kết thúc giữa lúc tải
  danh sách và lúc gọi cũng tới; con trỏ chưa qua dòng nào mà vị trí chia sẻ kết thúc trước lần tách / gộp khách thì
  410 như con trỏ cũ. Vì sao không trả con trỏ bắt đầu kèm danh sách: danh sách đọc `read()` (có thể bản sao
  trễ), mốc tính lúc tải có thể đi trước dữ liệu bản sao đã thấy; đọc lại từ đầu hạn giữ không cần giả định độ trễ.
  Worker dọn dòng đã kết thúc sau `AUTOXIDE_SYNC_RETENTION_DAYS` (con trỏ cũ hơn thế đã phải tải lại). Xoá chủ thể (người dùng, API key, role) thì xoá thẳng mọi dòng của chủ thể đó (nút không bị
  xoá, chỉ đổi trạng thái). Xoá tài khoản người chia: chia sẻ người đó làm ở lại (của bản ghi) nhưng bỏ id họ
  (`granted_by` = UUID rỗng).
  Vì: dòng thay đổi cũ của bản ghi nằm ở nút của chủ, người hết được chia không còn thấy; đọc thẳng từ chia sẻ không
  cần ghi gì lúc hết hạn và không cần bảng mới (dòng chia sẻ đã có người nhận và bản ghi).
  Giới hạn: mất phạm vi (đổi nút, mất role, role / nút được chia bị xoá) không gửi dấu xoá — luồng thay đổi theo bản
  ghi, không giữ ai từng là thành viên role / nút; app tải lại danh sách để dọn. Theo role / nút HIỆN TẠI: người vừa
  vào role có thể nhận dấu xoá (chỉ id, cùng khách, qua rào nút) của bản ghi từng chia cho role mà họ chưa từng thấy.
  Key "chỉ bản ghi đã chọn" chỉ theo chia sẻ cho key: chủ key chỉ chọn được bản ghi mình quản lý bằng phạm vi của chính
  mình (không qua chia sẻ), nên key mất bản ghi theo chủ là mất phạm vi — cùng giới hạn trên.
  Giới hạn: transaction kết thúc chia sẻ chạy lâu hơn mốc ổn định (10 giây) có thể lọt thiết bị đồng bộ giữa chừng
  (như dòng thay đổi) — bản chất của mốc ổn định.
  Giới hạn: con trỏ chưa qua dòng thay đổi nào (trang đầu chỉ có chia sẻ kết thúc) tính lại mép "đầu hạn giữ trừ giờ đầu" ở lần
  gọi sau: dòng thay đổi trong khoảng mép dịch đi (cũ gần hết hạn giữ, danh sách vừa tải đã có) không gửi — chủ ý.
  Giới hạn: người có rào nút — một lần gọi đọc tiếp qua mọi chia sẻ kết thúc bị rào lọc tới khi đủ mục (chi phí theo số
  chia sẻ kết thúc tới chính họ trong hạn giữ), đổi lấy con trỏ không nêu chia sẻ bị lọc.
  Giới hạn: vị trí chia sẻ kết thúc cũ hơn hạn giữ trả 410 như dòng thay đổi (dòng kết thúc sau nó có thể đã bị dọn):
  thiết bị dừng giữa lần đồng bộ đầu ở mục kết thúc gần hết hạn giữ rồi lâu sau mới đi tiếp thì tải lại danh sách.
- **Ai giữ permission X ở nút Y** (`unstable::access::PermissionHolders`, `auth` cung cấp; module dùng khai
  `Manifest::optional`): trang keyset theo user id, chỉ tài khoản của khách. Người có trong kết quả khi và chỉ khi
  `require_at(X, OrgTarget::unowned(Y))` (X không theo nút: `require`) qua với quyền chạy nền của họ (X phải có trong
  danh mục; theo nút hay không lấy từ khai báo); tuỳ chọn
  `not_inherited` / `including_below` tính theo nút của membership. Điều kiện chỉ biết lúc gọi (IP, khung giờ, step-up)
  tính là thoả — bên gửi kiểm lại lúc dùng. Không trả người vào bằng uỷ quyền / hỗ trợ (nhân sự nền tảng), người dùng
  cuối, tài khoản khoá; tài khoản dịch vụ chỉ khi hỏi (`with_service_accounts`). Khách không phục vụ → lỗi như request;
  nút không có → 404; permission ngoài danh mục hay rào → không ai. Test `holders_tests.rs` đối chiếu với `require_at`.
  Vì: module nghiệp vụ không phụ thuộc `auth` mà vẫn gửi / giao việc theo quyền; trả người vào từ khách khác là lộ
  danh tính ngoài khách. Chi phí: ngoài câu trang (và câu đếm khi xin `total`), mỗi lần gọi đọc chuỗi nút cha, lần
  kích hoạt đang chạy của role cấp X (có thì thêm membership đủ điều kiện của những người đó), rào quyền qua cache —
  3–5 câu cố định, không tăng theo số người hay số trang. Gộp lần kích hoạt vào câu trang bằng chuỗi OR thì SQLite từ
  chối biểu thức sâu quá 1000 tầng (vài trăm lần kích hoạt), lý do đã ghi ở `activated_memberships`.
- **Ai với tới nút nào trong nhiều nút** (`PermissionHolders::reach` + `ReachQuery`): một trang người, mỗi người một dòng
  kèm các nút trong danh sách mà `holders` / `members` hỏi riêng nút đó cũng trả họ; chỉ người, không tài khoản dịch vụ;
  một nút lạ → 404. Vì: hỏi từng nút thì số câu nhân nút với trang người, hay phải gom cả khách vào bộ nhớ. `auth` dùng
  cùng câu trang với `holders` (danh sách nút thay một nút), rồi đọc membership của đúng người trong trang và tính từng nút
  trong bộ nhớ (`role/service/reach.rs`): số câu mỗi trang cố định. Luật viết ở hai chỗ (SQL và bộ nhớ) nên test
  `reach_tests.rs` đối chiếu với `holders` / `members` từng nút trên dữ liệu ngẫu nhiên. Không có cài mặc định trên trait,
  cùng lý do với `members`.
- **Thành viên của nút Y** (`PermissionHolders::members` + `MemberQuery`, cùng trait, cùng bên cung cấp): tài khoản có
  ít nhất một membership (`auth_user_role`) ở chính Y — `including_below`: ở nút trong nhánh Y; gốc tính cả `org_id`
  NULL. Role nào cũng tính, kể cả role chỉ có dòng cấm, role chờ MFA, role đủ điều kiện chưa kích hoạt; quyền kế thừa từ
  nút cha (role cả khách ở nút khác) KHÔNG làm ai thành thành viên. Cùng luật tài khoản như người giữ quyền (chỉ khách
  này, không người dùng cuối / tài khoản khoá, tài khoản dịch vụ chỉ khi hỏi; nút không có → 404; khách không phục vụ →
  lỗi). Vì: "thành viên" là chỗ người được xếp trong cây, không phải quyền; membership là nơi duy nhất mô hình điều đó
  (`organizations` chỉ có nút và nhóm nút, không có người). Thêm hàm vào trait có sẵn thay vì trait mới: module dùng đã
  khai `optional::<dyn PermissionHolders>`, không phải khai thêm. `members` không có cài mặc định trên trait: mặc định "không hỗ trợ" để bên cung cấp quên
  cài vẫn biên dịch, lỗi chỉ lộ lúc chạy; 0.x không giữ tương thích nên bên cài ngoài repo thêm hàm là đủ. Truy vấn: kiểm nút (closure) rồi một câu trang trên
  `auth_user` theo id, lọc bằng câu con membership: `IN` cho nút thường (đọc tập khớp theo
  `auth_user_role_org_user_idx`, auth m0009), `EXISTS` tương quan (`Col::exists_in` của kernel, tra từng tài khoản của
  trang qua index `(tenant_id, user_id, …)`) ở gốc và ở nút có ≥ 1000 membership còn lại sau cursor (một câu dò tối đa
  1000 dòng index); câu con chặn thêm `user_id` theo cursor. Cả nhánh dùng câu con closure không kèm `OR` chính nút
  (nút đã có dòng closure của chính nó) để Postgres giữ index.
  Vì (đo bằng `auth.bench_seed`, mọi tài khoản ở gốc, quét hết theo trang 50, máy cloud 4 CPU, 16/12/2026): chỉ `IN`
  thì SQLite dựng lại cả tập câu con mỗi trang (`LIST SUBQUERY`, quét hết thành bậc hai), Postgres ghép merge quét
  membership từ đầu — 30k: SQLite 7,2–7,9 s, Postgres sau `ANALYZE` 2,2–2,7 s; 100k: SQLite 83 s (40 ms/trang),
  Postgres 1,9–8,7 s. Chỉ `EXISTS` thì nút 5 người trong khách 100k chậm (mỗi trang đi qua gần cả khách; kiểm độc lập
  đo SQLite 25 ms so với 0,04 ms của `IN`). Cách hiện tại: 30k SQLite 1,0–1,1 s / Postgres 0,66–0,69 s; 100k SQLite
  3,4 s (1,6 ms/trang) / Postgres 1,8–2,2 s (0,8–1,0 ms/trang); nút 5 người trong khách 100k: SQLite 0,5–0,75 ms,
  Postgres 1,6–2,2 ms một trang. Lượt quét hết bằng `EXISTS` đi qua mỗi tài khoản một lần (tuyến tính).
  Giới hạn: gốc ít thành viên trong khách lớn (mọi người xếp ở nút con) vẫn `EXISTS`: trang đầu đi qua gần cả khách
  (tuyến tính, một lần). Nút đông thêm câu dò mỗi trang (~2 ms ở 1000 dòng), giữ có chủ ý: con trỏ trang là của kernel,
  không mang được trạng thái "nút đông", câu dò rẻ hơn rủi ro chọn sai đường (25 ms / trang với `EXISTS` cho nút ít
  người). Câu dò đếm cả membership của tài khoản đã khoá / người dùng cuối / tài khoản dịch vụ, giữ có chủ ý: lọc trạng
  thái trong câu dò phải ghép `auth_user` từng dòng, nặng hơn đúng ở nút đông; đếm thừa chỉ làm đi `EXISTS` (kết quả vẫn
  đúng, tuyến tính).
- **Quy ước permission danh sách quản trị:** `<module>.<việc>.read` (vd `auth.users.read`) riêng cho danh sách / xem của
  quản trị; `manage` không đủ để đọc (người chỉ có `manage` bị 403) ở users, end-users, roles, memberships. Chỗ module
  nhận cả hai (`require_any(read, manage)`: OAuth grants, SCIM, delegations, passkeys, guardrails) thì nêu ở tài liệu
  handler.
- **Phân quyền quản trị người dùng chốt ở service `UserAdmin`**; REST và MCP gọi chung, không kiểm riêng ở handler.
- **Nhân sự xoá được tài khoản người dùng cuối** (22/12/2026, do AI chọn): `DELETE /auth/end-users/{id}`, tool
  `auth.delete_end_user`, cùng permission `auth.end_users.manage` với đổi / khoá nhưng phải giữ ở nút gốc, đòi step-up, agent cần người duyệt, đi
  cùng đường với tự xoá (`UserService::delete`). Vì: người gửi yêu cầu xoá bằng giấy hay trực tiếp không tự đăng nhập xoá.
  Căn cứ: Luật 91/2025/QH15 Điều 4 khoản 1 (quyền xoá; do AI rà, nguồn ở mục "Căn cứ và phạm vi", chương Dữ liệu cá nhân).
- **Xoá tài khoản dọn cả lời mời gửi tới email ĐÃ xác minh của người đó** (và lời mời họ đã nhận), mã đồng ý và phiên "xem
  như" (22/12/2026, do AI chọn). Vì: email chưa xác minh chỉ là lời khai; xoá theo nó thì ai cũng huỷ được lời mời của
  người khác bằng cách đăng ký rồi tự xoá. Giới hạn: tài khoản chưa xác minh thì lời mời còn chờ ở lại tới hạn dọn.
- **Xoá tài khoản người khác và mở lại tài khoản bị vô hiệu đòi step-up.**
- **Ngôn ngữ mail của tool MCP** = tham số `language` → locale người gọi → `en`, như REST.

### API key

- **Quyền key = permission của key ∩ quyền HIỆN TẠI của chủ**, cộng rào nút của key; không có key "mọi quyền"; mọi key có
  hạn; `allowed_ips` kiểm cho mọi REST và MCP.
- **Tạo / xoay key chỉ bằng phiên**, kèm chứng minh lại; API key chỉ thấy / thu hồi chính nó, token OAuth không key nào.
  Vì: access token hay key bị lấy cắp không được đúc key sống lâu hơn nó.
- **Key "chỉ bản ghi đã chọn"** (như token chi tiết của GitHub): `records` lúc tạo lưu thành chia sẻ cho key; key chỉ với
  tới bản ghi chia cho nó VÀ chủ còn với tới. Đóng khi không chắc: mọi đường không xét chia sẻ (`check`, `scope`,
  `default_unit`, SSE, tìm kiếm, bản chụp `bounded_by`) từ chối permission của loại đó. `Principal::grant_map()` trả
  grant thô của role, KHÔNG áp rào nút hay rào bản ghi: module lọc bằng nó phải tự áp (nên dùng `check` / `scope`).
  Giới hạn: đóng theo TÊN permission, nên permission của quan hệ còn gác thứ khác thì key mất luôn thứ đó — giữ có chủ
  ý: đóng theo loại bản ghi cần mọi đường kiểm (`check`, `scope`, SSE, tìm kiếm…) mang loại bản ghi, sửa toàn kernel và
  module; đóng theo tên an toàn (thiếu quyền chứ không lộ), cần quyền khác thì tạo key thứ hai. Loại không khai chia sẻ
  không bị rào (thu hẹp bằng danh sách permission của key).
- **Duyệt key** (`auth.api_keys.require_approval`, mặc định tắt): người có `auth.api_keys.approve` duyệt, chỉ bằng phiên,
  có step-up, không tool MCP; key người đó tự tạo chỉ chạy ngay nếu phiên qua được step-up như khi duyệt. Tính năng gói
  `auth.api_keys` kiểm khi tạo, duyệt và mỗi lần dùng.
- **Tài khoản dịch vụ** (`/api/v1/auth/service-accounts`): một dòng `auth_user` có `kind = service` — không email, không
  mật khẩu, realm `staff`, không đăng nhập; dùng lại role, membership, rào key, audit. Không bảng riêng, không sửa
  `Principal`. Quản lý toàn khách (`auth.service_accounts.read` / `.manage`), giới hạn nhánh bằng membership + rào key.
  Vì: chủ dự án duyệt phương án "một dòng người dùng có loại" để không nhân đôi phân quyền. (chủ dự án, 12/12/2026)
- **Key của tài khoản dịch vụ luôn loại `service`, và chỉ nó**: người thật xin `service` → 422
  `auth.api_key_kind_reserved`; key `service` cũ của người thật đổi thành `human` (migration `m0003_service_accounts`).
  Nên `actor_kind == service` ⇔ tài khoản dịch vụ (audit, `privacy` dựa vào). AI agent dùng key `agent` của người để vẫn
  bị duyệt lệnh. Tạo key: phiên + step-up + người tạo bao trùm quyền tài khoản dịch vụ, permission key ⊆ quyền cả hai —
  kiểm lại dưới khoá bằng quyền LÂU DÀI của người tạo (role kích hoạt tạm không tính; người có membership có điều kiện
  bị từ chối `auth.service_account_key_conditions`); không `records`; không có tool MCP tạo key.
  Key ghi tên permission, độ sâu theo tài khoản dịch vụ lúc dùng (nới role của nó thì key nới theo) — như mọi key
  (quyền key = permission của key ∩ quyền HIỆN TẠI của chủ). Vì: chụp độ sâu lúc tạo phải lưu bản đồ grant cho từng key
  và chạy hai luật song song; nới role của tài khoản dịch vụ đã đòi người gán bao trùm, step-up (role rủi ro cao), audit.
- **Giới hạn tài khoản dịch vụ**: không giữ role `admin` hay role đòi MFA (422 `auth.service_account_role_not_allowed`);
  không tính ghế `auth.members`, trần cố định 50 mỗi khách (đếm dưới khoá role toàn quyền); không cột chủ sở hữu; không
  tính vào admin cuối / `TenantAdmins`; khoá hay xoá thu hồi mọi key trong cùng transaction.
  Bật `requires_mfa` cho role tài khoản dịch vụ đang giữ: 409 `auth.role_held_by_service_account`.
  Gộp khách đưa khách nhận quá 50 thì `auth` từ chối cả lượt (`RelocationCheck`: kế hoạch, lúc bắt đầu, cuối bước đóng
  băng) với 409 `auth.merge_service_account_cap` nêu số phải xoá. Vì: bỏ bớt lặng lẽ thì mất key và quyền; để vượt thì
  khách giữ hơn mức máy chủ hứa.

### Rate limit, throttling, địa chỉ client

- **Rate limit HTTP tự viết** (GCRA, không `tower_governor`), ba tầng: theo địa chỉ (600/phút, burst 60) → 429
  `rate_limited`; theo API key; theo khách (gói `kernel.api_rate_per_minute` hay env) → 429 `tenant_rate_limited`.
  `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` đếm chung qua `kernel_throttle`, database lỗi thì cho qua. Chi tiết: doc
  `crates/kernel/src/http/rate_limit*.rs`, `tenant_rate_limit.rs`.
  Vì: tầng khách chỉ đếm người đã xác thực, nên người ngoài không rút cạn hạn mức của khách; nhân sự nền tảng / quyền
  hỗ trợ không tính, để còn hỗ trợ khách đang chạm trần. Lô ghi `/kernel/sync/batch` và GraphQL tính từng lệnh / field
  ở cả ba tầng (mô hình mối đe doạ 04/12).
- **Bộ đếm `Throttle`** (`autoxide_kernel::throttle`, bảng `<module>_throttle`): một câu `INSERT … ON CONFLICT DO UPDATE …
  RETURNING count` (chủ dự án); đếm trước rồi xét; lượt bị chặn chỉ một `SELECT` không khoá dòng. Khoá đếm lưu HMAC
  theo khách (bản sao bảng không dò ngược IPv4 / số điện thoại); job worker tự dọn mọi bảng `*_throttle`.
- **Khoá theo địa chỉ** chỉ dựng bằng `throttle::address_key` (một IPv4, khối /64 IPv6); nơi cần gom rộng hơn gom trước khi gọi (đăng nhập IPv6 /56, form công khai IPv4 /24); gate `address-key`, ngoại lệ
  ghi `// address-key: <lý do>`. Không module nào lưu IP thô: dùng `ip_hash` (`fingerprint` / `bucket`).
- **Login throttling:** đếm sai theo cặp email + khối địa chỉ (IPv4 một địa chỉ, IPv6 /56; 5 lần / 15 phút) cộng trần
  ×10 cho cả email; mật khẩu hiện tại, mã MFA đếm theo tài khoản. Lượt tách khỏi khoá: lần thử chưa xong còn giữ lượt thì
  `auth.login_busy` (thử lại sau), không phải `auth.login_throttled`. Mạng đã đăng nhập đúng cho email đó trong 30
  ngày bỏ trần theo email (gắn với mật khẩu hiện tại: đổi mật khẩu thì mất dấu). Tài khoản bị vô hiệu đăng nhập bằng
  mật khẩu trả cùng `invalid_credentials`. Vì: người lạ chỉ khoá được cặp của chính họ, trần email vẫn chặn đoán phân tán.
- **Đăng nhập sai để lại dấu vết gắn tài khoản** (OWASP ASVS 5.0 V16.3.1): mỗi lần sai mật khẩu với tài khoản có thật ghi
  event `auth.sign_in_failed` (`after.locked`), lần sai bật khoá ghi thêm `auth.login_throttled` (`after.scope`
  `network` / `account`, một lần mỗi khoá); log có `user_id`; số đo `auth_login_failures_total{reason}` với `reason`
  ∈ `wrong_password`, `throttled`, `busy`. Event ghi trên task riêng SAU khi trả lời: transaction ghi thêm chỉ cho tài
  khoản có thật thì thời gian trả lời lộ email nào đã đăng ký. Email lạ: chỉ log không email và số đo, không event (không có tài khoản để
  gắn; người lạ không đẻ được dòng event tuỳ ý — số event bị chặn bởi chính trần lần sai). Response không đổi. Ghi
  event lỗi thì chỉ log. Lần gõ lúc đang khoá chỉ có log + số đo `auth_login_failures_total{reason=throttled}` (event
  `auth.login_throttled` đã ghi lúc khoá bật). Vì: lúc khoá, lần gõ không bị giới hạn số lần; ghi event mỗi lần thì kẻ
  tấn công đẻ dòng audit không giới hạn.
- **Địa chỉ client** giải một lần mỗi request (`ClientInfo` / `ClientIp`); sau proxy dùng `AUTOXIDE_HTTP_CLIENT_IP_HEADER`
  + `AUTOXIDE_HTTP_TRUSTED_PROXIES` (nên dùng hơn `_TRUSTED_PROXY_COUNT`). `X-Forwarded-Host` chỉ đọc từ dải tin cậy.

### Khoá và secret

- **Khoá gốc `AUTOXIDE_SECRET_KEY`** (≥ 32 ký tự, từ chối mẫu `change-me…`) bắt buộc khi URL công khai là `https://` hay
  `AUTOXIDE_TENANCY_MODE=multi` (mô hình mối đe doạ 04/12); máy phát triển không đặt thì sinh, lưu `kernel_secrets`, cảnh
  báo. Module chỉ dùng `derive(purpose)`; tên module `kernel`, `antispam` dành riêng.
  Vì: khoá nằm trong database thì đi theo mọi backup.
- **Secret lưu database** mã hoá AES-256-GCM qua `ring` (`Sealer`), trong cột module khai bằng `Relocation::sealed`
  (cả bảng ở lại khi tách / gộp). Khoá gốc cũ (`_PREVIOUS`, khoá tự sinh còn trong database khi đã đặt biến môi trường)
  vẫn mở (`Sealer`, KEK) và vẫn kiểm (`SecretKey::verification_keys[_for]`: token form, link ký của `files`, định danh
  webhook nhà cung cấp, blind index) tới khi bị bỏ; ký luôn bằng khoá hiện tại. Danh sách khoá cũ đọc một lần mỗi tiến
  trình (đường nóng không thêm truy vấn). Link bản xuất là token ngẫu nhiên lưu mã băm, không phụ thuộc khoá gốc.
  Giới hạn: đổi khoá gốc làm dấu IP, bộ đếm throttle bắt đầu lại.
- **Xoay khoá gốc đi trọn bằng `autoxide secrets reseal`** (`SecretKey::reseal_stored`): kernel niêm phong lại mọi cột đã
  khai (mọi module, cả cài đặt secret của khách) và URL placement, ở mọi database, lô 200 dòng chưa mang dấu khoá hiện
  tại, mỗi dòng chỉ ghi khi giá trị chưa đổi từ lúc đọc (chạy lại / chạy song song / chạy khi máy chủ phục vụ đều an
  toàn). Giá trị không khoá nào mở → dừng, `kernel.reseal_unknown_key` / `kernel.reseal_unreadable` nêu bảng.cột và dòng.
  Lượt quét trọn và thành công (không lỗi, không lượt dời khách nào chen vào) và dò lại sau lượt quét không còn giá trị
  nào của cột đã khai mang khoá khác (máy chủ còn khoá cũ ghi sau con trỏ, dòng đổi dưới lượt quét — còn thì báo chỗ,
  không đánh dấu) mới đánh dấu nghỉ mọi khoá gốc cũ
  (`kernel_secrets` của database điều khiển, dòng `root_key_retired:<HMAC của khoá>`, không lưu khoá): khoá cũ vẫn mở /
  kiểm được thứ nó làm từ `_PREVIOUS`, chỉ không được làm khoá hiện tại nữa — tiến trình có khoá hiện tại mang dấu từ
  chối mọi việc dùng khoá (`kernel.secret_key_retired`; `serve` từ chối khởi động, `doctor` báo lỗi, `reseal` và
  `remove-generated-key` cũng từ chối; `reseal` liệt kê khoá đã cho nghỉ). Kiểm một lần mỗi
  tiến trình, chung cho mọi `SecretKey` dựng từ cùng cấu hình, đọc từ kết nối thấy bản commit mới nhất: máy chủ đang
  chạy từ trước giữ khoá tới khi khởi động lại (trình tự: đổi khoá ở mọi máy, khởi động lại, rồi `reseal`; giá trị lọt
  bằng khoá cũ thì báo cáo khoá cũ bắt được, chạy lại `reseal`). Quay lại khoá đã nghỉ là bước riêng có chủ đích
  (`autoxide secrets reinstate-key` gỡ dấu, rồi `reseal`), `reseal` với khoá hiện tại đã nghỉ bị từ chối trước khi ghi:
  shell còn biến cũ không lặng lẽ niêm phong lại bằng khoá cũ. Mọi lần đổi dấu giữ trước một dòng chung
  (`root_key_retired`) trong transaction ghi, `reseal` không đánh dấu khi khoá hiện tại của nó vừa bị đánh dấu
  (`kernel.reseal_superseded`): hai lượt đổi chỗ khoá không bao giờ cho cả hai khoá nghỉ.
  Giới hạn: `AUTOXIDE_MIGRATE_ON_START` chạy migration schema trước bước kiểm khoá của `serve` (schema không cần khoá);
  bước dữ liệu cần khoá thì từ chối cùng lỗi, không ghi là đã chạy, chạy ở lần khởi động sau với khoá đúng. Giá trị máy
  chủ khoá cũ ghi đúng lúc giữa lần dò lại và lúc đánh dấu vẫn lọt (khoá cũ ở `_PREVIOUS` vẫn mở được, báo cáo khoá cũ bắt
  được): chặn hẳn cần khoá mọi lần ghi giá trị niêm phong, không đáng trên đường nóng.
  Rồi báo từng khoá `_PREVIOUS` còn được cần ở đâu (`SecretKey::previous_key_uses`, cùng cách quét dấu `key_id` với việc
  gỡ khoá tự sinh); chỉ gỡ khoá cũ khi lệnh báo hết cần.
  Vì: module không phải viết task riêng (một cách làm; module ngoài repo khai cột là đủ), quét dấu bắt cả giá trị ngoài
  cột đã khai (payload token ngắn hạn, module quên khai).
  Giới hạn: thứ dẫn từ khoá gốc mà không mang `key_id` không đếm được — blind index (`privacy` chủ thể / yêu cầu,
  `recipient_hash` của `mail`), token huỷ nhận, URL webhook nhà cung cấp, link ký: module tra / kiểm bằng mọi khoá của
  `verification_keys[_for]`, lệnh nêu rõ những thứ này, người vận hành giữ khoá cũ ít nhất bằng hạn chúng phải khớp.
- **Gỡ khoá gốc tự sinh khỏi database** sau khi đặt `AUTOXIDE_SECRET_KEY`: lệnh riêng `autoxide secrets
  remove-generated-key`, qua `SecretKey::retire_stored_key`; `secrets reseal` / `keys rotate-kek` chỉ nhắc. Không tự gỡ
  ở cuối lệnh khác: blind index, link huỷ nhận, URL webhook làm bằng khoá đó không đếm được, gỡ là chúng hết khớp —
  người vận hành tự chọn lúc. Chỉ xoá khi kiểm được không còn gì cần nó:
  quét mọi cột chữ của mọi database (điều khiển + mọi placement có URL riêng, cả giá trị lồng JSON) tìm
  `sealed:v1:<id>:` / `kek:v1:<id>:` của khoá dẫn xuất từ khoá cũ, và mọi file trong kho khoá; còn thì
  `kernel.stored_root_key_in_use` nêu bảng.cột / file và số lượng, khoá ở lại. Xoá thì ghi dấu
  `signing_key_retired` trước, xoá đúng giá trị vừa kiểm sau; có dấu mà thiếu biến môi trường thì không sinh khoá mới
  (`kernel.secret_key_required`). `doctor` cảnh báo khi khoá vẫn còn.
  Vì: khoá nằm trong database thì đi theo mọi backup và bản sao; kiểm theo dấu `key_id` không cần module khai gì
  (module ngoài repo cũng được tính). Quét toàn bộ chỉ chạy ở lệnh vận hành. Máy chủ chưa đặt biến môi trường mà vẫn
  chạy cùng lúc có thể mã hoá bằng khoá cũ đang giữ trong bộ nhớ — vì vậy yêu cầu đặt trên mọi máy chủ trước. Khoá
  của khách đã ghi nhận phải có file trong kho khoá của lệnh (thiếu kho / thư mục chưa gắn → từ chối); đang có lượt
  chuyển / tách / gộp khách (trước, hay chạy chen trong lúc quét: so số dòng và số dòng đã qua bước yêu cầu) →
  `kernel.stored_root_key_busy`; `secrets reseal` cũng từ chối như vậy.
  Giới hạn: giá trị băm có khoá không mang dấu `key_id` (định danh webhook nhà cung cấp, blind index của `privacy` /
  `mail`) không chặn việc gỡ: lệnh nêu chúng, định danh webhook phải dán lại.
- **Cây khoá dữ liệu lưu trữ** (`unstable::security`): KEK từ khoá gốc → tenant key ngoài database (`KeyProvider`,
  mặc định file trong `AUTOXIDE_KEY_STORE`, không bao giờ đè) → khoá dữ liệu `kernel_data_keys`. Kho thiếu / khác khoá
  → `db.tenant_key_missing`, không sinh lại; không tạo lười (provision khách hay `autoxide keys init`). Kho có bit quyền
  "other" → từ chối khởi động; bit nhóm chỉ `doctor` báo (Kubernetes `fsGroup`). Chi tiết: doc `security/keys*.rs`.
  Mỗi lần khởi tạo khoá cho khách mà kho đã có khoá thì giữ khoá, đổi phiên bản (`KeyVersion`; mặc định: bọc lại file);
  huỷ khoá phải nêu phiên bản, kho so rồi xoá trong một bước (29/12/2026, do AI chọn). Vì: ID khách được dùng lại khi tách
  lại nhánh, lệnh huỷ chạy muộn (máy treo, kho bận) không được xoá khoá của khách sau; so dấu vân tay không đủ vì khách sau
  nhận đúng khoá cũ. Chờ khoá của kho (`.lock`) tối đa 10 giây rồi báo lỗi.
  Lượt tách nhận lại khoá ở đích trước khi chép: khoá đã ghi nhận ở đó đổi phiên bản, hay bị thay khi kho không còn nó
  (khách mới chưa từng phục vụ, không mất dữ liệu). `keys init` giữ lease của khách trong lúc tạo, nên bị từ chối
  (409 `tenant_provisioning_busy`) khi khách đang bị xoá hẳn. Tạo khoá dữ liệu luôn hỏi lại kho, vì khách có thể đã nhận
  khoá mới ở máy chủ khác. Huỷ khoá dọn cả file tạm mà tiến trình chết để lại.
  Giới hạn: máy chủ khác còn dùng khoá dữ liệu đã đọc tới `ACTIVE_TTL` (60 giây) sau khi khách bị xoá.
- **Khoá nghỉ** bọc với AAD gồm việc nghỉ + `retired_sequence`; chỉ mở bằng đúng AAD các cột của dòng nêu (sửa tay
  `retired_at` / `retired_sequence` thì khoá không mở, mã `kernel.data_key_unreadable`). Kiểm chuỗi audit (doctor, job,
  API) coi khoá chuỗi / khoá ký checkpoint không mở được là chuỗi `broken` kèm lý do, không phải lỗi; job không ký được
  kết quả thì lưu kết quả không ký (đọc lại vẫn báo `broken`). Thiếu kho khoá, khoá khách chưa khởi tạo,
  `db.tenant_key_missing`, `kernel.data_key_unreadable`, `kernel.secret_key_required` / `_retired` trả 500 có mã ổn định
  (REST và MCP trả nguyên mã, chỉ lỗi nội bộ không mã bị che), không phải 503: lỗi cấu hình / dữ liệu phía
  máy chủ, gọi lại không tự khỏi (503 chỉ cho lỗi tạm thời, RFC 9110 mục 15.6.4); người vận hành khôi phục dòng / kho khoá; cách bọc lạ (`wrapped_with`) vẫn là lỗi nội bộ (bản mới hơn có thể thêm cách bọc). Chuỗi audit từ chối chữ ký khoá nghỉ sau mốc. Xoay khoá
  chuỗi chỉ bằng `audit.rotate_chain_key` khi không máy chủ nào ghi (`ACTIVE_TTL` = 60 s).
  Giới hạn (chỉ checkpoint neo ra ngoài bắt được): kẻ có khoá nghỉ bị lộ + quyền ghi database cắt chuỗi về ≤ mốc,
  băm lại `v1`, ký đầu chuỗi với `v2_from` mới.
- **Xoá khách = crypto-shredding** (`TenantAdmin::erase` huỷ tenant key). Backup kho khoá giữ không lâu hơn hạn phải
  xoá; khôi phục cần backup kho khoá mới bằng hoặc hơn backup database. Xoá theo chủ thể: giá trị + blind index.
  **Khoá của bảng giữ lại**: module khai purpose bằng `Manifest::retained_keys` (phải có `retained_tables`; chỉ purpose
  của chính nó `<module>.…`, ngoại lệ `kernel.<module>_…` vì khoá chuỗi audit đặt tên vậy từ trước); trước khi
  xoá dòng và huỷ tenant key, `erase` bọc lại các DEK đó bằng khoá bản cài (`kernel_data_keys.wrapped_with =
  'installation'`, migration `m0007_retained_data_keys`, cùng AAD) và chỉ giữ chúng; DEK khác của khách bị xoá. Module
  tự bỏ khoá khi hết dòng giữ lại (`DataKeysOn::discard`). Bọc lại lỗi hay còn khoá chưa bọc lại (kiểm trong
  transaction xoá) → dừng trước khi xoá dòng của khách. Câu đầu transaction xoá đánh dấu `kernel_tenant_keys` đã huỷ;
  tạo DEK bọc bằng tenant key cập nhật cùng dòng đó trước mọi câu khác (đòi chưa huỷ), nên hai bên nối đuôi trên cả hai
  database (Postgres READ COMMITTED không còn khe giữa lúc đếm và lúc commit). Báo cáo `tables` lấy từ số dòng mỗi câu
  xoá thật sự xoá, không đếm trước.
  Vì: dòng luật bắt giữ (Luật Kế toán 88/2015/QH13 Điều 41) có thể chứa giá trị mã hoá; đơn giản nhất là đổi khoá bọc
  tại chỗ, không thêm "retention key" hay kiểu khoá mới. Giới hạn: giá trị đó mở được bằng khoá bản cài tới khi module bỏ.

### Chống spam

- **`SpamGuard` hai pha** (module nội bộ `antispam`): người lạ không bao giờ biết kết luận (`Discard` / `Quarantine`),
  nên mọi thứ trả lỗi (token, đề) xét trước bẫy, token đã dùng và giới hạn; nonce giữ 25 giờ bất kể cấu hình;
  ALTCHA PoW v2 tự viết (crate `altcha` kéo bản cũ `hmac` / `sha2`), bật bằng `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`,
  widget ghim `altcha@3.5.0`. Chi tiết: doc `security/antispam/`.
- **Form công khai của `auth`** (đăng ký, quên mật khẩu, link đăng nhập, nhận lời mời): `AUTOXIDE_AUTH_ANTISPAM`, mặc
  định tắt để người tự cài chạy được ngay; chống bot thật cần thêm ALTCHA. Token giữ một lần (`claim`) trước việc nặng
  (hash mật khẩu) (chủ dự án, 09/12/2026).
- **Giới hạn form `auth`:** theo khối IP (30 / giờ) → 429 `auth.form_rate_limited` + `Retry-After`, không bỏ im lặng
  như kernel vì người thật cần biết phải chờ; đếm trước khi tra tài khoản nên không lộ email. Luôn giới hạn theo mạng
  (IPv4 /24, IPv6 /64) và theo email (mặc định 10 / giờ / form, `AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR`), kể cả khi
  `AUTOXIDE_AUTH_ANTISPAM` tắt. Giới hạn (giữ có chủ ý): người lạ làm chậm mail của chủ hộp thư tới hết giờ. Vì: trần
  theo người nhận mà ai cũng gửi được email người khác thì luôn bị người lạ dùng hết; bỏ trần thì hộp thư nạn nhân bị
  dội thư; tách khoá theo (email, mạng) chỉ buộc kẻ phá dùng thêm vài dải /24 (botnet, IP cloud) mà mỗi request thêm một
  lần ghi. Tác hại có trần: chờ ≤ 1 giờ (`Retry-After`), người thật vẫn vào bằng phiên đang mở, passkey hay OIDC.

### Truy cập xuyên khách

- **Nhân sự nền tảng vào khách** chỉ bằng lần cấp có thời hạn (`auth_support_grant`, ≤ 72 giờ): `support` hay
  `legal_request` (bắt buộc số văn bản), lý do; header `Autoxide-Tenant`. Event ghi vào outbox của khách được vào và nền
  tảng; lần cấp hết hạn giữ làm bằng chứng. API key, người mua không vào. Khách thu hồi được `support`, không
  `legal_request`.
- **Khách duyệt từng lần:** chế độ `disabled` / `per_request` (mặc định) / `standing` ở `auth_support_policy` của khách,
  chỉ phiên của người trong khách có `auth.support_access.manage` ở gốc + step-up đổi được. `legal_request` hiệu lực mọi
  chế độ; `support` chỉ khi `Policy::admits`. `enter` kiểm chế độ mỗi request nên lỗi dọn dẹp không mở cửa.
  Tách / gộp không mang chế độ theo (`ephemeral`): gộp giữ chế độ của khách nhận, kể cả khi còn ở mặc định — chế độ nới
  của khách bị gộp không mở cửa vào khách nhận.
  Vì: cài đặt theo khách của kernel không đòi chủ khách — nhân sự nền tảng tự đặt hộ được.
- **Bất biến lần cấp:** người xin / cấp tự có mọi permission của role, không tự cấp cho mình; lần cấp chốt bộ
  permission lúc cấp (sửa role không mở rộng), lần từ yêu cầu còn giao với quyền hiện tại của người xin. Người duyệt cần
  `auth.support_access.approve` ở độ sâu `tenant` + step-up; yêu cầu do module tạo chỉ người vào trực tiếp khách quyết
  (`kernel.approval_members_only`); API key, client OAuth không quyết được (MCP `decide_approval` chỉ bằng phiên).
- **Phạm vi `read`:** chỉ permission `risk = read`, mọi lệnh ghi REST / MCP → 403 `read_only_access` trước handler.
- **Giữ kín (`withhold_notice`)** chỉ cho `legal_request`, buộc `read`: ẩn lần cấp và event với khách tới khi nền tảng
  gỡ; `Principal::concealed` bỏ qua nhật ký request, `kernel.sensitive_data_read`, "online / đang gõ". Chỉ dựng cơ chế,
  không mặc định giữ kín.
  Căn cứ: do AI rà 03/12/2026, chưa tra được văn bản quy định trường hợp được giữ kín và thời hạn.
  `auth.support_access_requested` báo đúng người duyệt được: người giữ `auth.support_access.approve` ở gốc của khách
  (`PermissionHolders`, `not_inherited`, như nhắc hạn của `privacy`); không có bên tra hay không ai giữ thì quản trị
  viên của khách nhận thay.
- **Event hỗ trợ tới khách qua outbox khách nền tảng:** cấp, lần vào đầu, thu hồi (bởi nền tảng), hết hạn, gỡ cờ giữ
  kín (`auth.support_access_disclosed`, chỉ ở khách nền tảng) ghi vào outbox khách nền tảng cùng transaction với việc
  đó; subscriber `support::relay` của `auth` ghi bản cho khách đích (gỡ cờ thành `auth.support_access_granted`), bỏ qua
  khi payload `withhold_notice = true` và event không ở khách nền tảng (bản đã chuyển không chuyển lại). Khách tự thu
  hồi (từng lần cấp, hay mọi lần khi chuyển `disabled`) cũng đi đường này. Vì: database khách có thể khác database nền tảng, không chung được
  transaction; ghi thẳng sau commit thì lỗi lúc đó mất event. Dispatcher giao ít nhất một lần: khách có thể nhận trùng
  (bên nhận chịu được nhận lại), không mất.
  Giới hạn (cần kernel): bản ở khách mang `occurred_at` lúc chuyển và không có nguồn request (IP, request id) — bản ở
  khách nền tảng giữ đủ; giao lại sau khi khách đã commit tạo bản trùng với id event mới. Sửa cần `Outbox` cho subscriber
  ghi kèm nguồn / thời điểm của event gốc và id cố định (`record_once` đang `pub(crate)`) — đã báo điều phối.
- **"Đăng nhập thay" chỉ là "xem như", chỉ đọc** (`POST /auth/view-as`, step-up), người dùng cấp phép: người mua tạo mã
  đồng ý; nhân viên — người xem bao trùm mọi quyền, không ai xem chủ khách; nhân sự nền tảng chỉ qua `support`. Token
  ký bằng khoá dẫn riêng `auth.view_as_token`, để bản cũ chạy song song lúc nâng cấp không đọc thành access token
  thường. Chi tiết: doc `modules/auth/src/view_as.rs`.
  Người bị xem nhận thư bảo mật lúc phiên mở (người xem là nhân sự nền tảng thì thư nói "bộ phận hỗ trợ"), vì nhân
  viên bị xem không cần đồng ý.
  Mỗi request của phiên xem mang `in_view_session` (nhật ký request ghi `view_session_id`, response có header
  `Autoxide-View-As`); thư báo nêu mã phiên, từng thao tác tra trong nhật ký theo mã đó — không thư cho mỗi request,
  để không ngập hộp thư người bị xem.
  Giới hạn: step-up khách đánh dấu cho GET không đòi lại trong phiên xem.
- **Nhật ký request theo đường vào:** `kernel_request_log` ghi `access` (tên `AccessPath`), `access_id` (lần cấp hỗ
  trợ / uỷ quyền) và `view_session_id` (phiên "xem như", `Principal::in_view_session`); lọc `access_id` /
  `view_session_id` ở `GET /api/v1/kernel/devtools/requests` và tool `kernel.request_log`. Request có đường vào khác
  `direct` hay đang xem như luôn ghi (REST và tool MCP), kể cả lần đọc mà `AUTOXIDE_REQUEST_LOG_READS` bỏ; response
  đã xác thực của phiên xem mang `Autoxide-View-As: <phiên>`. Client OAuth ghi `direct`, grant ở `api_key_id`.
  Vì: khách truy được từng thao tác của từng lần cấp / phiên xem; hai cột vì nhân sự "xem như" qua lần cấp `support`
  có cả hai.
  Mỗi field GraphQL và mỗi lệnh của lô `/kernel/sync/batch` có một dòng của riêng nó (đường dẫn, trạng thái, mã lỗi của
  lệnh), ngoài dòng của request ngoài. Lệnh của lô bị từ chối trước khi xác thực (giới hạn theo địa chỉ, theo API key) hay
  không chạy được (key hay `if_match` không gửi được thành header, lô hết giờ trước khi tới lượt) ghi theo người gọi lô.
  Hàng đầy: dòng thường bỏ ngay (`kernel_request_log_dropped_total`); dòng có đường vào khác `direct` / đang xem như
  chờ chỗ ở nền tối đa 5 giây, nhiều nhất 1000 dòng chờ cùng lúc (request không chờ), quá hạn / quá trần mới bỏ
  (`kernel_request_log_traced_dropped_total`, log cảnh báo). Vì: người ghi giải phóng 200 dòng mỗi `INSERT`; vài giây
  phủ một lần nghẽn qua, database kẹt hẳn thì không dồn task chờ vô hạn.
  Giới hạn: nhật ký kỹ thuật — giữ `AUTOXIDE_REQUEST_LOG_DAYS` ngày; bằng chứng lâu dài là event của lần cấp. Lần vào
  giữ kín không ghi.
- **Chặn ghi khi "xem như" / chỉ đọc ở kernel, ghi phụ ở service:** kernel từ chối mọi method ghi REST (trừ route khai
  `reads_only`) và tool MCP không `read_only` (`read_only_access`) trước handler. Ghi phụ trong một lần đọc (đánh dấu đã đọc, lần thấy cuối, đang
  online) do service bỏ khi `Principal::is_viewing()`; event kiểm toán (`kernel.sensitive_data_read`…) vẫn ghi, với
  người xem là người thật.
  Vì: kernel không phân biệt được ghi phụ với ghi cần cho lần đọc (vd event kiểm toán) ở tầng database.
- **Quyền tạm không tự kéo dài bằng chia sẻ bản ghi:** chia cho chính mình / role / nút của mình thì hạn không vượt
  hạn kích hoạt; membership có điều kiện IP / giờ → 403 `kernel.share_self_temporary`. Giới hạn hạn thay vì cấm để người
  đang kích hoạt vẫn làm việc được.
  Giới hạn: kết thúc kích hoạt sớm không rút ngắn chia sẻ đã cắt (cần cột đánh dấu ở `kernel_shares`, việc của kernel).
  Automation dùng được permission có điều kiện IP (không có địa chỉ để xét; khung giờ vẫn xét; tự chia sẻ vẫn bị từ
  chối): coi là không thoả thì mọi luật của người bị giới hạn IP ngừng chạy; luật chỉ tạo / sửa được từ request có điều
  kiện thoả và chạy trên máy chủ, không từ mạng lạ.
- **Xuất dữ liệu, tạo sandbox khách khác** cần đã vào khách đó; mỗi lần ghi event vào outbox của khách bị xuất.
  Xuất dữ liệu kiểm trạng thái phục vụ của khách (`tenant_suspended` / `tenant_maintenance` nếu không), trừ nhân sự nền
  tảng đã vào khách đó được xuất khách tạm khoá (để trả dữ liệu trước khi xoá); `maintenance` / `moving` thì không ai
  xuất được. Link tải của khách tạm khoá bị chặn ngay từ bước tạo link (nhân sự vẫn tải bằng endpoint `content` có đăng
  nhập).

### OIDC và SCIM

- **OIDC trong `auth`, không thêm thư viện** (thư viện JWT kéo `rsa`, RUSTSEC mở): `id_token` chỉ `RS256` / `ES256`,
  không bao giờ `none` / `HS*`; gọi qua bộ lọc SSRF. `bind_browser` mặc định bật (callback phải gửi `browser_secret`);
  client không mang được secret thì gửi `false` rõ ràng. `private_key_jwt` để sau 1.x.
- **Liên kết theo email** chỉ khi email đã xác minh ở CẢ nhà cung cấp lẫn Autoxide, VÀ tài khoản là người mua / không
  permission / được người bảo lãnh nhà cung cấp bao trùm quyền; email chưa xác minh không tạo tài khoản. Vì: chặn chiếm
  tài khoản dựng sẵn và tự nâng quyền qua nhà cung cấp.
- **Liên kết tự gộp xét lại ở mỗi lần đăng nhập** (`auth_identity.by_owner = false`: gộp theo email, hay tài khoản do
  nhà cung cấp tạo): người bảo lãnh phải còn bao trùm mọi role tài khoản đang giữ (cả role chờ kích hoạt, lần cấp hỗ
  trợ), không thì 409 `auth.oidc_link_required`. Liên kết chủ tài khoản tự gắn (`by_owner = true`) không xét. Vì: tài khoản lên
  quyền sau khi gộp thì điều kiện lúc gộp không còn đúng; xét lúc đăng nhập phủ mọi đường lên quyền ở một chỗ.
  Giới hạn: liên kết có trước cột này tính là tự gộp.
- **Người bảo lãnh nhà cung cấp OIDC** (`configured_by`) là người đặt cả `issuer` lẫn `client_id`, hay người xác nhận rõ
  (`confirm_source`, đòi `If-Match` đúng phiên bản). Sửa trường khác không đổi người bảo lãnh; sửa làm mở rộng thêm mà
  không phải người bảo lãnh thì phải xác nhận. Người bảo lãnh rời đi thì tài khoản có quyền gắn bằng liên kết tự gộp
  không vào được bằng SSO tới khi có người xác nhận (khách bật `auth.sso_only` cần tài khoản khẩn cấp cho lúc đó).
- **Liên kết gắn với nơi phát danh tính** (`issuer` + `client_id` lúc tạo; `modules/auth/src/oidc/source.rs`): đổi một
  trong hai thì mọi liên kết của nhà cung cấp bị gỡ trong cùng transaction, lượt đang dở hết hiệu lực; response và event
  nêu số liên kết đã gỡ. Tự liên kết / tự đăng ký còn đòi cả dòng nhà cung cấp chưa đổi từ lúc callback đọc nó. Đổi `issuer` phải gửi lại `client_secret`. Vì: `sub` chỉ có nghĩa ở nơi đã phát nó. Đổi lại: đổi
  từ `organizations` sang directory riêng của cùng công ty cũng phải liên kết lại. Không thêm cột nơi phát vào
  `auth_identity`: bất biến "liên kết thuộc nơi phát hiện tại" giữ bằng khoá dòng nhà cung cấp là đủ.
- **Khách chỉ đăng nhập qua SSO** (`auth.sso_only`, đổi cần step-up): nhân sự (tài khoản người, realm `staff`) không mở
  phiên bằng mật khẩu, link email, passkey (403 `auth.sso_required`), không nhận thư đặt lại mật khẩu / link đăng
  nhập, không đặt mật khẩu bằng token phát trước đó; OIDC vẫn vào. Tài khoản khẩn cấp (break-glass) được miễn mọi
  điều trên; người dùng cuối không bị. Mật khẩu kiểm TRƯỚC chính sách: email lạ / mật khẩu sai vẫn cùng lỗi, không lộ
  ai là tài khoản khẩn cấp (đổi lại: lộ mật khẩu đúng hay sai với tài khoản không dùng mật khẩu được nữa). Vì: khách
  dùng IdP muốn khoá ở IdP là hết đường vào; không thì người bị khoá ở IdP vẫn đặt lại mật khẩu qua mail.
  Nhận lời mời ở khách đó tạo tài khoản không mật khẩu và không mở phiên; link đăng nhập bị từ chối trước khi tiêu.
  Giới hạn: phiên đang mở và API key, client OAuth đã duyệt vẫn chạy tới khi hết hạn / bị thu hồi; lượt chờ mã MFA mở
  ngay trước lúc bật chính sách vẫn hoàn tất được trong hạn của nó (vài phút); tắt IdP mà chưa đánh dấu tài khoản khẩn
  cấp thì chỉ người vận hành (CLI) gỡ được.
- **Đơn vị đã ngừng không nhận role mới**, bằng đường nào cũng vậy: gán tay, role mặc định của OIDC, luật ánh xạ SCIM.
  Lưu cấu hình trỏ vào đó: 403 `org_frozen`; lúc đồng bộ SCIM thì bỏ qua, role đã có giữ nguyên.
  Giới hạn: đơn vị mở lại thì role SCIM bị bỏ qua chỉ được thêm ở lần đồng bộ kế.
- **Báo trước khi hết hạn** (job `auth.expiry_notices`): key của tài khoản dịch vụ và token SCIM ra event
  `auth.api_key_expiring` / `auth.scim_token_expiring` một lần, trước 14 ngày (nửa đời nếu sống dưới 28 ngày). Key của
  người không báo: họ thấy hạn ở màn hình của mình, còn key dịch vụ và token SCIM hỏng thì hỏng cả hệ thống nối vào.
- **SCIM 2.0** với token riêng `axscim1_…`; lệch envelope chung có chủ đích (`application/scim+json`, OFFSET, lỗi SCIM)
  để tương thích Entra / Okta. SCIM không bao giờ ghi mật khẩu, MFA, passkey.
- **SCIM không mạnh hơn người chịu trách nhiệm:** token mạnh đúng bằng quyền HIỆN TẠI của người tạo; luật nhóm chỉ cấp
  khi cả người đưa vào nhóm lẫn người bảo lãnh tài khoản cấp được, còn lại chờ duyệt; người tạo luật ánh xạ phải cấp được
  role bằng quyền LÂU DÀI (quyền tạm, lần cấp hỗ trợ không đặt được). Chi tiết: doc `modules/auth/src/scim/`.
- **Uỷ quyền bền không sống lâu hơn quyền người tạo:** token SCIM, vai `configured_by` của OIDC thu hồi cùng
  transaction ở mọi đường khoá / lấy lại / xoá tài khoản (`user::revoke_durable_grants_in`); mở khoá không làm sống lại.
  Kết thúc mọi phiên (`DELETE /users/{id}/sessions`) giữ chúng, như API key: nó không khoá cửa vào (mật khẩu còn dùng
  được); cắt hết thì khoá tài khoản.
- **Chỉ tài khoản của chính khách tạo thứ sống bằng quyền của mình ở đó** (token SCIM, lời mời, bảo lãnh thành viên
  SCIM, nhà cung cấp OIDC): người vào bằng uỷ quyền / hỗ trợ nhận 403 `auth.home_account_required`. Vì: họ không có tài
  khoản ở khách đó, thứ họ tạo không bao giờ dùng được.
- **Trần SCIM PATCH** (`scim/patch.rs`): ≤ 1000 lệnh; mỗi request ≤ 1000 `members`, ≤ 100 `emails` và phần tử danh sách
  khác; kết quả ≤ 10 000 thành viên, ≤ 100 email; ngân sách duyệt 2 000 000 đơn vị (phần tử × mệnh đề bộ lọc, có trọng
  số theo byte chuỗi của phần tử và chuỗi hằng: đổi chữ thường Unicode tốn theo độ dài) và byte chép vào phần tử
  2 000 000; kiểm thân trước khi đọc database, áp ngoài transaction ghi (lần thử thứ ba dưới khoá). Vượt:
  `400 invalidValue`. Vì: thân 1 MiB đủ để một request giữ khoá / CPU hàng chục giây; Entra / Okta gửi vài trăm phần tử
  mỗi lệnh.

### OAuth cho MCP

- **Vai:** kernel là resource server (RFC 9728), `auth` là authorization server qua `access::AuthorizationServer`. Một
  issuer = `AUTOXIDE_HTTP_PUBLIC_URL`; đường ngoài resource không nhận token OAuth (fail-closed).
- **Việc chỉ dành cho phiên** (tạo / duyệt credential, duyệt grant, vào khách khác) kiểm `Principal::is_session()`, không
  bao giờ kiểm "không có API key". Hạn mức, khoá chống gọi trùng gắn `credential_id()`; principal OAuth luôn `agent`,
  không vào khách khác.
- **Client:** CIMD là đường chính; DCR deprecated, mặc định tắt (`AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION`), vì ai không đăng nhập cũng gọi được và mỗi lần ghi một client vào khách nền tảng. Chỉ public client, `authorization_code` + PKCE `S256`.
  Code / refresh token dùng lại → thu hồi grant, không ân hạn.
- **Refresh token OAuth đã xoay vòng bị gửi lại → cảnh báo người duyệt** (`auth.oauth_refresh_token_reused` + thư
  `security_mail.rs`): event ghi cùng transaction với lần thu hồi grant (`auth.oauth_revoked`, `refresh_reused`), chỉ
  khi chính lượt đó thu hồi (`revoke_in` trả `true`) — nhiều lượt dùng lại đồng thời ra một event. Event mang
  `grant_id`, `client_id`, `client_host`, `client_name`, không token; thư nêu tên client (chữ tự khai, qua `clip`) và
  host của `client_id` (`-` với client đăng ký động); tối đa một thư mỗi người mỗi giờ (khoá riêng). Client nhận
  `invalid_grant` y như token lạ.
  Gửi lại SAU khi grant đã bị thu hồi (người dùng, quản trị, khoá / "đăng xuất khắp nơi", mã dùng lại): thu hồi chép
  dấu vết refresh token còn hạn vào `auth_oauth_revoked_tokens` (m0010: băm, `grant_id`, `used`, `expires_at` = hạn của
  token; job `auth.cleanup` xoá khi hết hạn; không giữ khi thu hồi vì chính refresh token dùng lại — thư đã đi kèm).
  Token đã dùng gửi lại → cùng event, `after.already_revoked = true`, thư riêng ("ứng dụng đã bị thu hồi quyền"); token
  mới nhất (client hợp lệ chưa biết bị thu hồi) → không. Một cảnh báo mỗi grant: lượt có câu `DELETE` dấu vết xoá được
  dòng mới ghi event. Thu hồi commit ngay trước câu thu hồi của lượt gửi lại (`revoke_in` trả `false`) cũng đi đường này.
  Không cảnh báo: mã uỷ quyền dùng lại (client gửi lại lệnh đổi mã khi mạng chập chờn là chuyện thường, mã sống 60 giây).
  Thu hồi đúng lúc client đang làm mới: dấu vết đọc bằng `UPDATE … RETURNING` (khoá dòng token) nên không ghi "chưa
  dùng" cho token vừa xoay vòng; token đã đánh dấu dùng mà client không nhận được cặp mới (grant bị thu hồi trước khi
  cấp) được ghi lại "chưa dùng". Thư "đã thu hồi" có khoá giới hạn riêng (không đốt suất của thư dùng lại thật).
  Giới hạn (giữ có chủ ý): token đã hết hạn, grant thu hồi vì chính lần dùng lại, hay lần gửi lại thứ hai trở đi của
  một grant không ra thư mới — token hết hạn không dùng được nữa và dấu vết bị xoá theo hạn để bảng không phình; grant
  thu hồi vì dùng lại đã ra thư; thư thứ hai không cho người dùng việc gì mới. Gửi lại token đã dùng của grant đã thu
  hồi trước khi có m0010 cũng không (không có dữ liệu để dựng lại; tự hết sau tối đa `AUTOXIDE_AUTH_SESSION_MAX_DAYS`
  ngày kể từ lúc nâng cấp). Client thật mất câu trả lời của một lần làm mới đã cấp xong, rồi người dùng thu hồi và
  client thử lại token cũ: thư "đã thu hồi" báo nhầm — máy chủ không phân biệt được với kẻ trộm đã dùng token (hai
  trường hợp để lại đúng một trạng thái), bỏ thư thì giấu luôn vụ trộm thật (RFC 9700 §4.14.2). Grant con (đổi token)
  giữ dấu vết riêng: một sự cố có thể ra hai event (thư vẫn một mỗi giờ) — mỗi event ứng với một token khác nhau bị gửi
  lại, gộp thì mất chi tiết kiểm toán.
- **`/authorize` không chuyển hướng khi lỗi:** mọi lỗi tham số trả 400 tại chỗ, chỉ quyết định của người dùng mới
  chuyển hướng (kèm `state`, `iss`).
  Vì: client tự đăng ký (CIMD / DCR) tự chọn `redirect_uri`; chuyển hướng lỗi về đó biến máy chủ thành bộ chuyển hướng
  mở (RFC 9700 §4.11.2).
- **Consent ở giao diện** (`AUTOXIDE_AUTH_OAUTH_CONSENT_URL`, thiếu thì OAuth tắt) vì core chỉ có API; permission rủi
  ro cao chọn từng cái + step-up.
- **Quyền token** = permission của grant ∩ quyền hiện tại, đọc mỗi request; scope = tên permission, không `*`. Grant
  thu hồi khi khoá, rời khách, xoá khách, đổi mật khẩu, "đăng xuất khắp nơi".
- **Token exchange RFC 8693:** grant con một tầng, tập con scope, ≤ 20 con sống, chết theo cha.
  Hạn mức tính theo grant nên một client giữ tối đa 21 hạn mức — có chủ ý: agent con chạy vòng lặp không làm agent cha
  hết hạn mức. Tổng lưu lượng đã có trần theo khách (`AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE`) và theo địa chỉ; một
  người vốn giữ được 100 API key (100 hạn mức). Không gộp `credential_id`: nó cũng là phạm vi của idempotency key, gộp
  thì agent con nhận được câu trả lời đã lưu của agent khác.
- **Wire format RFC** cho endpoint OAuth và `/.well-known/*` thay envelope chung.

### HTTP và hạ tầng

- **Header bảo mật chung** mọi response, chỉ đặt khi handler chưa đặt (chủ dự án): `nosniff`, `Referrer-Policy`,
  `X-Frame-Options: DENY`, CSP chặt kèm `sandbox`; không `Cross-Origin-Resource-Policy`. HSTS một năm khi URL công khai
  `https://`; `includeSubDomains` chỉ khi bật.
- **`/api/docs` tắt mặc định**; CSP riêng chỉ cho chạy đúng file Scalar đã ghim (SRI).
- **Chống SSRF gom ở `unstable::net`:** kiểm lúc lưu và lúc kết nối (đúng IP đã kiểm, chống DNS rebinding). Mọi cài
  đặt khách chứa URL / host phải `.checked(…)`; mạng riêng chỉ khi bật cờ `…_ALLOW_PRIVATE_NETWORKS`; lỗi trả khách là
  câu chung. `PublicPeer` (connector layer của reqwest, mở ở `unstable::net`) kiểm địa chỉ thật của kết nối trước byte
  đầu, kể cả URL là IP viết thẳng; client của kernel cho địa chỉ khách chọn và client webhooks dùng nó, module khác gọi
  địa chỉ khách chọn thì dùng lại, không tự viết.
- **Câu trả lời nhà cung cấp ngoài** đọc tối đa `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES`; vượt thì coi như không tới.
- **Webhook:** tạo, đổi `url` / `events`, bật lại đòi `stream_permission` của từng event.

### Kiểm thử bảo mật

- **Pentest theo đợt:** case sinh từ `docs/openapi.json` + `docs/mcp-tools.json`, script Python + `oha`; tài liệu đợt
  không lên `main`. Kịch bản lỗi mở không vào gate; sửa xong thành test Rust trên cả hai database. Lỗi cao / nghiêm
  trọng không công bố cách khai thác trước khi sửa.
- **Lỗi bảo mật cao / trung bình** sửa trước bản phát hành kế tiếp, mỗi cụm một PR kèm test tái hiện (chủ dự án).
- **Ngoại lệ `cargo deny`** (`deny.toml`): RUSTSEC-2023-0071 (`rsa`), RUSTSEC-2026-0387 (`crypto-bigint`),
  RUSTSEC-2026-0620 (`curve25519-dalek`) — chỉ từ `webauthn_rp`, chỉ kiểm chữ ký khoá công khai, build stable. Không
  dùng `rsa` / `p256` / `p384` cho khoá riêng ở chỗ khác. Ngoại lệ hết khớp thì gỡ (`-D advisory-not-detected`).
  `osv-scanner.toml` ở gốc lặp đúng tập id đó vì OpenSSF Scorecard (check Vulnerabilities, qua osv-scanner) đọc file này
  chứ không đọc `deny.toml`; `cargo xtask check` (luật `osv-ignores`) chặn hai danh sách lệch nhau.
- **Lưới secret cho route `auth` không `no-store`** (`plain_routes_tests.rs`): lớp idempotency lưu response của nhóm này, nên
  test duyệt OpenAPI và đỏ nếu thân 2xx có trường tên kiểu bí mật (token, secret, password, key, code, credential, hash…,
  kể cả `link` / `url` vì link mang token). Mọi `$ref` phải phân giải được (không thì lưới không nhìn thấy phía sau).
  Ai thêm secret vào nhóm này phải chuyển route sang nhóm `no-store`.

## Đa khách, tổ chức, gói

### Nền đa khách
- **Khách là tham số tường minh.** Service chạm dữ liệu khách nhận `&TenantContext` / `tenant.db()`, hàm khác nhận
  `TenantId`; trait kernel, `api` module, tool MCP đều nhận khách. Không `task_local!` (mất khi `spawn`).
- **Module không dựng hay sửa `TenantContext`**: hàm dựng chỉ mở với feature `testing` (chỉ testkit; `host-tier` cấm
  module bật), kẻo module tự gỡ chặn ghi, đổi kho file, tự cấp ngữ cảnh khách khác. Lớp chặn thật là kiểu + hạng hiển
  thị (`compile-alone` build từng module một mình vì workspace gộp feature); luật `tenant-context` chỉ báo sớm.
- **Mô hình đe doạ cách ly khách giữa module** (chủ dự án duyệt qua điều phối, 07/12): kernel chặn lỗi vô ý; cố ý xuyên
  khách phải hiện rõ (lời gọi tên riêng, lý do khai trong `Manifest::cross_tenant`, số đo, baseline rà mỗi thay đổi).
  Giới hạn: không chặn module viết ra để phá (cùng tiến trình); chưa cách ly mã không tin cậy (`docs/COMPATIBILITY.md`).
- **Cửa xuyên khách: `TenantDirectory` và `sweep_all_tenants`**, nhận `&CrossTenant` đã khai, chưa khai →
  `internal_error`, đếm `kernel_cross_tenant_access_total`. Hàm chỉ trả ID khách không cần lý do.
  **Quét mọi khách chỉ một đường**: `sweep_all_tenants(&CrossTenant)` trên `ControlPlane`, `JobContext`,
  `UpgradeContext` (hay `TenantDirectory`); không có dạng lý do chuỗi tự do, `Throttle::purge` chỉ nhận handle của `db`
  (transaction của một lần quét). Mọi handle `AllTenants` của kernel cũng mang hằng `kernel.<lý do>`
  (handle kernel nhận mọi lý do, nên tên là chỗ giữ trật tự); chỗ kernel dọn bằng kết nối thô nằm dưới gate
  `tenant-scope`. Mọi khoá — module và kernel — nằm trong `xtask/cross-tenant-baseline.txt`; gate `cross-tenant` chặn
  khoá lạ, khoá kernel không mang `kernel.`, và dạng gọi `.all_tenants("…")` / `all_tenants_in`.
  `DatabaseRegistry::all_tenants()` (danh sách `TenantContext` mở được `db()` mọi khách, không lý do) là `pub(crate)`,
  chỉ việc của kernel dùng (vd dọn cài đặt cũ); binary dùng `host::tenancy::all_tenants`, module dùng
  `TenantDirectory::every_tenant(&REASON)`. Giữ: `DatabaseSweep::all_tenants()` (lý do đã khai lúc `every_database`),
  `autoxide_testkit::all_tenants(&db)` (chỉ test).
  Giới hạn còn lại: `DatabaseRegistry` vẫn trong `unstable`: test của `audit`, `mail` dựng
  `DatabaseRegistry::single`, và `crates/app` (`keys`, `upgrade`, `rollback`, `backup`), `host::tenancy`,
  `Modules::tenancy()` cần kiểu này; `JobContext::database` thô; danh sách ở `docs/COMPATIBILITY.md`.
- **Một schema, một `Migrator` cho mọi database**; bảng control plane chỉ có dữ liệu ở database điều khiển.
- **ID cố định** (ngoại lệ có chủ đích của UUIDv7): `DEFAULT_TENANT` (cũng là khách nền tảng), `MAIN_PLACEMENT`,
  `NO_TENANT` cho job cả database (không `NULL` vì unique coi `NULL` khác nhau).
- **`tenant_id` không có `DEFAULT`**: `INSERT` quên khách phải lỗi ngay.
- **`multi` bắt buộc `AUTOXIDE_SECRET_KEY`**, vì khoá trong database không bảo vệ được backup; `single` chỉ cảnh báo.
- **Gate phủ `multi`** bằng `TEST_TENANCY=multi` ở lượt Postgres.
- **Mọi thứ phụ trợ theo khách**: bảng `<m>_events`, `<m>_jobs`, throttle, token, nonce mang `tenant_id`; claim job chia
  công bằng giữa khách; khoá ký `SecretKey::derive_for(tenant, …)` (khách mặc định giữ `derive` để token cũ còn dùng);
  idempotency gồm khách; file dưới `tenants/<id>/`.

### Cách ly khách
- **Lớp chính, cả hai database: `TenantDb` + chốt lúc chạy.** Record cấp khách chỉ qua `TenantDb` (`tenant_id` mà `scope
  = global` là lỗi biên dịch); mọi câu qua handle khách phải có vế `<alias>.tenant_id = <tham số đúng khách>` cho mỗi
  bảng cấp khách, `INSERT` đúng khách, câu không tham số bị từ chối → `internal_error`; SQL tay có `tenant_id =
  :tenant`.
  Chốt đọc chữ câu (`data/db/guard.rs`, không phải bộ phân tích SQL): vế lọc chỉ tính trong `WHERE` / `ON` của đúng khối
  (subquery, CTE, vế UNION là khối riêng; vế trong `ON` hay trong ngoặc mục `FROM` chỉ lọc bảng của chính phép nối /
  ngoặc đó, từ đầu mục `FROM` tới `ON` — database không cho nó thấy bảng ngoài), đứng một mình: không cạnh `OR` ngoài
  ngoặc, không dưới `NOT`, không trong `CASE … END` hay làm cận của `BETWEEN … AND`; `ON` của phép nối ngoài chỉ lọc
  bảng không được giữ dòng (LEFT JOIN: bảng nối; RIGHT JOIN: bảng duy nhất bên trái; FULL JOIN: không bảng nào — lọc ở
  `WHERE`), xác định theo vị trí của chính mục `FROM` đó, không theo tên (SQLite cho hai mục `FROM` trùng tên gắn: `FROM
  t AS c LEFT JOIN (…) c ON c.tenant_id = ?` không lọc `t`); `HAVING x.tenant_id = ?` chỉ tính khi khối `GROUP BY
  x.tenant_id`; upsert lọc dòng đang có bằng `t.tenant_id = excluded.tenant_id` khi phần INSERT ghi đúng khách; chỉ được
  ghi đúng khách vào `tenant_id`. Đọc tên và số như database: tên trong ngoặc giữ chữ hoa / thường trên Postgres,
  Postgres cắt tên còn 63 byte, số dừng ở chữ số (`0or` là `0 or`), từ khoá mà database cũng nhận làm tên (Postgres
  `set`, `values`; SQLite `do`, `left`, `window`, `end`…) chỉ là từ khoá ở chỗ từ khoá đứng được (`guard/keywords.rs`).
  Nhận các cách viết không khớp được khách khác: `($1)`, Postgres `CAST($1 AS uuid)` / `::uuid`, SQLite `==` và `COLLATE
  BINARY | NOCASE | RTRIM`, `TABLESAMPLE`, `INDEXED BY`, `ONLY (t) n`, bảng trong ngoặc của mục `FROM` (có tên gắn sau
  ngoặc thì chỉ vế lọc trong ngoặc tính), `INSERT … WITH … SELECT`, tên trích dẫn trùng từ khoá, phép tập hợp của các
  khối trong ngoặc làm mục `FROM` (`((SELECT …) UNION (SELECT …)) u`), tên gắn `AS` trong danh sách chọn của `INSERT …
  SELECT`, tên gắn trùng chính tên bảng (`FROM t t`), `excluded.tenant_id = t.tenant_id` (đảo hai vế). Lỗi nói rõ phải
  sửa gì: câu có dạng chốt chặn không đọc (viết lại), hay bảng nào thiếu vế lọc đọc được. Kiểm độc lập nhiều lượt, lần
  cuối 20/12/2026 (kèm fuzz đối chiếu dữ liệu thật trên database).
  Vì (không đổi sang bộ phân tích SQL, do AI đo 17/12/2026, bản release, cùng máy): chốt đọc chữ tốn 2,9–10,6 µs/câu
  (UPDATE 148 ký tự … SELECT có JOIN + subquery 450 ký tự); riêng bước phân tích của `sqlparser` 0.64 (bản mới nhất) đã
  9,9–35,6 µs/câu, gấp 2,7–3,6 lần, chưa kể phần duyệt cây để tìm vế lọc (vẫn phải viết, cỡ như phần đọc chữ) — thêm
  ngang một câu SELECT theo khoá trên SQLite vào mỗi câu. Thêm nữa: `sqlparser` còn 0.x (đổi cây cú pháp gần như mỗi
  bản), và cách nó đọc lệch với SQLite thật (chuỗi ở chỗ tên, `[tên]`, `?NNN`) mở đường lách mà phần đọc chữ đã chặn.
  Đo lại 18/12/2026 (bản release, cùng máy, giá trị nhỏ nhất của 5 lần chạy xen kẽ, 20 000 câu / lần): phần đọc từ khoá,
  `CASE`, `BETWEEN`, ngoặc (`FROM`, Postgres `[…]`), `UNION` lạc ngoặc thêm 21–27% — UPDATE 2,27 → 2,89 µs, SELECT
  keyset 5,34 → 6,48, upsert 4,32 → 5,37, SELECT JOIN + subquery + `CASE` 8,65 → 10,47, SELECT SQLite 2,16 → 2,63; vẫn
  nhỏ hơn nhiều một lượt hỏi database.
  Giới hạn: bắt câu viết nhầm, không chống code cố tình phá; không thấy SQL ghép lúc chạy (`'notes_' || 'note'`,
  `format(…)`, hàm PL/pgSQL `EXECUTE`) — tên bảng chỉ có khi câu chạy, đọc chữ không thể biết. Từ chối thay vì đọc (viết
  lại câu): RIGHT JOIN mà vế trái không phải một bảng và nối lồng không ngoặc (`ON` thuộc phép nối nào phụ thuộc cách
  database gắn — đọc sai thì vế lọc của bảng được giữ dòng bị tính); `schema.bảng`; bảng khách trong ngoặc khác ngoặc
  mục `FROM` (`count(bảng)`: tham chiếu cả dòng, không phải lần đọc bảng); chuỗi Postgres `'…'` có `\` (máy chủ đặt
  `standard_conforming_strings = off` thì chuỗi kết thúc chỗ khác — viết `E'…'` hay dùng tham số); cột tên trùng từ khoá
  đứng ở chỗ không phân định được (Postgres `set` ngoài `UPDATE … SET`: viết `"set"`); `ON conflict(…)` khi phép nối
  đang chờ `ON` (hàm `conflict` hay `ON CONFLICT`); SQLite `CAST(? AS uuid)` (kiểu `uuid` mang affinity NUMERIC, đổi
  chuỗi uuid thành số — khớp được khách khác); Postgres `COLLATE` (không hợp lệ trên cột `uuid`) và SQLite collation
  module tự đăng ký (có thể coi mọi chuỗi bằng nhau); Postgres `MERGE` (`ON` chọn nhánh, không lọc dòng nguồn: nhánh
  `NOT MATCHED` chép dòng khách khác); `UNION` / `INTERSECT` / `EXCEPT` trong ngoặc không mở khối (ngoặc mở khối:
  subquery, thân CTE, ngoặc mà vế đầu là một khối trong ngoặc `((SELECT …) UNION …)`; ngoài ra vế sau không còn là khối
  riêng); hai `DO UPDATE` trong một khối (SQLite nhận nhiều `ON CONFLICT`, mỗi nhánh cần vế lọc riêng); bảng khách sau
  `IN` (SQLite `x IN bảng`: đọc bảng trong biểu thức); tên gắn `values (…)` của Postgres (danh sách cột đổi cả
  `tenant_id`); từ nối không theo dạng chuẩn (SQLite nhận `LEFT OUTER OUTER`, `FULL LEFT` là FULL JOIN); tên gắn `fetch`
  / `for` / `offset` của SQLite; upsert không `WHERE` dù đích xung đột có `tenant_id` (chốt chặn không biết index; bộ
  dựng câu tự thêm `WHERE`); Postgres `SEARCH … SET` của CTE đệ quy (`set` không phân định được); tham số có tên SQLite,
  `?NNN` trộn `?`, nhiều lệnh, `U&"…"`, `DO`, `REPLACE INTO`, NUL ở bất kỳ đâu (cả comment, chuỗi: SQLite dừng đọc câu ở
  đó); cột `tenant_id` ghi hai lần trong `INSERT` (SQLite ghi giá trị đầu); `*` / `v.*` / `(v).*` trong danh sách chọn
  của `INSERT … SELECT` hay một dòng `VALUES` (bung thành nhiều cột, lệch vị trí `tenant_id`); tên bảng khách sau `.`;
  Postgres `table_to_xml` / `schema_to_xml` / `database_to_xml` (cả bản `*xmlschema`) và `pg_stats` / `pg_statistic`
  trên handle khách (đọc dòng mọi khách mà câu không ghi tên bảng), cả khi ghi kèm schema (`pg_catalog.pg_stats`); hàm
  Postgres chạy SQL nhận ở dạng chuỗi (`query_to_xml*`, `cursor_to_xml*`, `ts_stat`, `ts_rewrite`, `dblink*`: chuỗi có
  thể là tham số, chốt chặn không thấy giá trị); hai chuỗi Postgres liền nhau (database nối chúng khi cách bởi xuống
  dòng: tên bảng ghép từ hai chuỗi); hàm Postgres đọc thẳng tệp / trang / WAL (`pg_read_file`, `get_raw_page`,
  `bt_page_items` và họ `pageinspect`, `lo_import`, `pg_logical_slot_*_changes`, `pg_get_wal_*_info`); hàm module tự tạo
  mang tên từ nối (Postgres `natural(…)`, `full(…)`: đọc là hàm, không mở phép nối; `join(` không đứng sau một mục
  `FROM` thì không phân định được — từ chối); chỉ mục "contains" của SQLite (`<bảng>_<cột>_text`, FTS5 chung mọi khách;
  bảng gốc đọc từ trigger `<chỉ mục>_insert` trong schema, không đoán theo tên — `notes_note_title_text` có thể là
  `notes` + `note_title`) chỉ đọc đúng dạng kernel dựng — `SELECT` thuần, `FROM (SELECT rowid [AS rowid] FROM x WHERE x
  MATCH <tham số | chuỗi>) [AS] m CROSS JOIN <bảng> [[AS] b] WHERE … b.rowid = m.rowid …`, không mục `FROM` nào khác, `m` chỉ ở vế nối,
  không `rowid` trần ở khối ngoài (phép nối ngoài, tên gắn trùng, `UPDATE … FROM`, danh sách chọn khác, điều kiện trên
  `m` đều lộ `rowid` khớp của khách khác) —, không bao giờ ghi tên trong chuỗi (`fts5vocab('x', …)`), bảng phụ của nó
  không bao giờ; CTE mang tên bảng khách; bảng FTS5 không đọc được bảng gốc (thiếu trigger); Postgres `pg_class`, `pg_stat_get_*`, `pgstat*`,
  `pg_stat_database`, `pg_*relation_size` / `pg_table_size` / `pg_indexes_size`, `pg_stat_*_tables`, `pg_statio_*`, `pg_stat_activity`,
  `pg_stat_statements` (số dòng của mọi khách, chữ câu của phiên khác); vế lọc dạng khác `<tên>.tenant_id = <tham số>`
  (`IN ($1)`, `IS`, `IS NOT DISTINCT FROM`, `(n.tenant_id) = $1`) không được đọc — viết dạng thường; tên bảng khách là
  một từ trong chuỗi (`'about notes_note'`) — gắn chuỗi làm tham số; bảng SQLite giữ mẫu hay trang thô của mọi bảng
  (`sqlite_stat1`…`sqlite_stat4` do `ANALYZE` / `PRAGMA optimize` ghi, `sqlite_dbpage`, `dbstat`); tên bảng khách dùng
  làm tên gắn của thứ khác (cột chọn `count(*) notes_note`: đọc như một lần dùng bảng — đặt tên khác); lối thoát trong
  `E'…'` được giải như Postgres (`\x5f`, `\137`, `\u005f`) trước khi tìm tên bảng, lối thoát không ra ký tự thì từ chối.
  Sổ bảng khách giữ đúng chữ hoa / thường của tên trên Postgres, có cả view (và materialized view của Postgres) có cột
  `tenant_id`. Mọi tên sau `.` là tên, không phải từ khoá (`v.end`, `v.and`, `g.where`, phần giữa của `s.end.cột`);
  `WITHIN GROUP` (không mở `GROUP BY`) chỉ khi có `(` theo sau; tên bảng trong `FOR UPDATE | SHARE OF …` không phải một
  lần đọc bảng. `[…]` của Postgres (`ARRAY[…]`, chỉ số) đọc như ngoặc.
- **RLS Postgres tuỳ chọn, chưa làm**; không thể là lớp duy nhất vì SQLite không có.
- **Database và kết nối thô chỉ cho binary / testkit** (feature `host`, không `unstable`).
- **Control plane cấp khách**: bảng có `tenant_id` là record `scope = tenant`, đi qua `ControlPlane::tenant(id)`. Ghi
  event outbox khách nền tảng hay job không khách dùng handle mọi khách kèm lọc `tenant_id` tường minh.
- **Cột khách cho phép null đặt tên `created_tenant_id`** (record `scope = global`), vì ở lớp `db` `tenant_id` nghĩa là
  "dòng thuộc khách này", không null.
- **Index**: unique bắt đầu bằng `tenant_id` (trừ khoá chỉ gồm cột UUID), index thường bắt đầu bằng `tenant_id` hay tên
  `…_sweep_idx`, danh sách theo `id` có `<bảng>_tenant_list_idx (tenant_id, id)`; testkit kiểm trên cả hai database.
- **Giới hạn theo khách chỉ nhận `SignedInTenant`** (từ `Principal` đã xác thực). Request chưa xác thực chỉ tính khách
  từ tên miền verified, không thì theo IP; `unverified_tenant` chỉ để chọn dữ liệu công khai.
- **Đơn vị phải trong cây của khách**: quyền theo đơn vị, đơn vị lạ → 403 `org_out_of_scope`; `org_id` nhận ngoài
  quyết định quyền kiểm bằng `OrgTree::ensure_exists` (404 `org_not_found`). `Principal` làm việc ở một khách phải mang khách đó (`.in_tenant`).
- **Không tin header chọn khách ở cache / trình duyệt**: mọi response có `Vary: autoxide-tenant`; CORS ở `multi` chỉ
  origin cấu hình hay `https://<tên miền verified>`, origin khách A vào khách B → 403 `tenant_origin_mismatch`; lỗi tra
  tên miền → fail-closed.
  Giới hạn: CORS là phòng thủ thêm, không phải ranh giới bảo mật. Module chỉ khai thêm được TÊN header
  (`Manifest::cors_request_headers`, `cors_response_headers`; không nhận `*`), không khai được origin: ai được gọi là việc của người vận hành.
- **Header `Autoxide-Tenant` không cho dò khách**: có credential, khách không có và khách không vào được trả cùng 403
  `tenant_mismatch` (cùng câu báo); chỉ nhân sự nền tảng có `kernel.tenants.read` (xem sổ khách) nhận 404
  `tenant_not_found`. Khách không có / không mở được vẫn chạy bước tra ID (đọc database, không cache) và bước
  `Authenticator::enter` (trên ID mới sinh) như khách có thật; lỗi của `enter` trả ra như nhau ở mọi nhánh.
  Vì: credential không cho biết thêm gì về khách nào tồn tại so với đường công khai. Slug coi là công khai (như subdomain).
  Giới hạn: không credential thì header chọn khách cho route công khai (đăng nhập…), khách không có vẫn 404. Dựng ngữ
  cảnh khách có thật có thể tốn thêm câu khi cache trượt, nên thời gian không giống hệt — chấp nhận vì đường công khai đã
  cho biết khách có hay không. Lỗi tạm khi mở khách đích cũng trả 403 `tenant_mismatch` (cả với người được vào), không
  phải lỗi thử lại. Request vào khách khác (uỷ quyền, hỗ trợ) tốn thêm một câu tra ID mỗi lần; header nêu khách của
  chính mình thì không.
- **Link trong thư ở `multi`** (`kernel.public_url`, cài đặt khách nhóm `link`, đọc bằng `SiteLinks::link`): host chỉ là
  tên miền đang `verified` của chính khách hay host nền tảng, kiểm lúc đặt và lúc dùng, vì token đặt lại mật khẩu không
  được tới tên miền đã đổi chủ. Gate `site-links` buộc mỗi `AUTOXIDE_…_URL` có link khách tương ứng.

### Placement, dời, xoá, xuất khách
- **URL placement lưu mã hoá**, chỉ tạo bằng CLI `autoxide placement add`; API không bao giờ trả URL. Upgrade trên
  placement dùng khoá của database điều khiển.
- **Dời, tách, gộp, xoá hẳn chỉ nhân sự nền tảng**; khách chỉ gửi yêu cầu tách / gộp. Không dời / xoá khách nền tảng.
- **Tách / gộp có tool MCP** (chủ dự án, 28/12/2026): `kernel.relocate_tenant` (và `kernel.cancel_relocation` để huỷ) gọi
  cùng service, cùng permission `kernel.tenants.relocate` như REST; agent AI gọi thì chờ người duyệt.
- **Dời**: chép trong một transaction ở đích, đổi placement trước rồi mới xoá nguồn. Đích có khách khác giữ khoá không gồm
  `tenant_id` của dòng sắp sang (bản chép khi tách giữ nguyên ID) thì chặn ở dry run (`tenant_move_rows_refused`); dòng đó
  xuất hiện sau kế hoạch thì lượt dời tự `aborted`.
- **Một khách chỉ ở một lượt dời / tách / gộp chưa xong**: transaction lập lượt khoá dòng của mọi khách liên quan (theo thứ
  tự ID) rồi mới kiểm. Không dùng unique index: khách nằm ở cột nguồn của lượt này và cột đích của lượt kia, và ở cả sổ
  dời. Lượt tách giữ chỗ ID và slug của khách mới ngay lúc lập (dòng `provisioning`), lượt `failed` thì trả lại. Bản cũ
  không trả lại: lượt tách mới của cùng nhánh nhận lại dòng `provisioning` / `abandoned` mà lượt hỏng để lại (chưa từng
  mở, không ai đang dựng, không có khách con), và đánh dấu lượt hỏng đó để phần sót của nó dọn được.
- **Hai lượt gộp ghép lại thành vòng thì lượt sau chờ** trước khi đóng băng (kiểm dưới khoá cây, `entangled`). **Trần độ
  sâu chỉ kiểm trước khi đóng băng**: khách con tạo sau đó có thể làm nhánh vượt trần, nhưng dữ liệu đã sang nên lượt vẫn
  xong; vượt vài tầng chỉ làm không tạo thêm được khách ở dưới.
- **Lượt chờ hàng đợi cạn thì job của nó hoãn 2 giây một lần**, không giữ chỗ chạy job: việc nó chờ có thể cần đúng chỗ
  đó. Lệnh tay thì đứng chờ.
- **Lượt tách / gộp nào cũng tới một kết cục, không khách nào nằm lại ngoài phục vụ** (28/12/2026, do AI chọn). Một chỗ
  quyết cho cả lệnh tay lẫn job (`relocate/ending.rs`, `ended_by`): sau một bước hỏng, lượt kết thúc khi (1) lời từ chối
  chạy lại cũng không qua; (2) khách đã ngừng phục vụ và cùng một bước hỏng quá một giờ; (3) job hết
  lượt thử mà không lần nào kịp báo lỗi (bị giết hay hết giờ). Còn lại thì giữ lượt để chạy tiếp. Lệnh huỷ đi cùng một
  đường kết thúc: xoá dòng đã chép, mở lại khách, trả ID và slug của khách mới, `failed` kèm lý do.
  Job hết lượt thử mà lượt chưa xong (kể cả lượt đã chuyển, chỉ còn dọn nguồn) thì xếp job kế sau 5 phút, xếp TRƯỚC khi
  thử kết thúc lượt (móc `gave_up` có trần 60 giây, bị cắt thì vẫn có job kế); bên khác đang giữ lượt thì job hoãn 5
  phút, không mất lượt thử. Lệnh tay đóng băng khách thì xếp job đó ngay trong transaction đóng băng: lệnh bị đóng thì
  job chạy tiếp. Mỗi lượt có thêm một job xem lại sau 24 giờ 5 phút, cho lượt lập bằng
  lệnh rồi bị bỏ.
  Mỗi bước có mốc hỏng riêng, chỉ xoá khi bước kiểm đã qua: bước chép và bước kiểm hỏng xen nhau thì lượt vẫn hết giờ.
  Database của một khách hỏng hẳn không giữ khách kia lại: nguồn không trả lời thì vẫn kết thúc (lỗi nêu việc của module
  tắt còn bị đánh dấu hỏng ở đó); lượt gộp chắc chắn chưa ghi gì sang đích (`options.copying` = false) thì không hỏi
  đích. Có thể đã ghi thì phải hỏi được đích rồi mới lùi: lùi mà dòng đã sang thì dữ liệu có hai bản.
  Vì một giờ: đủ cho một lần khởi động lại hay sửa database; ngắn hơn thì lượt của khách lớn bị bỏ oan.
  Giới hạn: lần thử bị cắt vì chạy quá 24 giờ không ghi mốc hỏng, nên phải hết 10 lượt thử mới kết thúc; người vận hành
  huỷ được sớm hơn. Lượt gộp đã commit phần chép thì chỉ chạy tiếp: dòng đã lẫn vào
  dòng của khách nhận. Trước khi kết thúc, lượt gộp ghi dấu "đã đóng" cùng khoá chính với dấu của bước chép, nên một bên
  chạy cũ không commit được phần chép sau đó.
- **Lease gia hạn trong chính future của bước**, không bằng task riêng: job hết giờ (future bị bỏ) thì lease tự hết hạn.
  Không nhả lease ngay lúc đó, vì transaction của bước có thể chưa rollback xong. Job dời / tách / gộp / migrate placement
  được chạy tới 24 giờ một lượt. SQLite: chép vào database chính giữ kết nối ghi duy nhất nên không gia hạn được giữa
  chừng; worker đợi thay vì dừng job (không worker nào khác nhận được lúc đó), và transaction chép tự gia hạn trước commit.
- **Bên mất lượt không commit được gì**: mọi transaction của lượt dời / tách / gộp (dòng, trạng thái khách, event) chỉ
  commit khi câu gia hạn lease còn trúng dòng của lượt (cùng trạng thái, cùng tên bên chạy). Khác database thì dòng của
  lượt bị khoá ở database điều khiển cho tới khi đích commit xong, và **transaction đích phải chết trước khoá đó**
  (`moves/fence.rs`): đích Postgres có trần rỗi bằng nửa trần của database điều khiển (trần tắt thì lấy 60 giây) kể từ
  trước lúc khoá; đích SQLite không cắt được nên khoá không có trần. Mỗi lần thử của một job là một bên riêng, tên xếp
  theo số lần thử; lần sau nhận lượt của lần trước ngay, không có chiều ngược lại.
  Vì: server cắt phiên của một bên bị treo, khoá mất, bên khác làm xong, rồi bên bị treo tỉnh lại và commit.
  Giới hạn: file không có transaction, vòng chép / xoá file hỏi lại lượt mỗi 10 giây. Bên bị treo lâu hơn cả hạn lease,
  đúng giữa lúc hỏi và lúc ghi / xoá một file, thì khi tỉnh lại vẫn ghi / xoá nốt file đó: file chép sang một khách chưa
  từng mở thành file thừa không ai dọn; file xoá có thể là của khách vừa được dời tới. Phần gieo dữ liệu đầu của một
  module (gieo lại vô hại) chỉ được hỏi trước khi bắt đầu.
- **Kết thúc một lượt tách đã chép thì lùi nó về `frozen` trước khi xoá dòng ở đích** (28/12/2026, do AI chọn), commit
  riêng. Vì: tiến trình chết giữa lần xoá và lần ghi `failed` thì bên chạy tiếp phải chép lại, không chuyển khách sang một
  đích đã trống.
- **`purge-copy` giữ lease của khách** (28/12/2026, do AI chọn; cùng lease với dựng / gieo lại, hạn 10 phút): lượt dời chỉ
  bắt đầu khi không ai giữ, nên khách ở yên trong lúc bản sao bị xoá. Trước commit và trong vòng xoá file còn kiểm khách
  vẫn ở nơi đã thấy lúc đầu: nơi mới có thể chung database hay chung nơi lưu với bản sao. Lệnh huỷ lại để dọn phần sót
  thì giữ chính lượt hỏng; lượt tách mới của cùng nhánh bị từ chối khi còn ai giữ, và lấy các lượt hỏng đó khỏi tay bên đã
  quá hạn (hết hạn mà không ai lấy thì bên cũ vẫn gia hạn lại được).
- **Dòng sót của lượt tách hỏng dọn bằng cách huỷ lượt đó lần nữa** (28/12/2026, do AI chọn): đích bận hay hỏng lúc kết
  thúc lượt thì khách vẫn phục vụ lại ngay, lượt `failed` mang dấu `left` trong `options`. Không thêm lệnh, endpoint hay
  permission: CLI, REST, MCP dùng chung `cancel`. Nhánh đã tách lại đúng chỗ đó thì dòng là của khách, chỉ gỡ dấu; đã
  tách sang nơi khác thì từ chối và chỉ sang `purge-copy`. Xoá hẳn khách cũng dọn nơi có dấu.
- **Thứ tự khoá khi dời / tách / gộp / tạo khách**: dòng placement (`hold_placement`), cây khách (`lock_tree`), dòng các
  khách theo ID (`lock_tenants`), rồi dòng của lượt.
- **Tách / gộp**: chính sách theo bảng do module khai (`Manifest::relocation`, hạng ổn định); bảng không khai mà kernel
  không chắc thì **chặn lượt** (`tenancy.relocation_table_undeclared`: kế hoạch, lúc bắt đầu, bước đóng băng), dù khách
  có dòng ở đó hay không; test của binary còn đòi khai mọi bảng của repo. Nguồn, đích là hai database khác nhau
  (giữ khoá chính); khách mới khi tách có ID = ID nút gốc nhánh, nên gộp ngược trả đúng chỗ cũ. Gộp xong khách nguồn
  `merged` không còn dòng nào ngoài `retained_tables`, hàng đợi (việc dở thành dead-letter) và khoá.
  Vì: đoán theo cột để dòng con không có `org_id` ở lại khách cũ mà lượt vẫn báo xong. Chắc chắn chỉ gồm: hàng đợi,
  bảng phụ của kernel (`_throttle`, `_antispam_nonces`), bảng có `org_id` kiểu UUID (kèm cảnh báo). Không suy từ khoá
  ngoại: bảng nối có hai cha, và module hay giữ ID không khoá ngoại. Hàng đợi nhận theo tên `<module>_events` / `_jobs`
  lẫn cột (chỉ cột thì nhật ký giao hàng của module bị coi là việc phải rút). Khai cột không có thật cũng chặn
  (`tenancy.relocation_columns_invalid`): SQLite đọc tên lạ trong `"…"` thành chuỗi nên điều kiện khớp 0 dòng, không lỗi.
  Giới hạn: bảng control-plane có `tenant_id` không đi theo, không cảnh báo.
- **Lượt tách / gộp chưa đóng băng khách nào không chờ quá một ngày** (do AI chọn, 28/12/2026; `relocate/steps/freeze.rs`, `relocate/runner.rs`). Lượt chờ dọn dữ liệu của người đã
  xoá tài khoản, hay chờ khách tạm ngưng, giữ chỗ của khách: chờ mãi thì khách không lập được lượt khác, và lượt tự chạy vào lúc không ai còn nhớ tới nó. Quá một ngày thì
  `failed`, chưa đổi gì (trừ khi module vừa làm xong việc phải làm trước: việc đó có thể dài hơn một ngày).
- **Hợp đồng khai bảng khi tách / gộp là ổn định** (22/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng):
  `autoxide_kernel::tenancy::{Relocation, OnSplit, CombineRow}` với `by_org`, `follow` (mọi tầng, cả bảng nối),
  `referenced`, `shared_from_above`, `shared_tree_from_above`, `binding_below`, `by_record`, `held_by`, `copy_on_split`,
  `stay`, `ephemeral`, `one_per_tenant`, `one_per_tenant_combined`, `access_scoped`, `sealed`, `sealed_when`,
  `follow_jobs`, `copy_jobs`, `stay_jobs`, `ephemeral_jobs`; testkit `relocation_violations`, `TestApp::{split_tenant, merge_tenant}`. Còn thử nghiệm:
  `table` / `TablePolicy`, `custom`, `handled_by`, `merge_remap`, `RelocationCheck` (cả `narrow`, `complete_split`,
  `keep_on_split`, `complete_merge`, `before_freeze`), `SwitchHook` (lộ database hay ngữ
  cảnh của lượt, hình dạng còn đổi).
  Giới hạn: `follow` một cha và theo `id`; bảng `referenced` từ nhiều bảng thì khai `copy_on_split`.
- **Dòng nhánh dùng mà không giữ thì chép đúng dòng đó** (23/12/2026, do AI chọn): danh mục, hồ sơ đặt ở nút trên khai
  `shared_from_above` / `shared_tree_from_above` (dòng được dòng đi trỏ tới, và cha của nó trong cây), lệnh chặn khai
  `binding_below` (mọi dòng ở nút trên). Bản chép giữ khoá chính, đứng ở nút gốc mới; bản ở khách nguồn không đổi.
  Hai dòng trùng khoá khi cùng về nút gốc mới: xung đột của kế hoạch, người vận hành sửa. Vì: tự bỏ một dòng thì có thể
  bỏ lệnh chặn dài hạn hơn, hay dòng đang được trỏ tới. Dòng của nhánh khác không bao giờ chép (dữ liệu nhánh đó), chỉ
  cảnh báo. Chọn mở rộng `Relocation` thay vì đưa `complete_split` lên ổn định: khai báo thì kế hoạch, bước kiểm, testkit
  tự biết; hàm viết tay thì không.
- **Dòng nêu bản ghi của module khác đi theo bản ghi đó** (23/12/2026, do AI chọn): `by_record` (khoá
  `<module>.<loại>:<UUID>` hay UUID trần), `held_by` (thứ nhiều dòng dùng chung: đi khi dòng dùng cuối cùng đi, chép khi
  còn dòng ở lại dùng). Kernel tính tập bản ghi đi trong bộ nhớ (tập ID đã có sẵn cho audit và file), không suy từ tên bảng.
  Khoá không mang UUID: dòng ở lại, kế hoạch đếm.
- **Job hẹn giờ đi theo bản ghi của nó** (23/12/2026, do AI chọn): module khai loại job và trường của payload chứa ID
  (`follow_jobs`); job chép cùng transaction với bản ghi, xoá ở nguồn cùng transaction với bản ghi, nên chạy đúng một
  lần: worker trả job về hàng đợi khi khách còn `moving` / `provisioning` (bước chép làm lại từ đầu được), và không chạy
  job của khách đã `merged`. Bản ghi chỉ được chép: job ở lại khách nguồn, trừ job chỉ chuẩn bị bản riêng của mỗi khách
  (`copy_jobs`: quét virus, ảnh thu nhỏ). Loại chưa khai: cảnh báo ở kế hoạch và `relocation_violations`,
  KHÔNG chặn lượt. Vì: job mất thì báo được trước, còn chặn thì mọi module cũ không tách / gộp được. Không chọn "module
  tự xếp lại khi nghe event kết thúc": bên nghe hỏng hay chạy hai lần thì mất hay lặp việc.
- **Link trong thư cũ: module tự chọn đi theo dữ liệu** (23/12/2026, do AI chọn): `TenantDirectory::link_tenants` trả
  khách cấp token, rồi (chỉ khi hỏi tiếp) các khách nhận dữ liệu của nó theo sổ tách / gộp. `resolve_link_token` giữ
  chặt: link đăng nhập, đặt lại mật khẩu, lời mời kết thúc cùng khách cấp. Token có chữ ký kiểm bằng khoá của khách CẤP;
  token nên ký cả lúc cấp để token cấp sau lúc tách không với sang khách mới. Huỷ nhận thư áp cho mọi khách còn giữ tài
  khoản đó; khách nào đang tạm không phục vụ thì trả lỗi để hộp thư gửi lại (`ensure_complete`). Vì: sau khi tách cả hai bên đều gửi tiếp loại tin đó; người nhận từ chối một lần là đủ.
  Đi theo đúng thứ tự thời gian (24/12/2026, do AI chọn): lượt tách mà khách nhận đã xong TRƯỚC khi dữ liệu tới nó thì
  không theo (A tách C, rồi B gộp vào A: link của B không hỏi C). Mốc so là lúc khách ngừng phục vụ cho lượt đó
  (`frozen_at` trong `options`), không phải `created_at`: lượt lập kế hoạch trước có thể chạy sau. Bước đóng băng ghi
  `frozen_at` từ 0.0.1 nên sổ cũ đủ thông tin, không cần migration; dòng thiếu nó thì theo `created_at`.
  Giới hạn: tách thì dòng được chép (hai bên cùng có) tìm thấy ở khách cấp trước; tối đa 32 khách mỗi token. Khách nhận
  tách nhánh khác SAU khi dữ liệu tới thì nhánh đó vẫn được hỏi: bảng chép khi tách có thể đã mang dòng sang.
- **Gộp khách không mang cài đặt khách** (23/12/2026, do AI chọn): không dòng `kernel_tenant_settings` nào của
  khách bị gộp sang, kể cả cài đặt khách nhận chưa đặt; kế hoạch nêu tên chúng (`relocation_settings_left_out`, không
  bao giờ nêu giá trị) để người vận hành đặt lại. Tách: cài đặt ở lại khách nguồn. Tài khoản khẩn cấp cũng không sang.
  Vì: cài đặt chưa đặt là đang theo mặc định của máy chủ. Không làm danh sách riêng cho cài đặt bảo mật: cài đặt mới
  dễ bị quên khỏi danh sách. Bảng cấu hình của module đi theo khai báo riêng của từng bảng.
- **Gộp khách không bao giờ mở rộng quyền, nơi nhận dữ liệu hay cách đăng nhập của khách nhận** (23/12/2026, do AI
  chọn): thứ có hiệu lực cho cả khách bị gộp thì sau khi gộp chỉ có hiệu lực trong nhánh mới (nút gốc cũ của nó); không
  thu hẹp được thì không sang; bỏ lại sẽ hại thì kế hoạch chặn và nói phải làm gì trước. Kế hoạch nêu mọi thứ bỏ lại.
  - Role chỉ khách bị gộp có: độ sâu `tenant` thành `subtree`; permission không theo nút (hay lạ, hay nằm ngoài rào
    của khách bị gộp mà rào khách nhận không cắt) bị bỏ khỏi role. Role hai khách cùng có (cùng ID): đúng định nghĩa và
    luật kích hoạt của khách nhận; định nghĩa đó với tới cả khách (`admin`, độ sâu `tenant`, permission không theo nút),
    hay khách nhận đang chia sẻ bản ghi cho role đó (chia sẻ tới mọi người giữ role), thì membership không sang. Lệnh cấm sẽ mất (`auth.merge_ban_lost`) hay lan sang người của khách nhận
    (`auth.merge_ban_spreads`): chặn.
    Vì: không sửa role của khách nhận, và "cảnh báo, không chặn" khi gán role cả khách ở nhánh là lựa chọn của quản trị
    khách nhận — khi gộp thì không ai ở khách nhận chọn. Không chặn vì `admin`: khách nào cũng có một quản trị viên,
    chặn thì không lượt gộp nào chạy được; quản trị khách nhận quản luôn nhánh mới.
  - Tài khoản hai khách cùng có: giữ mật khẩu, TOTP, mã khôi phục, passkey, danh tính liên kết, số điện thoại của khách
    nhận; khách bị gộp đã khoá nó thì role trong nhánh của nó không sang; role cho permission ở độ sâu `own` mà người đó
    chưa có ở khách nhận cũng vậy (`own` theo người, không theo nút).
    Giới hạn: bản ghi khách nhận đã chia sẻ đích danh cho người đó mở lại khi họ có lại permission. Xác thực danh tính vẫn đi theo tài khoản (không phải cách đăng nhập; mục "Xác thực tài khoản").
  - Tài khoản mới với khách nhận: email thành chưa xác minh, danh tính liên kết ở nhà cung cấp hai khách cùng có không
    sang. Vì: cả hai là lời của khách bị gộp; khách nhận chỉ tin sau khi chính người đó xác nhận lại.
    Mật khẩu, passkey vẫn sang và dùng được, để không ai mất đường vào; ai chứng minh giữ hộp thư mà không đăng nhập thì
    nhận tài khoản và chúng bị gỡ (mục "Chống chiếm trước").
    Giới hạn: tới lúc đó, luật "bật yếu tố thứ hai đầu tiên phải chứng minh giữ hộp thư" không áp cho họ.
  - Nhà cung cấp đăng nhập mới với khách nhận: sang ở trạng thái tắt, role mặc định trao trong nhánh; kế hoạch nêu tên và
    số người chỉ đăng nhập được bằng nó.
  - Endpoint webhook cả khách thành endpoint của nhánh. Mọi endpoint của khách bị gộp tự tạm dừng ở event kế tiếp (bản
    chụp quyền của chủ mang ID khách cũ) tới khi có người của khách nhận bật lại.
  - Chia sẻ của khách nhận cho một nút đã rời đi khi tách: kết thúc lúc nút đó trở lại (từ lúc tách nó không tới ai).
  - Mẫu thông báo và nhận diện thương hiệu không sang, kể cả khi khách nhận chưa có: mẫu áp cho mọi người của khách và
    đặt được nội dung thông báo vào ảnh, link ngoài. Tách vẫn chép.
  - Không sang: uỷ quyền xuống khách con, chia sẻ bản ghi, kết nối SCIM cùng luật nhóm, lời mời đang chờ, thông báo
    chưa gửi, máy nhận thông báo đẩy (người dùng đăng nhập lại thì ứng dụng đăng ký lại).
  Hệ quả: tách rồi gộp lại không trả lại các thứ trên; quản trị khách nhận cấp lại.
  Kernel hỏi module bằng `RelocationCheck::narrow` (trả `Narrowed`: bỏ lại dòng theo cột ID, ghi cột giá trị khác, cảnh
  báo), hạng thử nghiệm, ở kế hoạch, cuối bước đóng băng và ngay trước khi chép (hai khách đang đóng băng nên cùng câu
  trả lời). Câu trả lời sai (bảng, cột không có; bỏ lại dòng luật bắt giữ) là lỗi, không bỏ qua: chưa chép gì nên lượt
  `failed`, hai khách phục vụ lại.
- **Tách khách giữ mọi lệnh cấm đang áp, ở cả hai khách** (23/12/2026, do AI chọn): lệnh cấm áp cho cả khách dù giữ ở nút
  nào, còn membership đi theo nút. Người có membership ở cả hai bên: lệnh cấm giữ ngoài nhánh được ghi thêm cho khách mới,
  lệnh cấm giữ trong nhánh được giữ lại ở khách nguồn, ở một nút người đó đã có membership (không ai thêm nút nào). Role
  vừa cho vừa cấm: chỉ phần cấm, trong role `<role>-bans`. Kế hoạch nêu số và tên role (`auth.split_bans_carried`,
  `auth.split_bans_kept`).
  Vì: không có nó thì tách khách là bỏ cấm. Không mang cả role vừa cho vừa cấm: phần cho chưa chắc có hiệu lực ở bên kia.
  Không chặn lượt tách: đã có cách giữ đúng phần cấm. Gộp lại: dòng thêm giữ ID membership cũ, role `-bans` có ID suy từ
  role gốc (hai nhánh tách từ một khách rồi cùng gộp về không trùng tên); lệnh cấm khách nhận đang áp cho chính người đó
  không chặn lượt gộp.
  Người chỉ có membership trong nhánh thì khách nguồn không giữ lệnh cấm: họ không còn quyền gì ở đó. Gộp lại không bị
  chặn: `auth.merge_ban_spreads` chỉ xét người đang có membership ở khách nhận.
  Kernel: `RelocationCheck::complete_split` (transaction chép), `keep_on_split` (transaction dọn, trước khi xoá) và
  `split_warnings`, hạng thử nghiệm, hỏi cả khi `applies` trả `false` cho lượt tách để bước đóng băng không đọc thêm.
- **Tách khách chép nhà cung cấp đăng nhập ở nguyên trạng thái bật** (23/12/2026, do AI chọn): kế hoạch nêu tên TỪNG cái
  đang bật (`auth.split_providers_on`), nói rõ bên quản nó vẫn đưa được người vào khách mới; `docs/OPERATIONS.md` ghi việc
  rà lại sau khi tách. Vì: tắt thì nhân sự nhánh chỉ đăng nhập bằng nó mất đường vào ngay lúc tách. Khác lượt gộp (sang ở
  trạng thái tắt): khách mới chính là nhánh đang dùng nó, không ai ở khách mới bị thêm một đường vào lạ.
- **Bảng một dòng mỗi khách khi gộp** (22/12/2026, do AI chọn): khách nhận chưa có dòng thì dòng sang; hai bên cùng có
  thì giữ dòng khách nhận và bỏ dòng khách bị gộp cùng dòng con (kế hoạch báo `drop`, cảnh báo
  `relocation_rows_dropped`), hoặc module gộp bằng hook `CombineRow`. Bên nào đã có dòng ghi ở cuối bước đóng băng
  (`options.occupied`), các bước sau dùng bản đó: chính bước chép ghi dòng vào bảng ấy. Kernel gọi hook đúng một lần mỗi
  lượt nhờ dấu trong `kernel_relocation_merges`: MỌI lượt gộp ghi nó cùng transaction chép (kèm số dòng từng bảng), xoá
  khi lượt xong; có dấu thì bước chép và bước kiểm không đụng lại phần của kernel (module bỏ lại dòng, sửa hay xoá dòng
  con: khoá ở nguồn không còn nói đúng đích; mọi bảng đã so trong transaction chép). Hook lỗi gì cũng rollback, lượt `failed`, hai khách phục vụ lại. Khai như bảng thường mà hai bên cùng có dòng: xung đột
  `one_per_tenant` của kế hoạch. Không có khoá unique chỉ gồm `tenant_id`: chặn (`tenancy.relocation_not_one_per_tenant`).
  Bảng luật bắt giữ không được đi theo bảng giữ dòng khách nhận (`tenancy.relocation_retained_follower`).
  Vì: khách nhận tiếp tục hoạt động nên trạng thái của nó đúng; cộng dồn chạy lại sau khi đã commit thì sai số mà không
  ai biết. Không có luật cộng dồn dựng sẵn trong kernel: hook viết được mọi luật.
- **Module từ chối cả lượt tách / gộp bằng `RelocationCheck`** (đóng góp trong `start`; module đang tắt đăng ký cùng
  check trong `dormant` bằng `DormantContext::relocation_check`, vì bảng của nó vẫn đi theo lượt), cho điều không bảng
  nào trả lời một mình (trần của khách nhận). Kernel hỏi ở kế hoạch (lý do chặn, dịch theo ngôn ngữ người gọi), lúc bắt
  đầu (lý do đầu thành lỗi), và cuối bước đóng băng (khách nhận của lượt gộp còn ghi được tới đó): từ chối thì lượt
  `failed` trước khi chép, các khách phục vụ lại. Vì: lỗi sau khi đã đóng băng mà không có đường lùi thì khách kẹt 503.
  Check của module tắt chỉ được hỏi khi database nguồn có bảng của module (không dòng nào đi thì không có gì để kiểm);
  đích có thể chưa có (`RelocationContext::target_has_module`). Việc của module tắt chỉ bị đánh dấu thất bại SAU lần
  kiểm này, lý do ghi ID lượt; lượt `failed` ở bước đóng băng gỡ đúng dấu của lượt đó trước khi đổi trạng thái — tiến
  trình chết sau lúc đánh dấu mà lần chạy lại bị từ chối thì việc vẫn chờ module bật lại. `applies(kind)` bỏ hẳn check
  không liên quan (webhooks chỉ xét gộp) để bước đóng băng của lượt tách không đọc thêm gì.
- **Khách xem yêu cầu của mình** (`GET /kernel/tenant/relocation-requests/{id}`, tool `kernel.get_relocation_request`,
  kết quả `request`): bỏ hẳn các bảng module để ngoài bản xuất (`Manifest::unexported_tables`: hiện là
  `mail_private_recipients`, `mail_private_blocks`, `privacy_request_link`, `notifications_throttle`) — không số dòng ở
  kế hoạch hay lượt chạy, không xung đột / cảnh báo về chúng, tổng tính lại; câu nhắc tên chúng (kể cả câu thô của
  database), lỗi nội bộ và số xung đột sau kế hoạch thay bằng câu chung; xung đột / lý do chặn bị che thay bằng đúng
  một lý do chặn `tenancy.relocation_withheld` (không số; `ready` giữ nguyên). Nhân sự nền tảng thấy đủ (họ chạy lượt).
  Bảng theo bảng ẩn (mọi tầng) tự ẩn theo, tính lúc khởi động (không bắt module khai): bảng `follow` / `handled_by`
  bảng ẩn (dòng con, dẫn xuất) — khỏi bản xuất lẫn góc nhìn này; bảng `referenced` bởi bảng ẩn — chỉ khỏi góc nhìn này
  (là dữ liệu riêng, như tài khoản, vẫn vào bản xuất). Hàng đợi job / event (`must_be_empty`) cũng ẩn (số việc chờ gồm job ẩn), cùng lỗi nêu số việc chờ
  (`tenancy.relocation_drain_timeout`, `tenant_move_busy` → câu "chạy lại sau"). Job ẩn khỏi nhân sự của khách
  (`EnqueueOptions::hidden`, cột `hidden` thêm bằng bước bảng phụ `h0003_jobs_hidden`; `mail` dùng cho thư riêng tư):
  không có trong dead-letter (`kernel.jobs.read` là quyền của khách), chạy lại theo id trả 404, không theo dõi được
  (`runs::track` từ chối); người vận hành vẫn thấy và chạy lại (`autoxide jobs failed` / `retry`, không ghi event vào
  khách). Sổ (database, bảng) có cột, theo từng database đang mở, đọc database chính lúc khởi động; không có trong sổ
  thì nơi lọc hỏi lại database (không coi "thiếu sổ" là "không có job ẩn"; sổ có trần, quá thì làm lại); job thường
  không nêu cột (đường nóng không hỏi thêm), chỉ job ẩn hỏi database qua chính transaction. Job ẩn dựng lại dòng cũ
  (`unique_while_pending`) đặt lại `hidden`; job thường dựng lại dòng của job ẩn thì dòng giữ ẩn (ẩn thừa, không lộ —
  job ẩn dùng khoá riêng). `runs::track` (đường hiếm: sandbox, API thử nghiệm) tra thêm cột `hidden` của đúng job đó
  trong transaction ghi để từ chối job ẩn. Giới hạn: module bỏ rồi tạo lại bảng job thì bảng mới không có cột (hàm tạo bảng phụ của
  migration đã phát hành không sửa) — job thường vẫn chạy, job ẩn bị từ chối (lỗi 500: luồng công khai gửi thư
  riêng tư của module như vậy trả khác nhau theo địa chỉ khớp hay không — `mail` không tạo lại bảng job), và dời khách từ database cũ (bảng tạo lại
  có cột) sang placement dựng mới (không có) lỗi ở bước chép; binary cũ còn chạy sau khi `h0003` áp dụng (triển khai
  cuốn chiếu) hay `migrate down` gỡ `h0003` thì dead-letter của khách lại thấy job ẩn (gỡ cột khi máy chủ đang chạy:
  dead-letter lỗi 500 tới khi khởi động lại; bản sao đọc trễ ngay sau `h0003`: lỗi 500 một lúc); job của `privacy` cho bảng
  không xuất `privacy_request_link` không xếp ẩn (xếp như nhau dù địa chỉ khớp hay không, event của nó đã công khai cùng
  thông tin); câu `tenancy.relocation_withheld` luôn tiếng Anh như phần còn lại của kế hoạch đã lưu.
- **Gộp ánh xạ dòng dựng sẵn trùng nhau** (`Relocation::merge_remap(table, references, hook)`, trait `MergeRemap`):
  hai khách độc lập cùng có dòng dựng sẵn mang tên duy nhất (role `admin`), gộp thì trùng unique. Module trả cặp một-một
  (id ở khách bị gộp, id dòng sống ở khách nhận mà khách bị gộp không giữ) theo cột `id`, tối đa 1000; cặp `X → X`
  (tách rồi gộp lại) bỏ qua nhưng vẫn tính một-một.
  Kernel bỏ dòng được ánh xạ và các dòng `follow` nó (mọi tầng; điều kiện thêm vào lựa chọn của từng bảng nên chép và
  kiểm cùng một tập), viết lại cột UUID khai trong `references` và cột `by_column` của bảng `referenced` trên nó khi
  chép; kế hoạch so khoá unique / khoá chính, bước kiểm so khoá chính SAU khi viết lại, nên giá trị viết lại trùng ở
  khách nhận là xung đột `unique` của kế hoạch, không phải dòng bị bỏ im lặng. Hook hỏi ở kế hoạch và cuối bước đóng
  băng (như `RelocationCheck`); câu trả lời lúc đó lưu vào lượt (`options.remaps`), bước chép và kiểm dùng bản đã lưu
  (cùng một bản đồ dù hook không tất định); bước dọn của lượt gộp xoá hết dòng của khách bị gộp, không cần bản đồ.
  Lượt gộp rút hàng đợi của CẢ khách nhận (event chưa giao, job tới hạn) như của khách bị gộp; hết giờ thì lượt `failed`, chưa chép gì.
  Vì: việc chờ ở khách nhận nói về dữ liệu của riêng nó lúc ghi. Giao sau khi gộp thì nó áp lên dữ liệu vừa sang: tài khoản đã xoá ở khách
  nhận mà người đó còn tài khoản ở khách bị gộp thì file riêng của họ bị xoá theo.
  Cuối bước đóng băng của MỌI lượt gộp tính lại xung đột unique / tham chiếu (khách nhận ghi được tới lúc đó): có thì
  dừng lượt. Dòng mà khách KHÁC của database đích giữ khoá chính (`taken`, bản sao giữ lại khi tách; tra theo lô bằng
  cột UUID đầu của khoá) hay giá trị unique toàn cục: kế hoạch báo; bước chép (tách lẫn gộp) kiểm lại trước khi ghi gì,
  rồi lượt gộp kiểm lần nữa trong transaction chép (`ON CONFLICT DO NOTHING` bỏ im lặng dòng ghi chen) — có thì
  rollback, lượt `failed` (`tenancy.relocation_rows_refused`), các khách phục vụ lại. Vì: chép lại không bao giờ qua, và
  không được giữ hai khách đóng băng chờ người gỡ dòng của một khách không liên quan. Từ chối: dòng đích thiếu
  (`tenancy.relocation_remap_missing`), sai hợp đồng (mỗi luật một mã `tenancy.relocation_remap_*`, câu dịch trọn,
  không chèn câu tiếng Anh làm tham số: nhiều-một, một dòng sang hai,
  dòng nguồn không có, cột không phải UUID hay là cột khoá AAD của cột niêm phong, một cột trỏ hai bảng có ánh xạ, bảng
  kernel không chép, bảng `referenced` theo cột khác `id`, bảng luật bắt giữ ở mọi tầng `follow`); khai cột `follow` làm
  tham chiếu thì báo lúc khởi động. Lỗi của hook (database) là lỗi của bước, chạy lại được. Bước dọn của lượt gộp xoá
  bảng không giữ trước bảng đã đi (dòng ở lại có khoá ngoại không cascade không chặn).
  Vì: đổi tên một bên bằng tay làm mất ý nghĩa "role hệ thống"; ánh xạ giữ dòng của khách nhận (khách nhận quyết quyền).
  Giới hạn: module khác không được giữ ID của bảng có ánh xạ (không ai viết lại cho nó). Tách không dùng.
- **Tách / gộp đếm lại sổ dùng hạn mức** (`Entitlements::recount`; gói của kernel gọi đối soát của khách đó): khách
  nhận ngay sau bước chuyển (nó phục vụ từ đó; bước dọn có thể lâu) và lần nữa trước `done`; khách nguồn của lượt tách
  sau bước dọn; khách bị gộp thì không (sổ của khách `merged` bị dọn). Vì: lượt chuyển bản ghi (endpoint, người dùng…)
  mà không qua giữ / trả chỗ của module, sổ lệch tới lần job bảo trì kế. Chỉ đếm theo bộ đếm của module đang bật (module
  tắt không đăng ký bộ đếm): hạn mức của module tắt giữ số cũ tới lần job bảo trì đầu sau khi module bật lại. Bộ đếm
  của module đọc `read_latest()` (luật dữ liệu dẫn tới một lần ghi), không thì sổ có thể đếm thiếu bản ghi vừa chép.
  Lỗi chỉ ghi log, job bảo trì sửa sau; lượt không dừng vì sổ.
- **Xoá hẳn**: chỉ khách không phục vụ (`suspended`, `merged`, `provisioning`, `abandoned`); xoá mọi dòng cấp khách +
  file trừ `retained_tables` ở placement của khách; bản sao ở placement khác xoá hết, cả `retained_tables` (mở hết
  trước khi xoá gì); giữ bia mộ `deleted`, slug không
  dùng lại. Lượt dời / tách / gộp còn dở hay lease của khách còn bên giữ → 409. Lần xoá giữ chính lease đó tới khi xong
  (28/12/2026, do AI chọn) và kiểm lại nó cùng trạng thái, nơi ở của khách trước mỗi commit xoá dòng và theo nhịp khi xoá
  file. Vì: ID của khách dở dang được lượt tách sau dùng lại, lần xoá chạy muộn sẽ xoá dữ liệu của khách mới.
  Câu trả lời "còn giữ" đọc muộn hơn nửa hạn lease (máy đứng lâu) thì coi như đã mất: xoá file không nằm trong
  transaction nào nên chỉ dựa vào đó. Huỷ khoá thì không dựa vào đồng hồ: chỉ huỷ đúng phiên bản khoá đã đọc trước khi hỏi
  (mục "Cây khoá dữ liệu lưu trữ"), vì huỷ nhầm khoá của khách mới thì không cứu được. Mỗi lệnh xoá ngoài database có
  hạn 30 giây. Khách đang bị xoá thì không mở lại được (409 `tenant_provisioning_busy`); lần xoá đã treo quá hạn giữ thì
  mở lại được, và nó mất khách. Khách còn khách con (chưa xoá, gộp hay bỏ dở) thì không xoá hẳn được (409
  `tenant_has_children`): không tự chuyển khách con lên trên, vì người vận hành phải quyết chúng thuộc về ai.
  Giới hạn: lần xoá chết giữa chừng thì 10 phút sau mới xoá lại hay mở lại được; lệnh xoá một file đã gửi đi lúc máy chủ
  treo thì không rút lại được.
  Căn cứ: chứng từ kế toán giữ theo Luật Kế toán 88/2015 Điều 41; nhật ký hệ thống (audit) ít nhất 12 tháng theo NĐ
  333/2026/NĐ-CP Điều 16 khoản 6 điểm c (`retained_tables`; module tự xoá khi hết hạn — mục "Thời hạn giữ audit").
- **Lease dựng / gieo lại khách theo đồng hồ database điều khiển**, so trong câu lệnh, để máy lệch giờ vẫn thống nhất
  ai giữ; một lúc một lượt gieo một khách.
- **Khách mới của lượt tách do chính lượt tách gieo và kích hoạt**: `provision` khách trong lượt dời / tách / gộp dở bị
  từ chối, kiểm trong transaction lấy / làm mới lease và kích hoạt.
  Lượt dời chỉ bắt đầu khi không ai giữ lease.
  Giới hạn: lượt tách / gộp không đọc lease; bắt đầu ngay sau lần kiểm với khách `active` đang gieo lại thì phần gieo còn
  chạy tới lần làm mới kế (`renewing`, ≤ `PROVISION_RENEW`, 2 phút). Chấp nhận vì gieo lại khách `active` là việc tay
  hiếm, seed idempotent.
- **Event của khách về dòng ở database điều khiển ghi cùng transaction với thay đổi** (28/12/2026, do AI chọn): khách
  ở `main` thì vào thẳng `kernel_events`; khách ở placement khác thì transaction đó xếp job
  `kernel.record_tenant_event` mang event đã dựng sẵn, job ghi vào database của khách (đúng một lần, chờ khi khách đang
  dời). Vì: tạm khoá khách phải được dù placement của nó hỏng, mà nhật ký không được thiếu ai khoá và lý do.
  Khách đã gộp thì event vào khách nhận, nơi nhật ký của nó đã sang; khách đã xoá hay bỏ dở thì bỏ event.
  Giới hạn: event tới nhật ký trễ tới khi placement sống lại (thử 200 lần, vài ngày, rồi vào danh sách job hỏng); payload
  (lý do, IP) nằm ở hàng đợi database điều khiển tới khi job xong; job hỏng hẳn thì tới 90 ngày, kể cả khi khách đã xoá.
  Khách đã gộp rồi bị xoá hẳn trước khi job chạy lại thì event mất; máy chủ chết ngay sau khi ghi rồi khách bị gộp trước
  lần chạy lại thì event giao hai lần (nhật ký không trùng vì khoá là id của event).
- **Đổi nơi lưu file của placement và đưa khách vào placement xếp hàng trên dòng placement** (28/12/2026, do AI chọn):
  `set_storage` khoá dòng rồi mới đếm khách; tạo khách, tạo sandbox, lúc lập lượt và lúc chuyển của lượt dời / tách giữ
  khoá chia sẻ tới khi commit. Còn lượt dời chưa xong tới hay từ placement đó thì đổi nơi lưu cũng bị từ chối (khách mới
  của lượt tách đã được đếm). Vì: khách vào đúng lúc đó, hay file đã chép trước lúc đổi, nằm ở nơi lưu cũ.
- **Trạng thái cuối `deleted`, `merged`, `abandoned`**: không mở lại, không dựng lại, không gán gói, vì mở lại thì có
  khách "sống" mà dữ liệu đã mất hay thuộc khách khác. Khách dựng dở muốn xoá thành `abandoned` (không phải
  `suspended`) để chỉ còn đường xoá. Chỉ `active` / `suspended` đổi tay.
- **Xuất toàn bộ dữ liệu khách do kernel làm** (JSON Lines qua `files`, bỏ cột secret và nội dung file nhị phân), giữ
  `AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS` (30).

### Tên miền riêng
- **Xác minh bằng TXT qua `DnsTxtLookup`** (`hickory-resolver`; test dùng `FakeDns`); từ chối IP, `localhost`, host nền
  tảng. Nhiều khách được cùng chờ một tên miền, khách xác minh trước thắng; `verified` kiểm lại định kỳ.
- **Hàng chờ xác minh công bằng** (28/12/2026, do AI chọn): tên chưa tra lần nào tra trước, nửa lô để dành cho tên tra lâu nhất;
  mỗi khách chờ tối đa 50 tên (409 `tenant_domain_pending_limit`); 16 lần tra DNS cùng lúc; kiểm lại tên đang dùng là
  job riêng (`kernel.recheck_domains`); một tên lỗi không dừng lô; gỡ rồi thêm lại giữ chỗ cũ trong hàng. Vì: một khách
  thêm hàng loạt tên không có bản ghi thì khách khác không bao giờ được xét.
  Giới hạn: gộp khách có thể đưa khách nhận qua 50 tên chờ; tên đã có vẫn được xét, chỉ không thêm được nữa.
- **Chỉ lượt kiểm hằng ngày đếm số lần trượt** (28/12/2026, do AI chọn): xác minh tay chỉ đưa số đếm về 0 khi thấy bản
  ghi, không thấy thì chỉ ghi lý do. Vì: bấm vài lần lúc DNS chưa lan không được làm mất website đang chạy.
- **Module biết website của chi nhánh nào qua extractor `tenancy::RequestDomain`, hạng ổn định** (22/12/2026, do AI
  chọn, theo yêu cầu của module ở repo riêng): `name()` = tên miền riêng mà request tới, `org()` = nút gắn với nó.
  Vì: extractor chứ không phải hàm trên `TenantContext`, vì ngữ cảnh khách còn đi vào job, event và cache — ở đó không có
  "tên miền của request", câu trả lời rỗng dễ bị hiểu nhầm là "cả khách". Đọc từ ảnh chụp tên miền có sẵn (không thêm
  câu truy vấn); chủ và nút lấy từ cùng một dòng rồi so với khách của request, nên khách chọn bằng header trên tên miền
  của khách khác không nhận được nút đó. Gắn / gỡ nút bỏ ảnh chụp ngay ở máy chủ đó, và lượt đọc kế tiếp
  đọc primary (bản sao trễ không đưa nút cũ trở lại).
  Header `Autoxide-Tenant` nêu đúng khách của tên miền thì vẫn là website của tên miền (client hay gửi kèm header).
  Gộp khách: tên miền không gắn nút của khách bị gộp theo nút gốc cũ của khách đó, để website của họ không thành
  website của cả khách nhận.
  `Origin` không tính: trang ở tên miền chi nhánh gọi API ở địa chỉ chung thì rỗng.
  Giới hạn: `Host` ai cũng gửi được nên chỉ để chọn dữ liệu công khai, không phải phân quyền; máy chủ khác thấy thay đổi
  sau tối đa `AUTOXIDE_TENANCY_CACHE_SECONDS`; chế độ `single` luôn rỗng (tên miền riêng chỉ có ở `multi`).

### Cây tổ chức, uỷ quyền, cài đặt
- **Cây là của kernel** (`kernel_org_units`, `kernel_org_closure`), vì lọc theo nhánh cần subquery ở mọi module; `OrgTree`
  là công cụ duy nhất đổi và tra, module lọc nhánh bằng `OrgTree::subtree`. Nghĩa nút thuộc `organizations`. Nút gốc
  ID = ID khách; dữ liệu cấp khách mang `org_id = tenant_id`. Nhóm nút chỉ để báo cáo, không cấp quyền.
- **Độ sâu quyền `Scope { Own, Unit, Subtree, Tenant }`**; permission theo nút khai bằng `ScopedPermission`, KHÔNG có
  `require` / `has`, vì "có quyền ở một nút nào đó" không nói gì về bản ghi đang xét (lỗi đã lặp ở nhiều module). Handler
  chốt sớm `may_attempt`; kiểm bản ghi `require_at` / `require_write_at` / `check`; danh sách `scope`.
- **`own` đọc ở mọi nút, GHI chỉ trong nhánh của nút grant `own`**; lệnh ghi (cả chia sẻ / trao quan hệ) kiểm bằng hàm
  ghi. API key gắn nút là hàng rào.
- **Endpoint webhook là cấu hình của nút (`OrgTarget::unowned`)**: `webhooks.manage` ở độ sâu `own` quản lý mọi endpoint
  của nút như `unit`. `owner_id` là người chịu trách nhiệm (người sửa / bật lại sau cùng), không phải chủ bản ghi;
  ghi rõ ở `docs/ACCESS.md`.
- **Một cách khai duy nhất**: `ScopedPermission::new`, đích `OrgTarget::owned` / `unowned`, nút mặc định
  `default_unit` (422 `org_required` chung, không mã riêng của module; key gắn nút: chỉ phần giao của grant với rào —
  grant phủ rào cho nút rào, grant trong rào cho nút của nó, không còn gì thì 403 `org_out_of_scope`, như key chỉ bản
  ghi đã chọn). Đường cũ (`Permission::scoped`,
  `OrgTarget::new`, `Principal::grants` / `home_org` công khai) đã gỡ khỏi kernel; `grants` / `home_org` chỉ còn nội bộ
  kernel. Luật `scoped-check` (không baseline) đỏ khi crate chỉ kiểm "có ở đâu đó", hay khai permission theo nút mang
  kiểu `Permission` (lách kiểu); cố ý thì `// scoped-check: <lý do>`.
  Giới hạn: tính theo cả crate, không bắt một đường phụ quên kiểm — phần đó do test rò nhánh và người rà.
- **`is_session()` chỉ đúng cho phiên đăng nhập của chính người** (`Credential::Automation`, `Job` tách riêng), để chỗ
  "chỉ phiên của người" (duyệt, tạo credential, xác nhận) không tự loại từng đường vào.
- **Vào khách con** bằng `Autoxide-Tenant` + credential khách nhà, kernel hỏi `Authenticator::enter` mỗi request;
  `auth_delegation` ở khách CHA; API key và người mua không vào bằng uỷ quyền; không ghi event mỗi lần vào. Khách nền
  tảng chỉ vào khách khác bằng support grant, không bằng delegation. Khách con thu hồi được delegation mình nhận; khách
  cha vẫn thu hồi được.
- **Cây khách cha–con theo đường dẫn, sâu tối đa 32 tầng.** `kernel_tenants.path` = id (32 chữ hex) của tổ tiên từ gốc
  xuống rồi của chính khách; tổ tiên và con cháu (trang keyset trên index `(path, id)`) đọc từ đó, không đi từng tầng.
  Ghi path (tạo khách có cha, tách giữ cha, gộp) khoá cây trước khi đọc path. Quá 32 tầng (gốc là tầng 1) → 409
  `tenant_too_deep`, kiểm ở service khi tạo / tách / gộp và kiểm lại dưới khoá.
  Không tạo khách con dưới khách chưa dựng xong, đã gộp, đã xoá hay bị bỏ dở (409 `tenant_parent_unavailable`): trạng
  thái của cha kiểm dưới khoá cây và khoá dòng của cha, nên khách con tạo cùng lúc với bước chuyển của lượt gộp thì theo
  sang khách nhận hoặc bị từ chối.
  Vì: index B-tree của Postgres giới hạn khoá ~2700 byte (~84 tầng); 32 tầng (1024 byte) xa ngưỡng mà dư cho cây thật.
  Giới hạn: bản cài cũ có chuỗi sâu hơn 32 tầng thì migration `m0005_tenant_path` cắt path thành khúc 32 tầng (khách ở
  tầng 33, 65… thành gốc của khúc); `parent_id` giữ nguyên.
- **Một hệ cài đặt `SettingSystem`, hai phạm vi, mỗi khoá một phạm vi**: cấp khách (kỹ thuật, đối tác, link, có secret)
  và theo cây (chính sách theo cửa hàng, kế thừa nút gần nhất). Biến môi trường là mặc định; giá trị lưu mà sai thì dùng
  giá trị chung. Module đọc `SettingSystem`, không phụ thuộc `organizations`.
- **Kiểm cài đặt bằng dữ liệu của khách** (trait ổn định `tenancy::SettingGuard`, module `contribute` trong `start` cho cài
  đặt của CHÍNH nó, cấp khách hay theo nút): chạy ở mọi đường đặt / gỡ (REST, GraphQL, nhân sự nền tảng, MCP, cài đặt theo nút),
  sau quyền và step-up, trong transaction ghi sau khoá cài đặt của khách; thấy giá trị sắp lưu và cài đặt khác của
  khách; lỗi của module tới người gọi nguyên vẹn. Cả nhóm bộ kiểm của một lần lưu có 2 giây, quá thì 503 và không lưu.
  Vì: giá trị đúng dạng vẫn có thể sai cho khách này lúc này (chuyên mục mặc định không tồn tại, `auth.sso_only` khi chưa có tài
  khoản khẩn cấp). Kiểm trong transaction để hai lần lưu không cùng lọt; có hạn vì trên SQLite nó giữ chỗ ghi duy nhất.
  Giới hạn: không chặn dữ liệu đổi cùng lúc hay về sau — module tự kiểm chiều ngược (gỡ thứ cài đặt cần) hay bỏ qua giá trị
  không còn hợp lúc đọc. Không chạy khi chép sang sandbox, tách / gộp khách, khôi phục, dời nút.
- **`kernel.setting_changed` mang giá trị cũ và mới**, trừ cài đặt bí mật: khai bí mật bây giờ HAY dòng cũ đã niêm phong thì
  không mang bên nào; cài đặt không ai khai nữa (`prune`) cũng không mang. Mọi lần lưu giữ khoá cài đặt của khách nên
  `before` là đúng giá trị bị thay. Webhook nhận event chỉ khi người tạo có `kernel.settings.manage` (`EventInfo::personal`).
- **Hạn mức số nút giữ chỗ theo từng lần tính** (`organizations`): tạo nút dùng mã `organizations.unit:<id>`, bỏ lưu
  trữ / đổi loại mỗi lần một mã mới `organizations.unit:<id>:<slot>`; dòng nút nhớ mã đang tính (`quota_slot` chung,
  `type_slot` theo loại), lưu trữ / đổi loại trả đúng mã đọc trong transaction đã khoá.
  Vì: `reserve` idempotent theo mã — một mã cố định cho mỗi nút làm lệnh song song "giữ" chỗ của nhau rồi trả mất.
  Giới hạn: lệnh đang chạy giữ chỗ riêng nên N lệnh bỏ lưu trữ cùng lúc tạm giữ N chỗ; xác nhận gặp
  `limit_hold_missing` (mã đã bị lệnh sau trả, hay quá hạn) không báo lỗi — job đối soát sửa lệch.
- **Chuỗi nút cha (`ancestors`) cho người xem được một nút** (chủ dự án, 14/12/2026): trả id, tên, loại của mọi nút cha
  để dựng đường dẫn "Công ty › Chi nhánh › Phòng"; chi tiết khác (cài đặt, địa chỉ, người phụ trách…) chỉ cho nút người
  gọi được xem. Giá trị cài đặt hiệu lực ở nút người gọi xem được (kể cả phần kế thừa và `source_unit_id`) là của chính
  nút đó, không tính là lộ; `OrgDirectory` không lọc theo quyền nên bên gọi chỉ đưa ra id / tên / loại của nút người xem
  không đọc được.
- **Địa chỉ của nút qua `AdministrativeUnits`** (`organizations`, tuỳ chọn): kiểm bằng trait của module `address`
  (khai `optional`), lưu JSON của `Address` (mã, tên lúc ghi, dòng) trong `organizations_unit.address`, không foreign
  key; lỗi địa chỉ báo cùng các trường khác. App không có module `address` → 422 `organizations.address_unsupported`
  ở trường `address` (không lưu địa chỉ chưa kiểm).
- **Cài đặt theo nút đổi tên** (`organizations` thực thi `OrgSetting::renamed_from`): kho cài đặt trình bày dòng khoá
  cũ dưới khoá mới (đã `convert_old`) ở nút chưa có giá trị khoá mới — đúng ngay sau nâng cấp; job
  `organizations.move_renamed_settings` (mỗi giờ, mọi database) chuyển hẳn trong một transaction, chạy lại vô hại. Khoá
  mới đã có giá trị: giữ nó, bỏ dòng cũ. Không chuyển được: giữ dòng cũ, log cảnh báo mỗi lượt. Đặt / xoá giá trị khoá
  mới ở một nút bỏ luôn dòng khoá cũ ở nút đó (cùng transaction), để giá trị cũ không hiện lại.
  Giới hạn: lúc đọc, nút có dòng không chuyển được dùng giá trị kế thừa / mặc định (chỉ báo qua log) tới khi người vận
  hành sửa dòng đó.
- **Dời nút không mở rộng quyền của người dời** (`service/widening.rs`): tính như kernel tính quyền ghi. Grant `own` ghi được bản
  ghi của mình ở cả nhánh, nên dời nút vào dưới nút có grant `own` là thêm quyền với bản ghi của mình ở nút đó. API key, client
  OAuth, luật tự động, job: xét theo quyền đầy đủ của người đứng sau (`Recheck`), không tra được thì 403
  `organizations.move_needs_session` — quyền hẹp của credential không nói gì về quyền người đó nhận thêm.
  Giới hạn: quyền còn chờ bật xác thực hai bước không tính (module không đọc được); chỉ người đứng sau, không xét đồng nghiệp.
- **Từ chối nút chờ duyệt** là `pending → archived` (`organizations.units.manage`), không thêm trạng thái hay lệnh riêng: nút
  vào lưu trữ kèm lý do, trả chỗ hạn mức, vẫn mở lại được; event `organizations.unit_status_changed` như mọi lần đổi.
- **Lưu trữ theo cây** (`organizations`): lưu trữ nút còn nút con chưa lưu trữ → 409 `organizations.unit_has_children`;
  bỏ lưu trữ nút dưới cha đang lưu trữ → 409 `organizations.parent_archived`. Không lưu trữ cả nhánh một lần.
  Vì: nút con `active` dưới nút lưu trữ vẫn tính hạn mức mà không ghi được; chặn đơn giản hơn và không lặng lẽ đổi
  trạng thái (hạn mức, event) của nhiều nút người gọi có thể không quản lý được.
- **Sửa / dời nút: 404 khi không đọc cũng không ghi được nút, 403 `org_out_of_scope` khi đọc được mà không ghi được**,
  để agent biết cần xin quyền thay vì tưởng nút không tồn tại; quyền ghi không kèm quyền đọc vẫn sửa được.
- **Đổi loại nút qua `PATCH /units/{id}` (`unit_type`)** với `organizations.units.write`, không phải lệnh riêng (chủ dự
  án cho đổi loại, 11/12/2026): không đổi gốc, không thành `tenant`; chỉ nút ghi được (đang hoạt động). Giữ chỗ loại mới
  trước transaction, xác nhận sau commit rồi trả chỗ loại cũ; mức chung không đổi. Event `organizations.unit_updated`.
- **`ConnectionStatus::record` ghi gộp**: `last_used_at` trễ tối đa 1 phút, để mỗi lần gọi đối tác không thành một lệnh ghi.
- **Cache id nút gốc theo khách** (`organizations`): nút gốc không bao giờ bị xoá nên id không đổi; bộ nhớ tăng theo số
  khách, cố ý (một UUID mỗi khách).
- **Index uỷ quyền theo role** `(tenant_id, role_id, id)` trên uỷ quyền chưa thu hồi (`auth_delegation_role_live_idx`): mọi
  request vào khách con bằng uỷ quyền và `GET /auth/me/tenants` tìm uỷ quyền theo role của người ở nút gốc; `id` cuối để
  SQLite đi thẳng theo thứ tự. Hạn (`expires_at`) so với giờ hiện tại nên không nằm trong điều kiện index.
- **`GET /auth/me/tenants` dùng `page_of`** (gộp ba nguồn ở nhiều database: khách nhà, uỷ quyền, lần cấp hỗ trợ; keyset trong
  database không làm được). Không có trần cứng; trần mềm là tập của MỘT người (vài chục dòng trong thực tế).

### Gói, quyền dùng, hạn mức
- **Gói là dữ liệu của kernel** (`unstable::entitlement`; module công bố `dyn Entitlements` thì thay). Chưa có gói / hạn
  mức không đặt → không giới hạn; khách nền tảng luôn không giới hạn.
- **Chỉ nhân sự khách nền tảng quản lý khách và gói** (`require_platform`), vì admin khách nào cũng có mọi permission.
  `contribute::<dyn TenantSeed>` phải idempotent (tạo khách chạy lại được).
- **Module bị gói tắt**: route 403, job hoãn không tính lượt thử, event bỏ qua. Module nền không nên để gói tắt.
  Ngoại lệ: `auth.user_deleted` luôn tới module đăng ký đúng tên đó, kể cả gói không có module hay gói chỉ đọc, thử lại
  tới khi xong. Vì: event bị bỏ qua không giao lại, nên dữ liệu của người đã xoá sẽ nằm lại mãi. Người không có tài khoản
  không đi đường event: `privacy` gọi thẳng `SubjectData` của mọi module, không hỏi gói (mục "Xuất / xoá người không có
  tài khoản ở mọi module"); `privacy.subject_erased` chỉ là dấu kiểm toán, giao như event thường.
  Căn cứ: Luật 91/2025/QH15 Điều 4 khoản 1 (quyền xoá; do AI rà, nguồn ở mục "Căn cứ và phạm vi", chương Dữ liệu cá
  nhân).
- **Việc luật bắt buộc vẫn chạy khi khách chỉ đọc** (22/12/2026, do AI chọn): một dấu `allowed_while_read_only()` trên
  `Routes`, `Tool`, `JobRegistration`, `Subscription` gỡ cả chỉ đọc do người vận hành lẫn chỉ đọc do gói; module nào
  cũng khai cùng cách. Chỉ cho việc người ta có quyền làm bất cứ lúc nào và việc làm nốt quyền đó (rút đồng ý, huỷ nhận,
  xoá / gỡ theo yêu cầu, link xác nhận trong thư), và sổ sách luật đặt hạn (sự cố dữ liệu). Chỉ gỡ "chỉ đọc": đăng nhập,
  permission, khách tạm khoá, module ngoài gói vẫn chặn. Đang đánh dấu: `auth` tự xoá tài khoản (và xác minh lại để
  xoá), nhân sự xoá tài khoản nhân sự khác hay người dùng cuối; `notifications` huỷ nhận, tắt loại tin; `mail` chặn địa
  chỉ, ghi khiếu nại / dội; `privacy` rút đồng ý, yêu cầu của chủ thể, nhân sự xử lý yêu cầu, xuất và xoá chủ thể, sổ sự cố.
  Tool MCP chỉ đánh dấu khi route cùng service, cùng permission đã đánh dấu: `auth.delete_user`, `auth.delete_end_user`,
  ba tool ghi sổ sự cố. Bên nghe event `Removed` của `files` cũng đánh dấu (gỡ và thôi công khai file của bản ghi đã xoá).
  Route nhận cả hai chiều (cho / rút, bật / tắt) tự gọi `TenantDirectory::ensure_writable` cho chiều cho / bật.
  Căn cứ: Luật 91/2025/QH15 Điều 4 khoản 1 (rút đồng ý, xoá, phản đối), khoản 4 (không cản trở việc thực hiện quyền),
  Điều 23 khoản 1, 3 (báo vi phạm trong 72 giờ); NĐ 91/2020/NĐ-CP Điều 13 khoản 4 (người nhận từ chối thì ngừng gửi). Do
  AI rà, nguồn ở mục "Căn cứ và phạm vi" (chương Dữ liệu cá nhân) và "Căn cứ chống thư rác" (`mail`).
  Giới hạn: vẫn chặn, người vận hành phải mở ghi để làm: tool MCP ghi khác (dùng REST), duyệt lệnh của AI agent, lệnh
  xoá qua SCIM, xoá bản ghi dội (cũng là gỡ chặn), ghi ngày sinh của chủ thể, hồ sơ của `privacy`. Lệnh của agent cần
  duyệt vẫn được nhận (202) nhưng hết hạn nếu khách không được mở ghi kịp. Kernel không biết nhân sự xoá tài khoản vì lý do
  gì, nên lệnh xoá nào cũng chạy (vẫn đòi permission và xác nhận lại).
- **Tạm khoá tách khỏi chỉ đọc**: khách chỉ đọc vẫn cho đăng nhập, đặt lại mật khẩu, link trong thư, rút đồng ý.
- **Thứ tự từ chối như nhau ở REST và MCP**, lỗi không tự hết trước `quota_exhausted`, vì 429 + `Retry-After` hứa "chờ
  là được".
- **Hạn mức giữ chỗ TRƯỚC transaction ghi của module** (`reserve` nguyên tử, idempotent theo `reference`), xác nhận khi
  commit, trả khi lỗi; job sửa lệch.
- **`kernel.api_requests`** đếm request + tool MCP đã qua mọi chốt (429 không tiêu lượng); hết lượng chặn mọi module kể
  cả module nền, chỉ endpoint kernel và đăng nhập còn trả lời.
- **Khách đã xoá / gộp không giữ gán gói**; còn sandbox sống thì giữ tới khi sandbox bị xoá, để sandbox không thành
  không giới hạn. Sandbox theo gói khách gốc.

### Feature flag
- **Flag tách hẳn khỏi tính năng gói**: thử nghiệm tạm thời, không mở được thứ gói không cho, gói không đọc flag. Hỏi
  flag chưa khai → `internal_error` để gõ sai làm test đỏ.
- **Nhóm rollout cố định qua mọi bản** (SHA-256, không `std::hash`), tăng phần trăm không tắt ai.
- **`kernel_tenant_flags` là `ephemeral` khi tách / gộp**, vì là thử nghiệm của riêng khách.
- **Ghi đè của khách cần quyền ở nút gốc** (`require_at_root`, ghi đè là của cả khách); rollout toàn hệ thống cần thêm
  `require_platform`.

### Sandbox, báo cáo gộp
- **Sandbox là dòng `kernel_tenants` `kind = sandbox`**, cùng placement với khách gốc, ngoài cây; hạn mức
  `kernel.sandboxes` mặc định 1; hết hạn thì xoá theo luồng xoá khách.
- **Sandbox không gọi đối tác thật**: kernel bọc mọi hợp đồng đối tác bằng bộ giả, quyết theo khách tra sổ (không theo
  dạng mã đối tác); ở `multi` khách không có trong sổ bị từ chối. Mail thật chỉ tới nhân viên được uỷ quyền; webhook chỉ
  tới tiền tố `kernel.sandbox.webhook_urls`; response `noindex`. Kết quả giả không bao giờ là chứng từ pháp lý.
- **Sao cấu hình vào sandbox** bằng `contribute::<dyn SandboxCopy>`; secret không bao giờ sang.
- **Chuỗi sandbox đúng một bậc**: gốc là sandbox → 422 `tenancy.sandbox_nested`, nên không có vòng.

## Hợp đồng cho giao diện

### Dự án giao diện
- **Repo riêng, công khai** cho quản trị và website; chưa làm app di động (chủ dự án).
- **Stack:** TypeScript, Next.js cho cả hai; máy chủ Next.js làm BFF giữ refresh token trong cookie `httpOnly`, vì core
  trả refresh token trong thân JSON; SDK sinh từ `docs/openapi.json` tự gắn `Idempotency-Key`, `Accept-Language`.

### Khung quản trị và mặt tiền (chủ dự án)
- **Menu:** mục hiện khi module bật cho khách và người dùng có permission ở nút đang chọn; thiếu tính năng gói thì vẫn
  hiện kèm nhãn khoá. Module khai mục menu, kernel không viết cứng phân hệ.
- **Hộp việc chỉ hiện yêu cầu duyệt mà người xem quyết được** (phủ phạm vi agent, như lúc quyết), không hiện của nhánh khác; yêu cầu do
  module tạo thì không hiện cho người vào từ khách khác (duyệt sẽ nhận `kernel.approval_members_only`), họ vẫn mở được yêu cầu đó.
- **Hộp việc không nêu `org_id`:** hỏi mọi nguồn mà người gọi có quyền theo đơn vị ở ĐÂU ĐÓ (cùng một luật với tìm kiếm chung: `Gate` ở `ops/sources.rs`), nguồn tự lọc
  dòng theo phạm vi của họ. Vì: đòi quyền ở nút gốc thì người chỉ làm ở một nhánh không bao giờ thấy việc của mình.
- **Hộp việc** tính từ dữ liệu module, không có "Đã xử lý", vì đánh dấu tay làm lệch dữ liệu thật.
- **Website** là mặt tiền bán hàng của một khách; không có endpoint gom dạng JSON không kiểu.
- **Điện thoại:** `NavItem` khai `mobile` (`Primary` / `Secondary` / `Hidden`); `GET /api/v1/kernel/navigation?device=mobile` giữ tối đa 5
  `primary`.

### Endpoint cho giao diện
- **`/api/v1/me/…` dành cho kernel** (`/me/flags`, `/me/permissions`, `/me/can`…); `me` cấm làm tên module.
- **`GET /api/v1/kernel/client-config`** không cần đăng nhập, gom phần của từng module; chỉ giá trị ai xem cũng được,
  không secret.
- **Tên người / nút** qua sổ đối tượng (`auth.user`, `organizations.unit`), nên module không phụ thuộc `auth`.

## Module nền: file, liên lạc, địa chỉ

### Chung
- **Link chéo module qua `ResourceDirectory`** (`resolve`, `resolve_many`, `children`); bộ tra không trả `title` /
  `summary` khi `public = false`.

### mail
- **Gửi qua job.** `Mailer::send` chỉ kiểm rồi xếp job `mail.send` trên database của khách; `lettre` (rustls / `aws-lc-rs`)
  khi có `AUTOXIDE_MAIL_SMTP_URL`, không thì ghi `.eml`. Khách dùng SMTP riêng qua `mail.connection.smtp.*`. Không gửi
  mật khẩu qua mail.
- **Thư cùng transaction với thay đổi: `Mailer::send_in`** (22/12/2026, do AI chọn). Ghi MỘT job `mail.accept` mang cả thư
  vào transaction của module gửi; job đó làm phần còn lại của `send`, chạy lại không gửi hai lần (khoá theo ID job).
  Vì: `send` hỏi sổ dội, đọc khoá của khách, đọc file và mở transaction riêng — làm trong transaction của bên gọi thì
  SQLite (một bên ghi) tự chờ chính mình; để mỗi module tự viết job trung gian là lặp cùng một việc.
  Tài khoản nhận (`to_user`) bị xoá trong lúc job chờ thì bỏ thư, để không tạo lại dữ liệu của người đã xoá.
  Giới hạn: đính kèm hỏng chỉ biết sau commit (job vào dead-letter, không có dòng nhật ký); thư riêng tư bị từ chối vì
  nội dung không được nằm trong bảng job.
- **Thư chờ mà không còn cần gửi: `mail` hỏi lại module gửi ngay trước khi gửi** (24/12/2026, do AI chọn). Thư có
  `Mail::recheck` thì module nêu ở đầu `dedupe_key` (`dyn MailRecheck`) trả lời "còn muốn gửi không"; "không" thì bỏ hẳn,
  nhật ký ghi `withdrawn`. Vì: câu trả lời đọc thẳng dữ liệu của module, nên từ chối có hiệu lực đúng lúc transaction của
  module commit, ở mọi chỗ thư đang chờ (hạn mức, thử lại, dead-letter được chạy lại), không thêm bảng. Không chọn "rút
  thư theo `dedupe_key`": module phải nhớ và rút từng khoá đang chờ, sót một khoá là gửi cho người đã từ chối.
  - Không biết thì không gửi: module tắt thì giữ thư, không tốn lần thử, tối đa 30 ngày rồi `failed` (module bị
    gỡ hẳn thì địa chỉ và nội dung không nằm lại mãi trong hàng đợi); module lỗi thì tính một lần thử. Hỏi trước hạn mức (thư đã rút không tốn lượt), và lần nữa ngay trước khi trao cho máy chủ thư
    (lấy lượt có thể phải chờ chính transaction của lời từ chối). Thư đang được trao cho máy chủ SMTP đúng lúc từ chối thì vẫn đi; lần thử sau hỏi lại.
  - Chỉ thư bật `recheck` bị hỏi; thư tài khoản (`MailPriority::Account`) không bật được, nên thư bảo mật luôn đi.
  - Căn cứ (do AI rà 24/12/2026): NĐ 91/2020/NĐ-CP Điều 13 khoản 4 và Điều 20 khoản 3 (chấm dứt gửi thư quảng cáo ngay khi
    nhận yêu cầu từ chối); còn hiệu lực, nghị định thay thế mới là dự thảo (dự kiến 01/01/2027, xem "Căn cứ chống thư rác").
    Nguồn đọc: bản chữ qtsc.com.vn/uploads/files/2020/09/07/91_2020_ND-CP.pdf; tìm trên web chưa thấy số hiệu văn bản thay thế.
- **`Mailer::rate` chỉ trả con số đang áp** (24/12/2026, do AI chọn): mức mỗi phút, mỗi giờ của thư thường, không nói mức
  đó của gói, của khách hay của máy chủ. Vì: module chỉ cần chia đợt; nguồn của mức là cấu hình của người vận hành.
- **`mail.delivery_failed` không mang địa chỉ hay mã băm địa chỉ** (22/12/2026, do AI chọn): bên gửi nhận lại `dedupe_key`
  của mình, đặt nó theo ID dòng của mình thì tra ra người nhận. Vì: khoá đó đã có sẵn; mã băm là thêm một định danh cá
  nhân trong event và webhook, sống lâu hơn dữ liệu gốc.
- **Lỗi người nhận** chỉ là SMTP 5xx mã `5.1.x` / `5.2.x` (không retry, phát `mail.delivery_failed`); 5xx khác retry.
- **Thử lại vài ngày:** job `mail.send` chạy tối đa 120 lần (`SEND_ATTEMPTS`, qua `EnqueueOptions::max_attempts` của
  kernel; backoff của kernel 2, 4, 8… giây rồi trần một giờ, hệ số 0,5–1) — khoảng 2,3 tới 4,5 ngày trước dead-letter.
  Vì: RFC 5321 §4.5.4.1 gợi ý thử ít nhất 4–5 ngày; 10 lần mặc định (~17 phút) làm relay ngừng nửa giờ là mất thư, kể
  cả link đặt lại mật khẩu. `notifications.deliver` giữ 10 lần: với email nó chỉ giao thư cho `mail`; push / SMS cũ
  vài ngày thì vô ích.
  Giới hạn: thư mang link ngắn hạn có thể tới sau khi link hết hạn.
- **SMTP riêng của khách bắt buộc người gửi riêng:** khách đặt `mail.connection.smtp.url` mà thiếu
  `mail.connection.smtp.from` thì thư `failed` ngay (`mail.sender_missing`, ghi trạng thái kết nối, nút thử kết nối báo),
  không mượn `AUTOXIDE_MAIL_FROM`. Vì: tên miền người vận hành qua máy chủ của khách hỏng SPF / DMARC (thử lại tới hết
  lượt) và là thư mạo tên miền người vận hành.
  Giới hạn: kiểm lúc gửi, không lúc lưu (hai cài đặt đặt lần lượt; chặn lúc lưu làm được bằng `SettingGuard`).
- **Envelope sender:** thư qua SMTP chung dùng `AUTOXIDE_MAIL_RETURN_PATH` làm `MAIL FROM` (không đặt: địa chỉ của
  `AUTOXIDE_MAIL_FROM`); qua SMTP của khách là địa chỉ `From` của khách. Không VERP: thư báo dội (RFC 3464) trích
  `Message-ID`, đã mang khách và thư (mục "Phản hồi dội / khiếu nại gán theo `Message-ID`").
- **`Auto-Submitted: auto-generated` trên mọi thư** (RFC 3834), thêm lúc dựng thư (`compose.rs`) trừ khi bên gửi đã đặt,
  để trả lời tự động (vắng mặt, máy chủ danh sách) không tạo vòng thư.
- **Kết nối SMTP riêng của khách giữ theo ID khách** (không theo URL có mật khẩu), so mã băm URL để biết khách đổi URL,
  dùng lại tới 10 phút; mỗi lần thêm mục thì gỡ mục quá hạn — bộ nhớ không giữ thông tin đăng nhập cũ hay của khách đã
  xoá quá 10 phút sau lần gửi cuối.
- **Chặn địa chỉ theo khách** sau `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` (3) lần dội cứng, một khiếu nại spam hay chặn tay.
  Gửi tới địa chỉ chặn trả `Ok` nhưng bỏ thư, vì không được lộ địa chỉ nào bị chặn (vd qua quên mật khẩu). Chặn vì
  khiếu nại / chặn tay là lời từ chối nhận thư: giữ tới khi gỡ hay chủ dữ liệu xin xoá, không dọn theo hạn.
  Địa chỉ đang chặn vì dội mà bị khiếu nại hay chặn tay thì lý do được nâng lên (event `mail.address_suppressed` ghi lại);
  xoá tài khoản chỉ xoá dòng chưa chặn hay chặn vì dội, giữ dòng là lời từ chối (do AI chọn, 24/12/2026).
  Vì: xoá dòng đó thì thư lại tới người đã từ chối (NĐ 91/2020/NĐ-CP Điều 13 khoản 4). Giữ địa chỉ thường, không
  thay bằng mã băm: khoá băm suy từ `AUTOXIDE_SECRET_KEY`, xoay khoá là mất lời từ chối; chủ địa chỉ vẫn xin xoá được.
- **Thư chờ gửi tới tài khoản đã xoá thì bỏ** (24/12/2026, do AI chọn): bộ gửi hỏi `Users` ngay trước khi gửi, chỉ với bản
  `to` của thư mang `Mail::to_user`; tra lỗi thì thử lại, module `auth` tắt thì gửi như thường.
- **SMTP riêng của khách hỏng thì phát `mail.smtp_failing`** (24/12/2026, do AI chọn) khi một thư tới lần thử 10 vì lỗi của máy chủ
  (không phải lỗi người nhận hay greylisting) mà 15 phút qua không thư nào của khách gửi được; thiếu người gửi thì báo ngay.
  Tối đa một lần mỗi 24 giờ mỗi lý do. SMTP chung hỏng là việc của người vận hành (số đo, log), không báo khách.
- **Hạn mức gửi theo khách** (`Throttle`, phút + giờ): trần từ gói hay máy chủ, khách chỉ HẠ được; thư vượt mức chờ
  FIFO trong ngân sách của nó (thư tài khoản có ngân sách riêng, mục dưới).
- **Nhật ký từng thư** (`mail_messages`) không lưu tiêu đề / thân; người nhận che bớt + HMAC khoá riêng từng khách.
  Vì sao: Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 3 khoản 2 (xử lý đúng phạm vi, mục đích cụ thể) và khoản 3
  (lưu trong thời gian phù hợp mục đích) — giữ đủ để tra soát giao thư, không giữ nội dung. NĐ 13/2023/NĐ-CP hết hiệu
  lực từ 01/01/2026 theo NĐ 356/2025/NĐ-CP Điều 42 khoản 2. Do AI rà 17/12/2026, đọc bản Công báo số 971+972, congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf và NĐ 356 bản ký số
  datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf.
- **Người nhận riêng tư** (`Mail::private_recipient()`, bên gửi đánh dấu lúc gửi; `mail` không biết thư là gì — không
  phụ thuộc module gửi): người quản trị của khách không được biết thư có được gửi hay không. Thư KHÔNG có dòng ở
  `mail_messages` (nhật ký chung mà API REST / MCP / GraphQL, bản xuất dữ liệu khách và bản xuất dữ liệu cá nhân đều
  đọc) mà ở nhật ký riêng `mail_private_recipients` (trạng thái, mã lỗi, `Message-ID`, mã băm người nhận theo khoá dẫn
  xuất khác gồm mã thư, `user_id` của `Mail::to_user`; không API nào đọc), chỉ để bộ gửi theo dõi thư và phản hồi dội
  nêu `Message-ID` tìm đúng thư ở mọi trạng thái. `mail_private_recipients` và `mail_private_blocks` khai
  `Manifest::unexported_tables`: không vào bản xuất dữ liệu khách. Thư không ghi lần dùng kết nối SMTP, không phát
  `mail.delivery_failed`. Sandbox: thư riêng tư tới người nhận không được phép bị bỏ hẳn, không vào hộp thư giả
  (`GET /kernel/sandbox/messages`). Thư đi máy chủ SMTP chung của người vận hành khi có, kể cả khi khách đặt SMTP riêng
  (người giữ máy chủ của khách đọc được người nhận ở log của nó). Cả thư (người nhận, tiêu đề, thân, header) không vào
  payload job (bảng job giữ 7 ngày sau khi xong; payload chỉ cờ `private`) mà ở cột `mail` của nhật ký riêng, xoá
  trắng khi job xong hay bỏ cuộc; lịch dọn xoá trắng thư mà trạng thái đã qua `queued` / `waiting` hay còn chờ mà
  không đổi quá 7 ngày (mỗi lần thử, mỗi lần chờ hạn mức đều ghi lại giờ), xoá hẳn dòng quá hạn nhật ký
  (`AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`); xoá tài khoản xoá dòng theo `user_id`. Khoá chống trùng của bên gửi chỉ
  còn dạng HMAC theo khoá của khách trong `unique_key` của job. Không cc / bcc.
  Dội cứng (lúc gửi, hay phản hồi nêu `Message-ID`) không vào sổ dội (dội về vài giây / phút sau khi gửi, giờ trên sổ
  khớp giờ một yêu cầu) mà thành dấu chặn `mail_private_blocks` (ID = HMAC địa chỉ, không API nào đọc, hết theo hạn sổ
  dội tính từ lần dội cuối; gỡ / xoá dòng sổ của địa chỉ thì gỡ theo): đếm lần dội cùng luật với sổ dội
  (`AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`, mỗi lần tính cách nhau ít nhất 24 giờ) — một lần dội do hộp thư cấu hình sai tạm
  thời không chặn im lặng thư trả lời chủ thể mà không ai gỡ được; đủ ngưỡng thì chỉ chặn thư riêng tư; kết quả
  `suppressed` trả như lần dội cứng đầu của thư thường. Dội cứng nêu `Message-ID` của khách mà không còn bản thư tới
  địa chỉ được báo (dòng đã dọn, gửi địa chỉ khác, chưa ghi `sent`) bị bỏ qua, trả như lần dội cứng đầu: có thể là thư
  riêng tư đã dọn, ghi vào sổ theo địa chỉ là lộ người nhận. Dấu chặn không gắn tài khoản (chỉ HMAC địa chỉ, không đảo ra địa chỉ): xoá tài
  khoản không xoá nó, hết theo hạn; gỡ chặn / xoá dòng sổ dội của địa chỉ (theo yêu cầu của chủ địa chỉ) gỡ nó ngay. Khiếu nại về thư riêng tư vào sổ dội như mọi khiếu nại, chặn mọi thư tới địa chỉ kể cả quảng cáo —
  NĐ 91/2020/NĐ-CP Điều 13 khoản 4 (người nhận từ chối thì ngừng gửi); giờ khiếu nại do chủ địa chỉ quyết, không theo
  giờ yêu cầu, và khiếu nại như vậy cũng đến với thư thường. Thư riêng tư tới địa chỉ đang chặn (sổ dội hay dấu chặn)
  bị bỏ lúc xếp hàng và cả lúc gửi (khiếu nại / chặn tay sau khi xếp hàng), chỉ đọc sổ, không ghi gì lên sổ. Thư riêng
  tư qua SMTP chung không tính hạn mức gửi của khách (khách tự hạ được hạn mức rồi xem thư của mình có phải chờ là dò
  ra); số thư này do API công khai của module gửi giới hạn.
  Vì: thư về yêu cầu dữ liệu cá nhân tới người không tài khoản / người giám hộ (`notifications` không ghi
  dòng nhật ký gửi cho thư đó: `crate::private_mail` của module đó). API công khai tạo yêu cầu (`POST /privacy/subject-requests/links`) chỉ xếp thư khi địa chỉ
  khớp chủ thể: một dòng nhật ký, một dòng sổ dội, một dòng trong bản xuất hay một event mới ngay sau lần gọi đó là lộ
  địa chỉ có trong hệ thống (Luật 91/2025/QH15 Điều 3 khoản 2, 3, căn cứ như mục trên). Tách khách: job không đi theo
  (kernel chỉ chờ job tới hạn), bảng ở lại khách nguồn nên job chạy tiếp đủ thư; gộp: kernel đưa job chưa xong vào
  dead-letter như mọi thư.
  Giới hạn: máy chủ không có SMTP chung (chỉ ghi file) thì thư riêng tư đi SMTP riêng của khách và tính hạn mức của
  khách như mọi thư. Phản hồi KHÔNG nêu `Message-ID` vào sổ dội theo địa chỉ như thường (không biết nói về thư nào).
  Khiếu nại về thư riêng tư để lại dòng sổ `complaint` (và event `mail.address_suppressed`) cho một địa chỉ không có dòng nhật
  ký nào: luật đòi chặn, giờ do chủ địa chỉ chọn. Job thư riêng tư hết lần thử (máy chủ SMTP hỏng nhiều ngày) nằm ở
  dead-letter của kernel (`kernel.jobs.read`) với giờ tạo như mọi job. Lịch dọn coi thư `queued` / `waiting` đứng yên
  quá 7 ngày là job đã xong: worker dừng quá 7 ngày thì thư riêng tư đang chờ bị bỏ (`mail.recipient_forgotten`).
  Kế hoạch tách / gộp khách mà khách thấy không lộ số dòng các bảng này: xem mục tách / gộp ("Khách xem yêu cầu của
  mình").
- **cc / bcc: mỗi người nhận một job** (chủ dự án duyệt làm cc/bcc và đính kèm, 11/12/2026): `Mail` của kernel có
  `cc`, `bcc`; `MailService` bỏ địa chỉ trùng (ưu tiên to → cc → bcc), xếp một job `mail.send` cho mỗi người nhận — cùng
  header `To` / `Cc`, envelope SMTP chỉ có người nhận đó, không bao giờ có header `Bcc`. Tổng người nhận ≤
  `AUTOXIDE_MAIL_MAX_RECIPIENTS` (50).
  Vì: SMTP từ chối một RCPT thì `lettre` hỏng cả lần gửi — gửi chung thì một cc hỏng chặn thư tới `to` và lỗi dội không
  biết gán cho ai. Tách job thì gửi, thử lại, hạn mức (mỗi người nhận một lượt), sổ dội, nhật ký (`copy`) đều đúng từng
  địa chỉ, và bcc chỉ nằm trong job của chính nó. Sandbox (kernel `GuardedMailer`) giữ CẢ thư khi một người nhận bất kỳ
  không được phép; hộp thư giả chỉ đếm bcc.
  Các bản chung một `Message-ID`; bản cc / bcc không mang `List-Unsubscribe*` (dựng cho `to`). Khoá chống trùng của
  bản cc / bcc là `mail:{key}:{mã địa chỉ}` — mã là HMAC theo khoá dẫn xuất riêng của khách (bảng job không giữ băm
  trần mà ai đoán được địa chỉ thử là ra; không theo tên hiển thị hay chuyển cc ↔ bcc; khoá dài thì băm, ≤ 200 ký tự);
  bản `to` giữ `mail:{key}`. Xoay khoá gốc: job ghi khoá theo khoá hiện tại, các cách viết theo khoá cũ
  (`EnqueueOptions::unique_aliases`) vẫn chặn — cùng thư gửi lại sau khi xoay không gửi hai lần.
  Địa chỉ phải là địa chỉ thường theo `autoxide_kernel::unstable::email::is_valid` sau khi `lettre` đọc (không local
  part trong nháy): lớp sandbox và sổ dội tách địa chỉ theo cùng luật — hai lớp hiểu khác nhau là đường lách sandbox.
  Giới hạn: n người nhận = n lần gửi SMTP (pool của `lettre` dùng lại kết nối), và mỗi bản đọc lại đính kèm (tối đa
  `AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES` trong bộ nhớ mỗi job đang chạy); dòng nhật ký `bcc` thấy được với người có
  `mail.messages.read` (người vận hành của khách), không với người nhận. Nâng cấp cuốn chiếu: worker bản cũ gặp job
  cc / bcc thì gửi cho `to` (bỏ qua trường mới) — dừng hết worker cũ trước khi gửi thư có cc / bcc.
- **Địa chỉ đang chặn trong cc / bcc**: chỉ người đó không nhận (dòng `skipped`), người nhận khác vẫn nhận — áp như
  `to`, từng địa chỉ một. Vì: chặn bảo vệ uy tín gửi của khách với ĐỊA CHỈ đó; người nhận khác không liên quan.
- **Đính kèm** là ID file của `files`, đọc qua `autoxide_files::api::Files` (`find` lúc xếp hàng, `open` lúc gửi) bằng
  quyền của `Mail::on_behalf_of` — bắt buộc khi có đính kèm. Lúc gửi kiểm lại người gửi bằng
  `PrincipalSnapshot::recheck` (mục "Việc chạy nền thay người dùng…"): tài khoản xoá / khoá → thư `failed`, `failure`
  = `actor_revoked`; key thu hồi → `credential_revoked`; thu hồi quyền xem file, xoá file, file nhiễm virus → `mail.attachment_unavailable`; không
  thử lại; chưa quét xong / kho lưu lỗi → thử lại. Không xem được = `mail.attachment_not_found` như không tồn tại. Giới
  hạn `AUTOXIDE_MAIL_MAX_ATTACHMENTS` (10), `AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES` (10 MiB tổng). `files` và module tài
  khoản đăng ký sau `mail` nên lấy bằng `StartContext::later`. Tên file làm sạch (bỏ ký tự điều khiển, nháp, `\`, `/`,
  `<`, `>`); Content-Type đọc không được thì `application/octet-stream`.
  Đóng khi không chắc: không có bộ xác thực (module tài khoản), bản chụp của khách khác hay người vào từ khách khác
  (uỷ quyền, hỗ trợ) → không đính kèm được (`mail.attachment_not_found`).
- **`MailPriority::Account` có ngân sách riêng** (`AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE` 30, `_PER_HOUR` 300): thư xác minh,
  đặt lại mật khẩu, link đăng nhập, báo đổi email gửi tới chủ tài khoản không chờ sau cơn thư khác tới khi link hết hạn. Chỉ module đặt (`.account()`
  trên thư); thư của tài khoản tự đăng ký chưa xác minh dùng ngân sách thường, để kẻ đăng ký hàng loạt không rút ngân
  sách này. Thư mời dùng ngân sách thường của khách (trong hạn mức gói), không phải ngân sách này.
- **Xoá tài khoản xoá dữ liệu mail của người đó:** thư gửi tới tài khoản mang `Mail::to_user(user_id)` (địa chỉ của chính
  tài khoản hay địa chỉ đang xác minh: thư đặt lại mật khẩu, xác minh; thư `notifications` gửi theo `user_id`); dòng nhật ký và bản ghi bounce của người nhận `to` gắn
  với tài khoản, vào bản xuất dữ liệu cá nhân và bị xoá khi xoá tài khoản (`privacy::USER_DELETED`); `cc` / `bcc` không bao
  giờ gắn. Payload event không mang email thô: `mail.delivery_failed` mang `message_id` (dòng nhật ký, người nhận đã
  che) và `user_id`, vì bảng event (7 ngày) và webhook giữ payload sau khi tài khoản bị xoá. Audit vẫn băm trường `to`
  của event này (`modules/audit/src/recorder.rs`, `EMAIL_FIELDS`) — nay không còn trường đó, dòng ấy thừa.
- **Mật khẩu SMTP chỉ đi qua kết nối bắt buộc mã hoá:** URL có mật khẩu phải là `smtps://` hay `smtp://…?tls=required`;
  `smtp://` trần và `?tls=opportunistic` bị từ chối — `AUTOXIDE_MAIL_SMTP_URL` lúc khởi động, `mail.connection.smtp.url`
  lúc khách lưu và lúc kết nối (giá trị lưu từ trước). Vì: `lettre` gửi `AUTH` cả khi kết nối không mã hoá, còn
  `opportunistic` để kẻ đứng giữa xoá dòng `STARTTLS` là mật khẩu lại đi trần. Không có cửa thoát: máy chủ nội bộ / Mailpit
  không cần đăng nhập thì dùng URL không mật khẩu.
- **Phản hồi dội / khiếu nại gán theo `Message-ID`:** `Message-ID` của thư là `<token@tên miền gửi>`, token dựng như token
  trong link (`link_token`: khách mặc định chỉ UUID thư, khách khác `t<ID khách>.<UUID thư>`); `mail_messages.message_id`
  (`m0005_message_id`) giữ UUID đó trên mọi bản to / cc / bcc. Phản hồi nêu `message_id` chỉ áp khi khách trong token là
  khách được ghi VÀ khách đó có bản của thư tới đúng địa chỉ được báo (`message_id` + mã băm người nhận); không thì không
  áp vào khách nào (REST / `record`: `404 mail.message_not_found`; `record_for_message`: `None`). Riêng REST / `record`
  khi token đúng là khách gọi mà nhật ký không còn bản đã gửi tới địa chỉ đó (đã dọn theo hạn giữ, thư xếp hàng trước
  bản này): ghi theo địa chỉ như phản hồi không nêu thư, vì khiếu nại là lời từ chối phải chặn ngay (NĐ 91/2020 Điều 13 khoản 4) và chỉ chạm
  sổ của chính khách gọi; `record_for_message` thì bỏ (không kiểm được địa chỉ thuộc thư). Khách chỉ đọc vẫn nhận phản hồi (REST lẫn
  `record_for_message`): lời từ chối phải chặn ngay, và thư của khách đó vẫn đang được gửi. `record_for_message` chỉ
  dành cho bộ nối của SMTP chung của server;
  bộ nối của nhà cung cấp thuộc một khách gọi `record(khách)`. Bộ nối SMTP chung (không
  biết khách) gọi `MailFeedback::record_for_message` trong process, khách lấy qua `TenantDirectory::resolve_link_token`
  (lý do `mail.feedback_routing`). Vì: `Message-ID` là header nhà cung cấp và thư báo dội (RFC 3464) đều trả lại, không
  cần cấu hình hộp thư dội riêng như VERP. Giới hạn: token là định danh, không phải chữ ký — người nhận thấy `Message-ID`
  của thư mình nhận và địa chỉ `to` / `cc` nên giả được phản hồi cho thư đó (trong cùng khách); bộ nối phải tự kiểm nguồn
  (chữ ký webhook); hộp thư dội nhận DSN không xác thực thì người nhận cc / bcc giả được dội cứng cho địa chỉ `to`
  (cần đủ ngưỡng dội cách nhau 24 giờ) hay khiếu nại giả (ARF), chặn ngay địa chỉ `to` trong khách đó. Chặn hẳn thì cần token riêng từng bản (VERP + HMAC) — chưa làm. Bộ nối chạy
  NGOÀI server chỉ có REST theo khách (API key của từng khách), không có đường REST xuyên khách. Thư gửi trước bản này (không có `message_id`) chỉ gán theo địa chỉ như cũ.
- **Căn cứ chống thư rác** (do AI rà 17/12/2026): Nghị định 91/2020/NĐ-CP ngày 14/8/2020 về chống tin nhắn rác, thư điện
  tử rác, cuộc gọi rác, hiệu lực 01/10/2020 (Điều 35 khoản 1), hướng dẫn bởi Thông tư 22/2021/TT-BTTTT; chưa có văn bản
  sửa đổi / thay thế đã ban hành (danh sách văn bản trên vanban.chinhphu.vn tới NĐ 442/2026/NĐ-CP ngày 15/12/2026).
  - Thư của core là thư giao dịch / hệ thống, không phải "thư điện tử quảng cáo" (Điều 3 khoản 1: thư nhằm giới thiệu
    sản phẩm, dịch vụ tới công chúng; trừ thông tin cá nhân…) nên không là "thư điện tử rác" (Điều 3 khoản 4: thư quảng
    cáo không được đồng ý / sai quy định, hay thư có nội dung bị cấm). Luật không đòi link huỷ nhận trong thư không quảng
    cáo; link huỷ nhận một chạm của `notifications` là lựa chọn sản phẩm. Thư giao dịch chèn quảng cáo thì coi là thư
    quảng cáo.
  - Module gửi quảng cáo (repo riêng) tự chịu: đồng ý trước (Điều 11 khoản 2, 4), lưu đăng ký / từ chối ít nhất 01 năm
    (Điều 11 khoản 7); nhãn `[QC]` / `[AD]` đầu tiêu đề (Điều 18), thông tin người quảng cáo (Điều 19), chức năng từ chối
    đủ ba kênh web / email / điện thoại (Điều 17, 20 khoản 1–2), xác nhận từ chối gửi đúng một lần, không quảng cáo
    (Điều 20 khoản 3–4); tối đa 03 thư quảng cáo một địa chỉ trong 24 giờ (Điều 13 khoản 5). Khung giờ (Điều 13 khoản 6)
    chỉ áp cho tin nhắn và cuộc gọi, không cho thư điện tử. Core cho đặt header `List-Unsubscribe*` và có sổ chặn.
  - Từ chối có hiệu lực ngay (Điều 13 khoản 4, Điều 20 khoản 3): khiếu nại và chặn tay chặn địa chỉ ngay, kiểm cả lúc xếp
    hàng và lúc gửi; giữ tới khi gỡ hay chủ dữ liệu xin xoá (không dọn theo hạn).
  - Hạn mức gửi theo khách (`AUTOXIDE_MAIL_TENANT_PER_*`) là chống lạm dụng / uy tín gửi, không phải giới hạn 03 thư / 24
    giờ của Điều 13 (giới hạn đó theo người nhận, thuộc module quảng cáo).
  - Điều 10 khoản 6 (lưu phần tiêu đề thư ít nhất 180 ngày "để phục vụ giải quyết khiếu nại, tố cáo về thư điện tử quảng
    cáo") là nghĩa vụ của "doanh nghiệp cung cấp dịch vụ thư điện tử" (Điều 2 khoản 3, Điều 10) — bên cấp hộp thư / dịch
    vụ thư cho người sử dụng (khoản 1–3 nói hướng dẫn, công cụ chặn thư rác cho người sử dụng). Người vận hành Autoxide
    tự gửi thư giao dịch cho người dùng của mình là người gửi, không phải bên đó: core không lưu header 180 ngày, nhật ký
    thư giữ `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` (90) theo Luật 91/2025 Điều 3 khoản 3 (lưu phù hợp mục đích). Vùng xám: người vận hành cho nhiều
    khách dùng chung SMTP của mình giống dịch vụ gửi thư cho bên thứ ba (NĐ 91 không định nghĩa "dịch vụ thư điện tử");
    người vận hành muốn phòng thì đặt hạn giữ nhật ký ≥ 180 ngày (nhật ký có `Message-ID`, người nhận che, thời điểm,
    kết quả, không thân thư).
  - Nguồn đã đọc (17/12/2026): trang văn bản vanban.chinhphu.vn (docid=200773) và bản gốc ký số
    datafiles.chinhphu.vn/cpp/files/vbpq/2020/08/91.signed.pdf (bản quét; đối chiếu trang chứa Điều 2–3, 10–11, 20–23
    với bản chữ qtsc.com.vn/uploads/files/2020/09/07/91_2020_ND-CP.pdf — khớp; điều khác lấy từ bản chữ đó); vbpl.vn không
    mở được (403). Dự thảo nghị định thay thế của Bộ Công an (bocongan.gov.vn, đăng khoảng 09/09/2026, 46 điều, Điều 43:
    dự kiến hiệu lực 01/01/2027, thay NĐ 91/2020 và TT 22/2021): Điều 14 chép nguyên Điều 10 (180 ngày, cùng chủ thể);
    thêm khái niệm "thư điện tử phục vụ hoạt động kinh doanh" (Điều 3 khoản 3) — thư giao dịch của core thuộc nhóm này,
    vi phạm quy định gửi thư thì thành thư rác (Điều 3 khoản 6 điểm b); Điều 15 khoản 1 đòi tên định danh khi gửi thư phục
    vụ kinh doanh, nhưng cơ chế (Điều 18) chỉ thiết kế cho SMS / cuộc gọi; không đòi link huỷ nhận cho thư phục vụ kinh
    doanh. Chưa ban hành: rà lại khi có văn bản chính thức (sau 01/01/2027).

### files
- **Hạn lưu khai ở `Manifest::retention`** (`modules/files/src/retention.rs`), chỉ khai điều job đang làm: file giữ tới khi
  xoá (thùng rác `AUTOXIDE_TRASH_RETENTION_DAYS`, job dọn nội dung mồ côi hằng ngày); lượt tải lên = hạn lượt
  (`AUTOXIDE_FILES_UPLOAD_HOURS`) + 48 giờ hoàn tất (`COMPLETION_DEADLINE`) làm tròn lên ngày, + 1 ngày biên cho độ trễ job,
  + 7 ngày giữ dòng đã kết thúc (tính từ lúc kết thúc; hằng `KEEP_ENDED`, test ghim với `ENDED_UPLOAD_KEEP_DAYS`); link chia sẻ giữ
  tới khi file bị xoá hẳn hay người tạo bị xoá (dòng chỉ có băm, ID người tạo, số lượt tải). Dòng link hết hạn chưa có job
  dọn riêng: chấp nhận vì không chứa dữ liệu ngoài ID người tạo.
- **Nơi lưu** qua trait kernel `Storage` do `files` cung cấp (module khác bọc `TenantStorage`): ổ đĩa tự viết hoặc S3 /
  R2 bằng `rusty-s3` + `reqwest`; test S3 trên `moto`.
- **Credential S3 theo chuỗi nguồn của AWS SDK, tự viết** (`store/s3/credentials.rs`, không thêm SDK): khoá tĩnh (kèm
  `AWS_SESSION_TOKEN`), rồi web identity (`AWS_WEB_IDENTITY_TOKEN_FILE` + `AWS_ROLE_ARN`, STS `AssumeRoleWithWebIdentity`),
  rồi credential container (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` / `_FULL_URI`, token từ file), rồi IMDSv2. Địa chỉ
  container `http://` chỉ tới loopback / tác tử ECS, EKS như AWS SDK. Nơi lưu riêng của placement dùng cùng nguồn tạm.
  Vì: trên EKS pod thường không tới IMDS (hop 1), nên thiếu hai nguồn giữa thì không dùng IAM role được.
- **Giới hạn tải lên theo khách chỉ hẹp lại**: cài đặt khách `files.allowed_types`, `files.max_bytes` giao với
  `AUTOXIDE_FILES_ALLOWED_TYPES` / `AUTOXIDE_FILES_MAX_BYTES`, kiểm lúc bắt đầu và lúc hoàn tất lượt tải lên.
- **Một đường tải lên cho ổ đĩa, S3, R2** (chủ dự án, 10/12/2026): file không đi trong thân request của API thường;
  `POST /files/uploads` cấp đích, client tự PUT, `…/complete` tạo file. Client viết một lần, đổi nơi lưu không đổi code
  client. Tải về luôn `attachment` + `nosniff`; không quyền → 404.
- **Nối lại theo mô hình S3 multipart**, không tus 1.0.
  Vì: tus nối theo offset, không song song, header ngoài envelope / Problem, không có bước hoàn tất để kiểm hạn mức.
- **Nội dung vào chỗ TẠM rồi mới chép sang chỗ cuối** (đo cỡ, băm, đọc loại), vì link ký sẵn không thu hồi được. Ổ đĩa
  không có link ký sẵn nên đích là endpoint của máy chủ với token HMAC theo khách; lỗi token đều 403 như S3.
- **Loại thật từ magic bytes** bằng `infer` (bảng chữ ký có sẵn, nhận cả Office zip / CFB). Khác NHÓM với loại khai thì
  từ chối, vì khai sai nhóm thường là đội lốt; cùng nhóm thì file mang loại thật.
- **Quét virus**: bộ nối ClamAV tự viết (clamd INSTREAM, không thêm thư viện), bật bằng
  `AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`. Chỉ `clean` / `unscanned` tải được; trạng thái khác, kể cả lạ, bị chặn — đóng khi
  nghi ngờ. Quét hỏng hẳn (hết lượt thử, máy quét từ chối, chờ quá hạn) phát `files.scan_failed`, payload chỉ có ID file:
  tên file có thể là dữ liệu cá nhân, bên nhận đọc file theo quyền của mình.
- **Range chỉ một khoảng**; nhiều khoảng thì trả cả file (RFC 9110 cho phép), không `multipart/byteranges`, vì client
  thực tế chỉ xin một khoảng.
- **Link tải xuống không qua máy chủ** (`/download-url`): S3 / R2 ký sẵn, ổ đĩa trả link token về máy chủ — một cách cho
  mọi nơi lưu.
  Giới hạn: không thu hồi được nên hạn ngắn `AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS` (300); link S3 không mang được
  `nosniff`, `attachment` + loại đúng là đủ.
- **Link chia sẻ công khai** cần `files.share` (`SensitiveData`) VÀ được xem file, vì `files.manage` một mình không được
  công khai file của người khác; tổ chức không muốn link công khai thì không cấp `files.share`. Mặc định có hạn (trần
  `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS`); link không hạn (`permanent: true`, cho ảnh đại diện, ảnh sản phẩm) cần thêm
  `files.share_permanent` (`SensitiveData`), cùng đường tải, header, thu hồi như link thường — không có đường truy cập
  thứ hai. Link không hạn không giới hạn lượt thì không ghi lượt tải / event mỗi lần tải (ảnh nhúng trên trang công
  khai: mỗi lần xem là một lần ghi trên cùng một dòng và một event, ai cũng làm đầy audit log được); tạo / thu hồi
  vẫn ghi. Link (có hạn hay không) gắn với file, không với quyền còn lại của người tạo: người tạo mất `files.share` /
  `files.share_permanent` thì link vẫn chạy tới khi bị thu hồi (người xem được file thu hồi được), file vào thùng rác
  hay tài khoản người tạo bị xoá (xoá mọi link người đó tạo) — như link chia sẻ của Google Drive. Database ghi hạn của
  nó là 9000-01-01 (cột `expires_at` giữ NOT NULL vì đổi sang NULL buộc dựng lại bảng
  trên SQLite; 9999-12-31 thì sqlx đọc từ Postgres báo tràn), API / event trả `expires_at: null`. Database chỉ giữ
  SHA-256 của token (256 bit ngẫu nhiên, không cần Argon2). Link sai / khách khác 404 như nhau.
- **Gắn file vào bản ghi của module khác** (`api::Attachments`, bảng `files_attachments`, khoá bản ghi
  `<module>.<loại>:<id>` như sổ đối tượng): module chủ bản ghi kiểm quyền của người gọi trên bản ghi rồi mới gọi
  `list` / `open` / `detach`; `attach` còn đòi người gọi xem được file theo luật của `files` (hay file đang công khai, xem
  "Mượn file đang công khai" dưới), để không ai lấy file của người khác bằng cách gắn vào bản ghi mình sửa được. Route của `files` giữ luật cũ (`?attached_to=` chỉ lọc trong file
  người gọi vốn xem được): biết khoá bản ghi không mở quyền nào.
  Vì sao không để `files` gọi ngược "người này xem được bản ghi không": `contributions` chỉ thấy module đăng ký TRƯỚC
  (`files` đăng ký trước module nghiệp vụ), còn kiểm quyền bản ghi của kernel (`records`) chỉ xét `<module>.read` toàn
  khách — rộng hơn luật thật của bản ghi. Module chủ tự kiểm là cách đơn giản nhất không mở rộng quyền, không sửa kernel.
  Giới hạn: `Attachments` không biết module nào gọi, nên một module (cùng binary, mã tin cậy) gọi được với khoá của module
  khác; `RecordFiles` (mục dưới) thì biết.
  Tách khách: liên kết ở lại khách nguồn như file (`stay`), nên bản ghi đi sang khách mới không mang file đính kèm theo.
  Module tắt ở chế độ nghỉ không nghe `Removed`: liên kết của bản ghi bị xoá lúc đó còn lại tới khi module chủ gỡ.
- **Bản ghi bị xoá thì gỡ liên kết và thôi công khai, không xoá file**: module chủ gọi `RecordFiles::withdraw`, hay khai
  event vòng đời `Removed` (`Manifest::resource_events`) và `files` tự làm cùng việc đó. File vẫn thuộc người tải lên (có thể họ còn dùng); file vào thùng rác
  chỉ khi không còn chủ (tài khoản đã xoá, xem dưới) và không còn bản ghi nào giữ. File vào thùng rác thì biến khỏi bản
  ghi, khôi phục thì hiện lại; xoá vĩnh viễn thì xoá liên kết cùng transaction.
- **Xoá tài khoản: file gắn bản ghi thì giữ, bỏ dấu người tải; file còn lại xoá như cũ.** File gắn vào bản ghi của module
  khác (hoá đơn, hợp đồng tải lên thay tổ chức) là dữ liệu của chủ bản ghi, xoá theo người tải là mất dữ liệu của tổ
  chức. Giữ cả file đó trong thùng rác; `owner_id` đặt về UUID 0 (không người dùng nào mang, luật xem bỏ qua; API trả
  `null`; cột giữ NOT NULL như trên), xoá luôn ID người đó ở `deleted_by`, `revoked_by`; link người đó tạo bị xoá như
  cũ. Liên kết tới MỌI bản ghi có id bằng ID người đó (`auth.user:<id>`, hồ sơ cá nhân, cả `hr.employee:<id>`) là
  dữ liệu về người đó: gỡ trước (không event), nên file chỉ gắn vào đó bị xoá như file cá nhân. Module cần giữ chứng
  từ của tổ chức về người đó thì gắn vào bản ghi riêng của nó (hợp đồng, hồ sơ có ID riêng), không gắn vào khoá mang
  ID người dùng. Lệnh gắn chạy song song với việc xoá: mỗi lô file
  được khoá và đọc lại liên kết; file sẽ xoá vào thùng rác trước khi xoá nội dung, nên không lệnh gắn nào nhận nó nữa.
  Bảng liên kết không giữ ai gắn (event ghi người làm). Người quản lý khôi phục / gắn file đúng lúc nội dung của nó
  đang bị xoá: dòng và liên kết vẫn bị xoá (nội dung đã mất, file vẫn của người đã xoá). Liên kết tới bản ghi mang ID
  người đó được gỡ lại trong từng lô (lệnh gắn chạy song song không giữ được file cá nhân). Mọi đường (gắn, gỡ, xoá
  tài khoản, dọn thùng rác) khoá dòng file theo ID tăng dần TRƯỚC dòng liên kết, nên không khoá chéo trên Postgres.
  UUID trong khoá bản ghi lưu một dạng (chữ thường, có gạch nối), nên khớp "bản ghi mang ID người đó" chỉ cần một dạng;
  câu khớp đuôi quét bảng liên kết của khách — chấp nhận vì chỉ chạy khi xoá tài khoản. Việc gỡ đó chạy cả đầu lẫn
  cuối lượt xoá; lệnh gắn tới SAU khi xoá xong thì `files` không chặn được: module chủ không gắn vào bản ghi của người
  đã xoá (ghi trong hợp đồng `api::Attachments`). File không chủ vào thùng rác vì không bản ghi nào giữ thì không
  khôi phục được (`files.file_unowned`, 409): nó chỉ được sống khi một bản ghi giữ. Không thêm `org_id`: quyền của `files` là toàn khách (chủ
  file / `files.manage`), cột `org_id` không có luật phạm vi đi kèm chỉ là nhãn; file "thuộc tổ chức" được nói qua bản
  ghi nó gắn vào, bản ghi mang tổ chức.
  Căn cứ (do AI rà 15/12/2026; nguồn như mục "Căn cứ và phạm vi" của chương Dữ liệu cá nhân — Luật 91/2025/QH15, NĐ
  356/2025/NĐ-CP): xoá dữ liệu cá nhân là xoá dữ liệu VỀ người đó; phần giữ lại không còn ID người đã xoá ở bảng nào của
  `files` (test kiểm), trừ event chờ giao trong `files_events` tới khi kernel dọn (như mọi
  module). Tên và nội dung file là chứng từ của tổ chức, có thể nhắc tới người đó (tên trên hợp đồng): tổ
  chức giữ theo căn cứ của mình và xử lý yêu cầu xoá của chủ thể qua module `privacy`, như mọi dữ liệu nghiệp vụ.
- **Có file công khai** (chủ dự án, 21/12/2026): đánh dấu từng file (`PUT` / `DELETE /files/{id}/public`, cột
  `published_at`), bật cần `files.share` + `files.share_permanent` và file đã quét sạch; địa chỉ cố định theo khách + ID
  (`/files/public/<link_token(khách, ID)>`, khách chỉ lấy từ URL); không công khai / thùng rác / chưa quét sạch / khách
  khác / token sai đều 404 `files.public_file_not_found`; thùng rác, cách ly virus, xoá tài khoản xoá dấu công khai cùng
  transaction; cache công khai `no-cache` + ETag; chỉ ảnh raster hiển thị inline, còn lại tải về. Module khác hỏi bằng
  `Files::public_files`. Vì: link chia sẻ không hạn chỉ trả token một lần, không tra lại được từ ID file, nên website chỉ
  giữ ID ảnh thì không dựng được địa chỉ (thay quyết định 14/12/2026 "không có file công khai riêng").
- **Một hàm hỏi file công khai, `Files::public_files`** (23/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng; hợp
  đồng ổn định): theo lô, trả địa chỉ, rộng / cao ảnh gốc và các ảnh thu nhỏ đang có. Không có hàm
  riêng chỉ trả địa chỉ: cùng câu hỏi, cùng luật ai được trả, mà bỏ được đúng một câu SQL theo index cho cả lô, nên sẽ
  là hai đường cho một việc. Rộng / cao lưu ở `files_file` (đã xoay theo EXIF), job ảnh thu nhỏ ghi từ header ảnh; không đổi `updated_at`
  vì API của file không trả hai số này. Giới hạn: ảnh lưu trước đó, ảnh trên 64 MiB và khi tắt ảnh thu nhỏ thì để trống,
  không giải mã ảnh lúc trả lời hay lúc nâng cấp.
- **Hỏi "đang công khai không" để quyết một việc: `Files::public_now`** (27/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng), đọc bản
  vừa commit. Hàm riêng, không phải tham số hay trường của `FileInfo`: `public_files` để hiện địa chỉ nên được đọc bản sao trễ, và `FileInfo` do
  `find` trả thì đòi người gọi có quyền trên file. Trait bắt buộc cài, không có mặc định "không": bản giả quên cài mà trả "không" thì test xanh sai.
- **File module tự lưu: `RecordFiles::store`** (27/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng). File thuộc MỘT bản ghi của module
  ngay từ đầu, nên không có tham số đơn vị tổ chức: bản ghi đã có đơn vị, module kiểm quyền trên bản ghi, file đi theo bản ghi khi tách / gộp.
  Một cột đơn vị trên `files_file` là câu trả lời thứ hai cho cùng câu hỏi, và sai ngay khi bản ghi đổi đơn vị.
  - Cùng đường kiểm với tải lên (tên, cỡ, loại thật, hạn mức, quét, event). Khoá do module đặt trên bản ghi chống lưu hai lần khi job chạy lại.
  - `uploaded_by` phải là tài khoản thuộc khách (`AccountPresence::belongs`), không thì `files.uploader_unknown`: `files` nêu chủ file cho lượt quét
    người mất tài khoản, nên một ID gõ sai làm mọi module xoá thứ mang ID đó.
  - File không chủ (module tự lưu, hay người tải lên đã xoá tài khoản) mà bản ghi cuối cùng giữ nó mang ID một người thì xoá hẳn cùng tài khoản
    người đó, không chờ hạn thùng rác, dù bản ghi ấy "phải giữ"; bản ghi KHÁC còn giữ thì ở lại (nghĩa vụ lưu giữ đặt trên bản ghi có ID riêng).
    Không event, vì tên file là dữ liệu của họ. File người khác tải lên vẫn là của họ.
    File đang chờ xoá hẳn (cả file chính họ tải lên) mang hạn tự xoá năm 1970: không khôi phục được, không event nào nêu tên, nơi lưu lỗi thì lượt
    dọn mỗi giờ xoá nốt.
    Vì: xét bản ghi đang giữ, không xét ai lưu: file lưu trên hợp đồng rồi gắn vào hồ sơ một người cũng là dữ liệu của người đó.
    Giới hạn: bản ghi bị xoá TRƯỚC tài khoản thì file của nó vào thùng rác như thường và mất khi hết hạn; `files` không còn biết nó về ai.
    Người chỉ có tài khoản ở khách khác và chưa để lại gì ở đây thì không lượt quét nào thấy họ mất tài khoản. Tài khoản bị xoá đúng lúc
    `store` đang ghi file nêu họ là người tải lên thì lượt quét đêm `privacy.forget_gone` dọn.
    Căn cứ: như mục "File phải giữ và chứng cứ là hai cơ chế" dưới.
  - Hạn tự xoá (`files_file.expires_at`) xoá hẳn, bỏ qua thùng rác; file một bản ghi phải giữ thì chờ tới khi thôi giữ. Tới hạn là thôi công khai
    ngay; người có quyền khác còn mở được tới khi job dọn mỗi giờ chạy.
- **Module chủ bản ghi làm file thôi công khai qua `api::RecordFiles`** (23/12/2026, do AI chọn, theo yêu cầu của
  module ở repo riêng; hợp đồng ổn định): `withdraw` bỏ hẳn, `hide` / `show` ẩn rồi mở lại. Kiểu cụ thể dựng từ
  `StartContext` / `DormantContext`, không phải thêm hàm vào trait `Attachments`: context nêu tên module nên khoá bản
  ghi của module khác bị từ chối. Outbox của `files` lấy qua `Later`, nên dựng được cả khi `files` tắt (đổi thẳng
  bảng, không event). Nhận `Actor` thay `Principal`: người thao tác thường không có quyền trên file, job thì không có
  người gọi; module chủ tự kiểm quyền trên bản ghi.
  Mỗi lệnh một transaction của `files`; module xếp job (hay ghi event `Removed`) CÙNG transaction đổi bản ghi để lệnh
  được gọi lại tới khi xong; job mang ID bản ghi và đọc trạng thái lúc chạy, không mang sẵn lệnh (job `show` chạy muộn sẽ
  mở nhầm bản ghi vừa bị ẩn lại). Không nhận transaction của module: khoá dòng file xen khoá của module thì thứ tự khoá
  không ai giữ. Gỡ `Attachments::detach_record` (trùng việc). `detach` một file là sửa bản ghi, không đổi trạng thái
  công khai. "Công khai" gồm cả link chia sẻ: người lạ mở được bằng đường nào thì đóng đường đó.
  - File còn bản ghi bất kỳ giữ thì `withdraw` không đóng. Ai công khai, trước hay sau khi gắn, không phân biệt: thứ
    tự đó không nói được ý của họ, còn để sót là dữ liệu cá nhân vẫn mở. `files.file_unpublished` nêu `reason`; người
    còn quyền công khai lại được.
  - Event `Removed` và lượt xoá tài khoản (bản ghi mang ID người đó) theo cùng luật: `files` có thể gỡ liên kết trước
    khi module chủ gọi `withdraw`, chỉ gỡ mà không đóng thì lệnh sau không thấy file nào.
  - Ẩn cả bản ghi thì chừa file bản ghi khác đang để hiện; nêu đích danh (`Which::Only`) thì ẩn cả file dùng chung.
    Trạng thái tính sẵn ở `files_file.withheld_at` (tải công khai không thêm câu đọc). Khi đang ẩn: công khai và tạo
    link trả `409 files.file_withheld`; gắn thêm không mở; liên kết đang ẩn mất đi thì đóng hẳn, trừ khi bản ghi ẩn
    khác vốn giữ file từ trước và lệnh vừa mất không nêu đích danh. Chỉ `show` mở lại. Audit: mỗi bản ghi đổi dấu ẩn
    một event, nêu file có bị giữ lại không.
  - Thùng rác của bản ghi là `hide` / `show`, không phải `Removed`: khôi phục thì file như cũ.
  - Bên nghe `Removed` đánh dấu `allowed_while_read_only`: bản ghi đã xoá rồi, event bị bỏ qua thì không giao lại.
  Giới hạn: event thôi công khai khi xoá tài khoản có tên file (như `files.file_deleted`). CDN giữ bản cũ tối đa
  `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` + 5 phút (core không gọi API xoá cache của nhà cung cấp nào); link tải ký sẵn
  chạy tới hết hạn (mặc định 300 giây), như nhau ở ổ đĩa và S3. `files` không biết bản ghi khác có đang công khai hay
  không, nên hồ sơ khiếu nại giữ file cũng tính là "bản ghi khác": kết quả nêu `still_public` để module chủ ẩn đích
  danh. File gắn thêm vào bản ghi đang ẩn thì module gọi `hide` lại.
  Căn cứ: Luật 91/2025/QH15 Điều 4 khoản 1 (quyền xoá; do AI rà, nguồn ở mục "Căn cứ và phạm vi", chương Dữ liệu cá
  nhân).
  Tách / gộp khách (`relocation.rs`): file đi theo bản ghi giữ nó, không theo người tải lên. ID giữ nguyên (cột của module
  khác không phải sửa), nội dung mỗi khách một bản riêng (dùng chung thì khách này xoá được file của khách kia). Mỗi bên
  coi liên kết của bên kia như vừa bị gỡ, theo đúng luật ở trên: không bao giờ mở thêm. Link chia sẻ chỉ sang khi file đi
  hẳn (một link chỉ sống ở một khách, thu hồi là hết). Người tải lên không sang: file ở khách mới không còn chủ. Lịch sử
  (audit) của file và dòng dùng chung chỉ được chép thì ở lại: nó nói cả về bản ghi và người của nhánh khác. Gộp: dấu ẩn của
  bên nào cũng còn hiệu lực. Bước dọn chỉ chạy khi mọi nội dung đã có ở đích; job dọn nội dung mồ côi bỏ qua khách đang tách,
  gộp, dời. Cột `copied_from` (mọi khách từng giữ bản của mình) để địa chỉ của khách nguồn không sống lại nhờ bản chép sau khi khách đó xoá bản của mình.
  Giới hạn: `files_file` có khoá chính chỉ gồm `id` (như `auth_user`): hai nhánh cùng dùng một file không tách sang cùng
  một database được (`taken`). File chỉ nêu ở cột của module mà không gắn (`Attachments`) thì ở lại.
  Gỡ theo lệnh cơ quan nhà nước hay khiếu nại: core chỉ cho công cụ, thời hạn và căn cứ do module nghiệp vụ ghi
  (23/12/2026 chưa tải được bản gốc NĐ 147/2024/NĐ-CP và Luật 116/2025/QH15 để dẫn đúng điều khoản).
- **Mượn file đang công khai** (24/12/2026, do AI chọn, theo yêu cầu của module ở repo riêng): `attach` nhận cả file ĐANG
  công khai của cùng khách từ người không xem được file; liên kết mang dấu `borrowed`. Không thêm hàm riêng: cùng một việc,
  module không phải biết trước người gọi có quyền gì. Dấu đó giữ cho việc gắn không thành quyền trên file của người khác:
  - Bản ghi mượn đọc được file chỉ khi file còn công khai và không bị giữ lại (`AttachmentRow::reads`); chủ vẫn thôi công
    khai, xoá được; không đánh dấu "phải giữ" được. Không gỡ liên kết khi chủ rút file: gỡ thì lệnh ẩn đích danh nằm trên
    liên kết đó mất theo, file kẹt hay mở lại sai.
  - Bản ghi mượn đang hiện là một người dùng của file: bản ghi khác bị ẩn hay xoá không đóng nó. Bản ghi mượn bị ẩn, gỡ hay
    xoá thì với file coi như chưa từng có: không đóng, không giữ lại; hiện lại thì theo luật chung của `show`. Vì: không thì tác giả nào cũng tắt được ảnh
    của người khác bằng cách gắn vào bài của mình rồi xoá bài. Lệnh gỡ thật (khiếu nại) nêu đích danh ảnh trong `hide`: kết
    quả `still_public` nêu sẵn các file đó.
  - Xoá tài khoản người tải lên: file còn công khai thì ở lại, thành của các bản ghi đang mượn (hết mượn; mọi
    bản ghi ấy đang ẩn thì file bị giữ lại). File của họ, hay được giao cho bản ghi mang ID họ (ảnh chân dung), là dữ liệu về
    họ: bản ghi mượn không giữ nó, không để nó công khai tiếp. Ảnh của người khác mà bản ghi về họ chỉ mượn thì để yên.
  - File không còn người tải lên lẫn bản ghi nào được giao thì các bản ghi đang mượn thành được giao; file đã thôi công khai
    thì vào thùng rác.
  - Tách khách: nhánh chỉ mượn thì được chép một bản, khách nguồn giữ bản của người tải lên (`TablePolicy::HeldBy`, cột
    `lent`; hạng thử nghiệm). Người tải lên không sang nên ở khách mới bài được giao bản chép; cột `lent_elsewhere` nhớ để
    gộp về nơi còn người tải lên thì lại chỉ là mượn, dấu "phải giữ" đặt trong lúc đó mất. File người tải lên đã rút lại thì
    bản chép vào thùng rác như đã quá hạn, không tên, không khôi phục được, không giữ làm chứng cứ được. Gộp khách
    cũ vào khách mới trước khi nó bị dọn thì bản của người tải lên thắng (`take_back`): hệ thống bỏ nó, không phải người dùng.
    Cũng vậy khi bản ở khách mới không chủ vì đã giao cho bản ghi: gộp xong file là của người tải lên, bản ghi đó lại chỉ là
    mượn, nhưng đọc tiếp được khi file không mở công khai (mượn mà còn dấu `lent_elsewhere`); bản đã theo bản ghi vào thùng rác thì không kéo file
    gốc theo.
  Giới hạn: bản ghi được giao file bị xoá trong lúc bản ghi mượn còn hiện thì file ở lại; bản ghi mượn xoá sau đó không đóng
  nó — module làm yêu cầu xoá dữ liệu cá nhân thì nêu đích danh file trong `hide`.
- **File phải giữ và chứng cứ là hai cơ chế, cùng nằm ở `api::RecordFiles`** (24/12/2026, do AI chọn, theo yêu cầu của module
  ở repo riêng). Không gộp một cơ chế: "phải giữ" chặn người xoá và để file như thường, "chứng cứ" để người xoá xoá thật mà
  module còn bản — hai câu trả lời ngược nhau cho cùng lệnh `DELETE`.
  - `keep` / `unkeep`: dấu `kept` trên liên kết; đưa vào thùng rác và xoá hẳn trả `409 files.file_kept` nêu LOẠI bản ghi
    (không nêu ID: người xoá có thể không được biết bản ghi nào), với cả người tải lên, `files.manage`, tool MCP. Dấu mất cùng
    liên kết (module gỡ, bản ghi bị xoá). File trong thùng rác thì không đánh dấu được (kết quả nêu ra), nên không có file
    vừa ở thùng rác vừa phải giữ.
  - `hold_evidence`: chép nội dung thành bản riêng (`files_evidence`, `files-evidence/<id>`), tới một ngày (job mỗi giờ xoá)
    hay tới khi `release_evidence`. Vì sao chép thay vì giữ lại dòng file: mọi danh sách, địa chỉ công khai, thùng rác, dọn
    rác, xoá tài khoản, tách khách không phải biết có file "đã xoá mà còn", nên không chỗ nào sót mà lộ hay mất; đánh đổi một
    bản nội dung thêm, tính vào hạn mức nhưng hết hạn mức vẫn giữ được. Bản chép không tính là bản ghi đang dùng file, nên
    không cản lệnh ẩn / gỡ. Chỉ module chủ hồ sơ đọc; không route, không tool. Không lưu ai tải lên.
  - Xoá tài khoản người tải lên: cả hai còn nguyên. Bản ghi mang chính ID người bị xoá thì cả hai mất: khoá giữ lại ID của họ;
    module đặt thứ phải giữ về một người vào bản ghi có ID riêng.
  Căn cứ (do AI rà 24/12/2026; Luật 91/2025/QH15 Điều 14 đọc ở bản chữ ketoananpha.vn/luat-bao-ve-du-lieu-ca-nhan-nam-2025,
  khớp với phần đã đọc ở bản Công báo số 971+972, nguồn ở mục `privacy`; bản Công báo lần này không trích được chữ): Điều 14
  khoản 2 (không xoá theo yêu cầu khi thuộc Điều 19 hay khi việc xoá trái Điều 4 khoản 3), khoản 5 (không xoá được vì lý do
  chính đáng thì phải báo chủ thể); Điều 3 khoản 3 (chỉ lưu trong thời gian phù hợp với mục đích). Nên core chỉ cho công cụ:
  căn cứ, hạn và việc báo chủ thể do module giữ chịu trách nhiệm (ghi trong hợp đồng Rust và `docs/MODULE_GUIDE.md`), core
  không đặt hạn thay. Hạn lưu khai ở `files.evidence` (`Manifest::retention`).
  Giới hạn: xoá hẳn khách xoá cả file phải giữ và chứng cứ. File gốc mất rồi thì job quét virus quét
  chính bản giữ, kết quả nhiễm áp cho mọi bản của file đó, và `POST /files/scan` quét lại được chúng. Bản giữ nhớ mã lần quét nó đang chờ (`files_evidence.scan_id`,
  mỗi lần yêu cầu quét một mã và một job mới): file gốc đã mất thì kết quả nhiễm của lần nào cũng tính, kết quả sạch chỉ mở bản đang chờ đúng lần đó; file gốc còn thì chỉ lần quét mới nhất của nó tính. Tách / gộp
  khách chép job theo dòng file, nên bản đang chờ quét bỏ mã cũ và lượt dọn mỗi giờ xếp lần quét mới khi file gốc không ở cùng; trong lúc đó
  không mở được (đóng khi nghi ngờ). Gộp khách
  (`scan/merge.rs`): mọi điều hai bên biết về một nội dung, ở dòng file hay bản giữ, được gom lại. Có bên báo nhiễm thì cách ly mọi bản, kể cả
  file nhiễm vừa được yêu cầu quét lại mà còn bản giữ mang kết quả nhiễm. Không thì bên nào chưa rõ (chờ quét, quét hỏng) thắng kết quả
  sạch của bên kia, vì nó có thể đã báo nhiễm rồi được yêu cầu quét lại: mọi bản đóng ngay trong lượt gộp và chờ một lần quét mới, job cũ
  hay lượt dọn mỗi giờ xếp; kết quả của một lần quét xin trước lượt gộp không mở gì. Ngoại lệ: mọi bản cùng chờ đúng một lần quét thì chờ tiếp,
  mọi bản đều quét hỏng thì người quản lý quyết. Đánh đổi: file sạch bị đóng tới khoảng một giờ; máy chủ đã gỡ máy quét thì lần quét đó bỏ cuộc và
  file thành `scan_failed` như file thường, có lại máy quét thì người quản lý quét lại. Bản xuất dữ liệu của người tải lên không nêu chứng cứ (không lưu ai tải
  lên): module nêu ở phần của mình.
- **Ảnh thu nhỏ**: crate `image` chỉ bật `gif`, `jpeg`, `png`, `webp` (không `rayon`); ảnh là dữ liệu không tin cậy
  (giới hạn pixel / bộ nhớ trước khi giải mã, `spawn_blocking` có timeout). Ảnh thu nhỏ TÍNH vào hạn mức
  `files.storage_bytes`, vì chiếm nơi lưu thật — không tính thì hạn mức chỉ là con số mềm.
- **Tool MCP `upload_file` tối đa 512 KiB** (vừa giới hạn thân HTTP mặc định sau base64); lớn hơn thì
  `files.upload_too_large_for_tool` (dùng đường tải lên cấp đích). Ổ đĩa cục bộ: thư mục `0700`, file `0600`, chỉ cho
  cái mới tạo (không đổi quyền thư mục có sẵn).
- **Máy quét virus cắm vào được** (`api::Scanner`, module khác khai `provides`, `files` khai `optional`): có module quét thì
  dùng nó; chỉ có `AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS` thì dùng clamd dựng sẵn; có CẢ HAI là lỗi khởi động (không đoán người
  cài muốn cái nào). Bước kiểm của `autoxide doctor` hỏi bằng PING, hạn 10 giây, để máy quét treo không làm doctor treo.
- **Quét lại hàng loạt theo trạng thái** (`POST /files/scan`, tool `rescan_files`): job nền theo lô 200 file (theo index
  `(tenant_id, scan_status, id)`), mỗi lô một transaction, rồi xếp lô kế — cho file `unscanned` tải lên trước khi có máy
  quét và quét lại khi có mẫu virus mới. Không tự quét bù khi máy quét vừa bật: người quản trị chọn lúc chạy.
  Giới hạn: gọi lại khi lượt trước đã qua lô đầu thì chạy thêm một lượt từ đầu (file đã quét xong có thể quét lần nữa).

### webhooks
- **Gửi.** Chỉ tới endpoint cùng khách, chỉ `https://`, ký theo Standard Webhooks; không theo chuyển hướng, chặn địa chỉ
  nội bộ (SSRF); secret mã hoá bằng `Sealer`, chỉ hiện một lần; event chỉ mang origin của URL.
- **Endpoint thuộc một nút** (mô hình mối đe doạ 04/12, cách ly nhánh). Nút gốc = endpoint của cả khách, không có chủ
  để cấu hình sống qua việc người tạo nghỉ, nhưng tạm dừng khi API key / grant OAuth đã tạo / bật nó bị thu hồi. Nút
  nhánh có chủ (người tạo / đổi `url` / `events` / bật lại sau cùng); chủ mất tài khoản / credential / quyền thì máy chủ
  tạm dừng endpoint. Người vào từ khách khác không làm chủ được (403 `webhooks.owner_outside_tenant`), vì `principal_of`
  ở khách này không biết họ.
- **Nâng cao** (do AI rà 09/12/2026, theo Standard Webhooks, Svix, Stripe): xoay secret có thời gian chồng ≤ 72 giờ;
  tự tạm dừng khi hỏng liên tục `webhooks.pause_after_days` ngày (mặc định 5); gửi thử, gửi lại hàng loạt. Thân phản hồi
  không giữ khi bật `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS`, để tránh SSRF có đọc.
- **Cách ly tải theo endpoint** (`modules/webhooks/src/load.rs`). Mọi lần gửi chung hàng đợi `webhooks`; job queue đã
  chia chỗ trống đều giữa các khách, nên chỉ cần chặn một endpoint giữ worker lâu: (1) giới hạn đồng thời mỗi endpoint
  (`AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY`, mặc định 2, nhỏ hơn `AUTOXIDE_JOBS_CONCURRENCY` mặc định 4) bằng bảng
  chỗ gửi `webhooks_send_slot` (index unique `(endpoint, slot)`, chỗ hết hạn khi tiến trình chết) — đúng trên mọi tiến
  trình, cả hai database; (2) backoff theo endpoint: từ 3 lần thử lỗi liên tiếp, endpoint chờ 5 giây gấp đôi tới 5
  phút (`failures`, `retry_after`); bên nhận trả 429 / 503 kèm `Retry-After` thì chờ ít nhất ngần đó (trần 1 giờ, RFC 9110),
  410 Gone thì tạm dừng endpoint (`endpoint_gone`, như Svix) không thử lại. Hết chỗ / đang chờ thì job trả `Deferred` (job queue hoãn, không tính lần thử,
  không giữ worker); hoãn vì hết chỗ dài dần theo thời gian đã chờ (1 giây tới 2 phút) để hàng chờ dài không bị lấy ra
  liên tục. Không dùng hàng đợi riêng mỗi endpoint hay `unique_key` (không giới hạn được số chạy cùng lúc). Giữ hợp
  đồng: thứ tự không hứa, chữ ký và `webhook-id` không đổi, hoãn không kéo dài lần gửi mãi — sắp hoãn mà đã quá cửa
  sổ thử (cửa sổ thử của mục "Thử lại 50 lần" + 15 phút, tính từ `retry_from`: tạo, gửi lại, mở lại) thì thành `failed` không gửi.
- **Báo sớm endpoint hỏng:** `webhooks.endpoint_failing` khi 10 lần thử liên tiếp lỗi hay một lần gửi hỏng hẳn lúc endpoint còn
  tốt, một lần cho tới khi có lần gửi thành công (24/12/2026, do AI chọn).
  Vì: máy chủ chỉ tắt endpoint sau nhiều ngày; 10 lần ≈ 10–20 phút, đủ để không báo lỗi thoáng qua.
- **Sửa, xoá endpoint khoá dòng khi đọc** (`for_update`), nên hai lần sửa cùng lúc không gửi header của địa chỉ cũ tới địa chỉ mới.
- **Header tuỳ biến** lưu mã hoá như secret, API / event chỉ nêu tên. Đổi URL sang origin khác mà không khai lại thì
  header cũ bị bỏ, như trình duyệt bỏ `Authorization` khi chuyển origin.
- **Thử lại 50 lần**, chờ 2^n giây trần 1 giờ, nhân jitter 0,5–1: danh nghĩa ≈ 39 giờ, trung bình ≈ 29 giờ
  (`delivery.rs`). Xoá
  endpoint bởi AI agent cần người duyệt. Danh sách lần gửi lọc `event_name`, `from` / `to` có index
  (`m0003_delivery_list_indexes`).
- **Gửi lại sự kiện lỡ:** event tới endpoint đang tắt (người tắt hay máy chủ tạm dừng) ghi lần gửi `skipped`, không xếp job;
  bật lại rồi `POST /webhooks/{id}/replay-skipped` gửi chúng, chỉ trong `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` (mặc định 7)
  kể từ `disabled_at` — endpoint tắt lâu hơn không ghi `skipped` nữa, vì thân đã dọn. `redeliver` không dùng cho `skipped`.
- **Lần gửi mang `event_org_id` và `endpoint_version`** (`updated_at` của endpoint lúc quyết), để bộ gửi xét lại chủ và danh sách
  event HIỆN TẠI khi endpoint đã đổi từ lúc ghi. Lần gửi mở lại bằng tay (gửi lại, gửi lại `skipped`) luôn xét lại quyền
  chủ hiện tại; bộ gửi đọc `read_latest` khi xét lại. Không bao giờ gửi khi chưa chắc.
- **Quyết định giao đọc bản mới nhất**: bộ nhận event (tạo / bỏ qua lần gửi, tạm dừng endpoint) và bộ gửi đều xét cây tổ
  chức, chia sẻ, quyền chủ qua `read_latest`, không qua bản sao đọc.
  Vì: quyết định dẫn tới một lần ghi; bản sao trễ chưa thấy nút con vừa tạo thì event bị bỏ qua mà không ai thử lại.
- **Thân lần gửi che theo quyền dữ liệu cá nhân của event** (25/12/2026, chủ dự án; cách chặn do AI chọn): người quản lý webhook thiếu
  `personal_permission` ở nút của event thì chi tiết lần gửi trả `payload` và `response_body` (bên nhận có thể chép lại thân) là
  `null`, kèm `withheld` nêu lý do; trạng thái, giờ, mã phản hồi, loại event vẫn thấy. Cùng một quy tắc với `audit`:
  `EventCatalog::payload_readers`; event không module nào khai thì không ai thấy thân. Hộp thư giả của sandbox chỉ giữ ID lần gửi.
  Bản xuất toàn khách (`kernel.data.export`) vẫn đủ mọi bảng, như với bảng của `audit`: quyền riêng, đủ mọi dữ liệu.
  Đường vòng "trỏ webhook về máy mình" chặn ở chỗ trao luồng event, không chặn lúc gửi: tạo, đổi `url` / `events`, bật lại đòi
  quyền đó cho mọi event endpoint nhận; lần gửi cũ xét lại chủ hiện tại, và không gửi khi event không còn module nào khai.
  Vì: không thêm cờ hay bước duyệt riêng cho webhook, và endpoint đang chạy của người đủ quyền không đổi gì.
- **Đăng ký `<module>.*`** (mọi event của module, kể cả event thêm sau) bên cạnh tên đúng và `*`; lúc lưu đòi quyền của
  mọi event mẫu phủ, lúc giao xét từng event như với `*`: endpoint nhánh xét `stream_permission` và quyền dữ liệu cá nhân
  của chủ; endpoint cả khách (cấu hình của nút gốc, sống qua việc người tạo nghỉ) chỉ xét lại quyền dữ liệu cá nhân. Mẫu
  phải khớp ít nhất một event gửi được, không thì `unknown`.
- **Trần số endpoint mỗi khách của máy chủ** `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` (mặc định 1000, tối đa 10000), áp cả khách
  không có gói; hạn mức gói `webhooks.endpoints` chỉ thấp hơn. Bộ nhận event ghi mọi đích của một event chung transaction
  (lô 100).
  Vì: mỗi event xét mọi endpoint của khách; trần giữ việc mỗi event có cận, và danh sách ID endpoint trong `IN (…)` của
  `GET /webhooks/deliveries` dưới giới hạn tham số (SQLite 32766).
  Đếm-rồi-chèn trong transaction tạo, dưới khoá theo tên của khách (`lock_key("webhooks.endpoint_cap")`): tạo đồng
  thời không vượt trần trên cả hai database (Postgres READ COMMITTED không khoá thì các lần tạo cùng đếm số cũ).
  Gộp khách (`.stay` → nhập khi gộp) chuyển mọi endpoint của khách bị gộp: tổng vượt trần máy chủ hay hạn mức gói của
  khách nhận thì từ chối cả lượt (`RelocationCheck`; `webhooks.merge_endpoint_cap` / `webhooks.merge_endpoint_limit`, nói
  số endpoint phải xoá) — ở kế hoạch, lúc bắt đầu, và lần cuối khi hai khách đã đóng băng; không bỏ endpoint lặng lẽ.
  Khách bị gộp không có endpoint thì không chặn (khách nhận không nhiều thêm). Module đang tắt vẫn kiểm (cùng check đăng
  ký trong `dormant`; trần đọc từ cấu hình của nó, cấu hình đọc lỗi thì dùng mặc định — chỉ có cảnh báo lúc khởi động).
  Module bật thì sổ dùng `webhooks.endpoints` của khách nhận được đếm lại ngay sau bước chuyển (mục tách / gộp của
  kernel).

### notifications
- **Chỉ tin bảo mật và giao dịch**, không tin quảng cáo. Gửi quảng cáo là việc của module ở repo riêng, tự chịu luật
  quảng cáo (chủ dự án, 09/12/2026). Loại tin giao dịch vẫn có thể đòi đồng ý (mục dưới).
- **Kênh qua trait kernel** (`Mailer`, `SmsSender`, `WebPushSender`, `MobilePushSender`) + hộp thư; bộ nối nhà cung cấp
  thật do người dùng viết ở repo riêng. `notifications` được dùng `autoxide_auth::api`. `mail` cũng được (chỉ
  `autoxide_auth::api::Users`, lấy bằng `later`): mail không giữ ID người dùng, phần xuất dữ liệu cá nhân của nó cần địa
  chỉ hiện tại của tài khoản.
- **Event hộp thư realtime chỉ mang ID và trạng thái**, vì bảng event giữ 7 ngày còn nội dung tin để REST trả (xoá tài
  khoản xoá được).
- **Nhắc hạn `privacy.*`** tới người giữ permission xử lý việc đó, nhóm `security`: không tắt được, không bị giới hạn mỗi giờ hay giờ yên lặng.
  Căn cứ hạn (do AI rà 10/12/2026; như mục `privacy` bên dưới — Luật 91/2025/QH15 Điều 23 khoản 1: báo cơ quan chậm nhất
  72 giờ từ khi phát hiện; NĐ 356/2025/NĐ-CP Điều 5 khoản 2–5: hạn phản hồi / thực hiện yêu cầu, Điều 29: báo chủ thể 72
  giờ; đối chiếu thêm bản NĐ 356 trên vbpl.moj.gov.vn và bản tóm tắt của PwC / EY 01–03/2026, không thấy văn bản sửa các
  thời hạn này).
  Người nhận theo permission (luật kiến trúc 7), tra bằng `PermissionHolders` của kernel: hạn yêu cầu của chủ thể dữ
  liệu → người giữ `privacy.requests.manage`, hạn báo vi phạm → `privacy.breaches.manage`, qua membership ở chính nút
  gốc của khách (`not_inherited`, kèm role toàn quyền), vì `privacy` đòi các permission này ở gốc (`require_at_root`):
  permission không theo nút mà truy vấn tính thừa hưởng thì gồm cả grant ở chi nhánh, người đó nhận nhắc mà bị 403. Với
  `auth`, người giữ role toàn quyền luôn có trong danh sách, nên quản trị viên vẫn nhận cùng người giữ quyền. Gửi từng
  người ngay trong lượt nhận event, không qua job gửi theo nhóm, để biết chắc có người nhận trước khi bỏ đường dự phòng.
  Hạn luật định không được mất: không có bên tra, permission không khai, không ai giữ, mọi người giữ đều bị bỏ (tài
  khoản vừa xoá), hay bên tra từ chối (khách tạm khoá, khách đã xoá) thì rơi về `TenantAdmins`; lỗi tạm để event giao
  lại. Giao lại không gửi trùng (khoá tin mỗi người theo ID event, cùng dạng với nhánh quản trị viên); riêng khi nhóm
  vừa đổi từ có người sang rỗng giữa hai lần giao, quản trị viên nhận thêm một tin — thừa còn hơn mất hạn. Tên
  permission viết thẳng trong `notifications` (không phụ thuộc phần riêng của `privacy`): đổi tên mà quên sửa thì rơi về
  quản trị viên kèm cảnh báo trong log. Yêu cầu hỗ trợ của nền tảng (`auth.support_access_requested`) đi cùng đường:
  người giữ `auth.support_access.approve` ở gốc (đúng người `auth` cho duyệt), khoá tin theo ID yêu cầu. Giới hạn: tối đa 100 người giữ quyền nhận một nhắc (hay
  `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` nếu nhỏ hơn), vì gửi ngay trong lượt nhận event, mà mọi bên nhận một
  event dùng chung quỹ thời gian của bộ phát.
- **Báo chủ thể khi yêu cầu được gia hạn / đóng** (`privacy.request_outcome`): `notifications` gửi một tin bảo mật
  (trong ứng dụng và email, không tắt được) cho mỗi kết quả `extended` / `completed` / `rejected`, khoá chống trùng
  theo ID yêu cầu + kết quả (giao lại, hay hai event cùng kết quả, không gửi hai lần — tới địa chỉ thô thì trong một ngày, xem Giới hạn của mục "Địa chỉ nhận tin của yêu cầu"). Event không mang chữ tự do nên
  tin chỉ nêu ID yêu cầu, hạn mới hay giờ đóng và trỏ về yêu cầu: lý do gia hạn / căn cứ từ chối đọc ở chính yêu cầu
  (người có tài khoản sau đăng nhập; người không tài khoản ở trang trạng thái theo token), không đi qua email. Căn cứ:
  Nghị định 356/2025/NĐ-CP Điều 5 (hiệu lực 01/01/2026; gia hạn tối đa một lần cho mỗi yêu cầu và bên kiểm soát phải
  thông báo lý do cần gia hạn cho chủ thể), Luật 91/2025/QH15 Điều 13 khoản 3, Điều 14 khoản 5 (như `privacy`). Do AI
  rà 17/12/2026; đã đọc bản ký số gốc datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf, trang 4–5
  (Điều 5 khoản 2–5: mỗi khoản "kéo dài thêm tối đa 01 lần gia hạn" và "thông báo cho chủ thể … lý do cần gia hạn"),
  khớp hạn trong `modules/privacy/rules/vn.json`. Người nhận:
  - chủ thể có tài khoản (`user_id`): tin vào tài khoản; tài khoản đã xoá thì bỏ;
  - chủ thể không tài khoản và cha mẹ / người giám hộ gửi thay (`guardian_relation`; trẻ có tài khoản thì báo cả tài
    khoản và người giám hộ): thư tới địa chỉ họ để lại cùng yêu cầu. Địa chỉ KHÔNG nằm trong event; `notifications` hỏi
    `privacy` lúc gửi qua trait `OutcomeRecipients` (`autoxide_privacy::api`), `None` thì không gửi. `privacy` đọc event
    bằng `api::request_outcome`, không bằng tên trường viết tay.
  Email chưa xác minh thì chỉ có tin trong ứng dụng (như mọi tin của `notifications`).
- **Địa chỉ nhận tin của yêu cầu** (`privacy`): trường tuỳ chọn `contact_email` khi gửi yêu cầu (người không tài khoản
  qua link, nhân sự ghi thay, người gửi thay qua `me/requests` và tool MCP). Vì: người không tài khoản chỉ có mã băm
  email trong sổ chủ thể, người giám hộ chỉ có tên và quan hệ — không có địa chỉ nào để báo, mà luật bắt báo. Thu thập ít
  nhất có thể: chỉ lưu khi có người cần (có `guardian` hay chủ thể không tài khoản; người dùng được báo qua tài khoản nên
  địa chỉ bị bỏ, không lưu), chuẩn hoá và kiểm dạng email; không bao giờ ra API, event, log hay bản xuất. Giữ trên dòng
  yêu cầu (`contact_email`, `contact_locale`) đến 24 giờ sau khi yêu cầu đóng (`request_contact::CONTACT_KEEP_HOURS`, đủ cho
  bên gửi thư nhận event kể cả giao lại), job nhắc hạn hằng giờ xoá; xoá ngay khi chủ thể bị xoá hay tài khoản bị xoá.
  Yêu cầu bị huỷ không phát event nên địa chỉ cũng xoá theo hạn đó. Yêu cầu còn mở giữ địa chỉ đến khi đóng (cần cho
  tin gia hạn và kết quả). Job xoá chạy cả khi module tắt (chế độ nghỉ) và có index `(closed_at, id)`. Tin `privacy` tới
  địa chỉ thô (kết quả, link / token yêu cầu, xác nhận địa chỉ) không ghi nhật ký gửi của `notifications`: đi thẳng
  sang `mail` dạng người nhận riêng tư (`notifications/src/private_mail.rs`); chống gửi trùng khi event giao lại bằng một
  dấu "đã gửi" một ngày trong bảng throttle (kernel lưu HMAC theo khoá khách), đặt SAU khi thư vào hàng đợi — lỗi không
  để lại dấu nên lần giao lại luôn gửi được. Lỗi (kiểm dấu, dựng nội dung, đưa vào hàng đợi): với link / token yêu cầu
  chỉ ghi log, không làm event thử lại; với kết quả và xác nhận địa chỉ thì trả lỗi để event được giao lại; máy chủ không có bên gửi mail thì chỉ ghi log. Dòng ghi trước thay đổi này bị migration `m0007_drop_private_address_messages` xoá.
  Vì: dòng nhật ký mang địa chỉ, token, link còn hạn và khoá chống trùng chứa ID event — người đọc nhật ký lấy
  ID từ event (audit, webhook) rồi thấy dòng là biết địa chỉ có trong hồ sơ; bản xuất khách cũng chép dòng; event thử
  lại chỉ ở nhánh địa chỉ khớp cũng lộ điều đó. Thông báo kết quả là nghĩa vụ luật định (không được mất lặng lẽ) và
  người xử lý yêu cầu vốn biết yêu cầu có địa chỉ liên hệ, nên loại đó không cần giấu lỗi.
  Giới hạn: link yêu cầu mất nếu hàng đợi `mail` hỏng đúng lúc đó (người xin lại); event giao lại sau hơn một ngày
  (khoá throttle tối đa một ngày), hai lần giao đồng thời hay đặt dấu lỗi có thể gửi thêm một thư; tin riêng tư còn chờ
  gửi đúng lúc nâng cấp (migration xoá dòng cũ) không đi — tin gia hạn / kết quả là thông báo, thư trùng vô hại hơn
  thư mất.
  Xác minh: người cầm link không có người giám hộ chỉ được để lại địa chỉ email của CHÍNH chủ thể (khớp mã băm trong sổ),
  nếu không 422 `contact_email` — để không ai gắn địa chỉ người khác vào yêu cầu rồi gửi thư tới đó. Mọi địa chỉ khác
  (người giám hộ, nhân sự ghi thay, người dùng gửi thay trẻ; trừ địa chỉ khớp chính chủ thể trong sổ khi không có người
  giám hộ) phải được chủ nhân xác nhận (double opt-in, `privacy/src/request_contact.rs`): yêu cầu mang hạn
  `contact_confirm_by` (7 ngày) và event `privacy.request_contact_added` (chỉ ID); `notifications` hỏi trait
  `ContactConfirmations` lúc gửi (token ký HMAC sinh lúc đó, gắn địa chỉ + hạn) và gửi một thư xác nhận (khoá theo ID yêu
  cầu; yêu cầu qua link hay `me/requests` tối đa 3 thư mỗi địa chỉ mỗi ngày, mỗi yêu cầu đếm một lần (dấu
  `contact_counted_at`, event giao lại không tốn lượt), quá thì im lặng bỏ — yêu cầu nhân sự ghi không bị đếm, để người
  ngoài không đốt được hạn mức của địa chỉ thật); người nhận gửi token tới
  `POST /privacy/request-contacts/confirm` (công khai). Chưa xác nhận thì `OutcomeRecipients` trả `None`; quá hạn thì job
  dọn xoá địa chỉ (yêu cầu đóng không xoá địa chỉ đang chờ xác nhận); xác nhận khi yêu cầu đã gia hạn / đóng thì ghi
  lại event kết quả mới nhất (bên gửi chống trùng theo người nhận) và giữ địa chỉ thêm 24 giờ từ lúc xác nhận
  (`contact_confirmed_at`). Trang nhận token: cấu hình khách `privacy.link.contact_confirmation`, không đặt thì thư mang mã.
  Vì: gửi kết quả tới địa chỉ chưa ai chứng minh là của mình có thể báo cho người lạ rằng một đứa trẻ / một người vừa gửi
  yêu cầu về dữ liệu. Thư xác nhận chỉ nêu ID yêu cầu, không nội dung, không tên chủ thể.
  Nhân sự đã tự kiểm địa chỉ là của người để lại nó (người giám hộ đến tận nơi, gọi lại) xác nhận thay: `POST
  /privacy/requests/{id}/contact/confirm` / tool `confirm_privacy_request_contact`, `privacy.requests.manage` ở gốc, lý
  do bắt buộc (1–1000 ký tự), AI agent cần người duyệt (vì từ đó tin về yêu cầu của một người — có thể là trẻ em — được
  gửi tới địa chỉ đó); cùng đường ghi với token (báo lại kết quả đã lỡ), event `privacy.request_updated` mang trạng thái
  địa chỉ (`contact_status`), không lý do, không địa chỉ; người xác nhận là actor của event (audit log giữ như mọi
  việc của nhân sự). Xác nhận bằng token cũng phát event này (actor công khai). Cột người và lý do trên dòng yêu cầu
  (`contact_confirmed_by`, `contact_confirm_reason`) xoá cùng địa chỉ (xoá chủ thể / tài khoản, cả ba nhánh của job
  dọn). Vì: lý do là chữ tự do nhân sự viết về người giám hộ (giấy tờ, hoàn cảnh) — là dữ liệu cá nhân của người thứ
  ba, chỉ cần khi còn địa chỉ để giải thích vì sao thư đi tới đó; audit log không xoá được dòng (chuỗi băm) nên không
  nhận chữ tự do, còn "ai làm, lúc nào, trạng thái trước / sau" đủ để trả lời khi bị hỏi. Chính chủ thể
  (`/me/requests`, tool `get_my_request` / `list_my_requests` / `submit_my_request`) thấy trạng thái và lúc xác nhận,
  không thấy người và lý do (cùng lý do; chủ thể không cần ID nhân sự). Địa chỉ quá hạn xác nhận mà job dọn chưa chạy: không xác nhận thay được
  (409 `privacy.request_contact_missing`), như token — thư đã hứa xoá địa chỉ khi không xác nhận kịp. Phản hồi yêu cầu
  cho thấy `contact_status` (`pending` / `confirmed` / `on_record` / `null`) và các mốc, không bao giờ địa chỉ.
  Đồng thời: xác nhận (token hay nhân sự) khoá dòng yêu cầu rồi kiểm lại; xoá chủ thể và job dọn ghi có điều kiện trên
  chính các cột đó, nên thứ tự nào cũng cho dòng nhất quán (test `privacy/src/tests/contact_races.rs`, cả hai database);
  dấu đếm thư chỉ ghi lên dòng còn địa chỉ.
- **Nhắc hạn hồ sơ đánh giá tác động** (`privacy.dossier_deadline`): đi cùng đường với hạn yêu cầu / vi phạm — người giữ
  `privacy.dossiers.manage` ở gốc của khách, rơi về quản trị viên.
- **Link của thông báo** (an ninh, chống open redirect): link tương đối chỉ là đường dẫn sạch (bắt đầu `/`, ký tự thứ hai
  không phải `/` hay `\`, không `\` ở đâu cả, không ký tự điều khiển, chỉ ASCII, không đoạn `.` / `..`, và trong phần đường dẫn mọi `%XX` phải giải ra ASCII in được khác `/` `\` `%`; link tuyệt đối thì phần sau host cũng theo luật đó, nên không `//` đầu). Link tuyệt đối
  chỉ `https` tới host của `AUTOXIDE_HTTP_PUBLIC_URL` hoặc host khai ở `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS` (so khớp
  đúng host và cổng, không user-info); `http` chỉ nhận đúng địa chỉ site khi site chạy `http` (máy phát triển). Host riêng
  của từng khách không có trong danh sách: khách dùng link tương đối. Email, mail tổng hợp, SMS và push ghép link tương
  đối với địa chỉ site: `kernel.public_url` của khách (địa chỉ giao diện của khách); khách chưa đặt thì dùng
  `AUTOXIDE_HTTP_PUBLIC_URL` (địa chỉ API của máy chủ: kernel chưa có địa chỉ giao diện chung cho cả máy chủ, nên đây là
  dự phòng và là giới hạn đã biết); chưa biết địa chỉ site
  thì bỏ link (cảnh báo log) thay vì gửi link cụt. Hộp thư trong ứng dụng giữ link tương đối. Link đã lưu từ bản
  cũ (luật lỏng hơn) được kiểm lại lúc gửi ra và lúc đọc hộp thư: không còn hợp lệ thì bỏ link. Link tuyệt đối chỉ nhận dạng
  chuẩn ASCII `<scheme>://<host[:port]>`. Giới hạn: đường dẫn không chứa chữ ngoài ASCII kể cả dạng `%XX` (từ `%80`), vì chữ vô hình / đảo chiều dạng UTF-8 không phân biệt được với chữ thường; query thì giữ nguyên và không được kiểm (giao diện tự chịu việc chuyển hướng theo tham số query).
- **Loại máy chủ tự gửi không gửi tay được**, vì câu chữ nói như hệ thống: gửi tay được thì người giữ
  `notifications.send` giả được tin bảo mật kèm link lừa đảo.
- **Loại tin cần đồng ý** (`NotificationKind::requires_consent(<mục đích privacy>)`, chỉ cho loại `transactional`): gửi
  khi `privacy::api::Consents::has_consent` trả `true`, hỏi lúc ghi tin VÀ ngay trước khi gửi từng tin / dựng mail tổng
  hợp (đồng ý có thể bị rút trong lúc tin chờ). Không đồng ý → mọi kênh `skipped`, lý do `no_consent` (không lỗi), ghi
  log. Mặc định an toàn cũng là `no_consent`: người nhận là email / số điện thoại thô (không tài khoản giữ sổ đồng ý, không
  kiểm chứng được ai đồng ý), khách chưa khai mục đích (`privacy.purpose_not_found`), máy chủ không chạy `privacy` (lấy
  bằng `StartContext::later` vì `privacy` đăng ký sau). Lỗi tạm thời của `privacy` → job thử lại, không đoán. Email gửi
  tay của loại cần đồng ý không nhận cc / bcc (lỗi `consent_required`; lúc gửi cũng chặn tin cũ có bản sao), vì địa chỉ
  bản sao không có tài khoản để kiểm đồng ý. Mail tổng hợp lưu các mục đích cần đồng ý của tin nó tóm tắt và hỏi lại
  trước mỗi lần gửi / thử lại; một mục đích không còn tính thì cả mail không gửi (an toàn hơn gửi thiếu). Giới hạn có
  sẵn: thư đã trao cho module `mail` (hàng đợi của nó) thì rút đồng ý không chặn được thư đó nữa; cửa sổ là vài giây
  tới lúc `mail` gửi xong hay hết lượt thử của nó. Dừng ngay lúc rút, chặt hơn hạn 15 ngày của NĐ 356. Không biến
  `notifications` thành kênh quảng cáo: không nhãn quảng cáo hay quy trình từ chối quảng cáo (Luật 91 Điều 28 khoản
  3–5); link huỷ nhận một chạm (mục dưới) chỉ là tuỳ chọn nhận của một loại tin giao dịch.
  Căn cứ (do AI rà 2026-12-12; đã đọc Luật 91/2025/QH15 bản Công báo số 971+972 —
  congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf, hiệu lực 01/01/2026 theo
  Điều 38 khoản 1; NĐ 356/2025/NĐ-CP bản ký số — datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf, hiệu
  lực 01/01/2026 theo Điều 42 khoản 1): Luật 91 Điều 9 khoản 2–4 (đồng ý tự nguyện, theo từng mục đích, kiểm chứng
  được; im lặng không là đồng ý), Điều 10 khoản 1–4 (rút đồng ý; bên kiểm soát phải thực hiện; không áp ngược cho xử lý
  trước đó), Điều 28 khoản 3–5, 7 (xử lý dữ liệu khách để quảng cáo phải được đồng ý, có cách từ chối, dừng khi được
  yêu cầu, chứng minh được); NĐ 356 Điều 6 khoản 1–3 (đồng ý kiểm chứng được ai / lúc nào / nội dung gì, lưu lại, cấm
  mặc định đồng ý), Điều 5 khoản 2 (rút đồng ý: phản hồi 02 ngày làm việc, dừng xử lý trong 15 ngày). NĐ 356 không có
  điều riêng về quảng cáo. NĐ 392/2026/NĐ-CP (hiệu lực 15/11/2026) không sửa Điều 5, 6 (Chương VII chỉ sửa
  Điều 17, 18, 19, 20, 25, 26 của NĐ 356) — do AI rà 12/12/2026, đã đọc bản Công báo số 566 ngày 30/10/2026 ký số:
  congbaocdn.chinhphu.vn/180507251028987904/2026/10/30/470847-1793260356_v1_1793322377_signed.pdf (trang
  congbao.chinhphu.vn/van-ban/nghi-dinh-so-392-2026-nd-cp-470847.htm); Điều 5 khoản 2, Điều 6 đối chiếu bản ký số NĐ 356.
- **Publish / unpublish / rollback mẫu thông báo chỉ có REST, không có tool MCP** (chủ dự án, 12/12/2026).
  Vì: thao tác đổi nội dung gửi tới mọi người nhận; để người làm, không để agent làm qua MCP.
- Email thông báo có cc/bcc/đính kèm đi qua endpoint riêng `POST /notifications/messages/email` (approval cho agent), vì
  approval của kernel gắn theo endpoint. Nội dung dựng một lần lúc nhận yêu cầu và gửi đúng bản đó (kể cả thử lại), để
  sửa mẫu sau khi duyệt không đổi được thư. Giới hạn và quyền đọc file kiểm qua `autoxide_mail::api::MailCheck` (một chỗ
  giữ luật, ở module mail) lúc nhận yêu cầu, và mail kiểm lại lúc gửi.
- **Khoá chống trùng duy nhất theo loại tin và người nhận** (`(tenant_id, kind, dedupe_key, recipient_key, channel)`,
  migration `m0006_dedupe_per_recipient`; `recipient_key` = `user:<id>` / `email:` / `phone:` + HMAC-SHA256 của địa chỉ đã
  chuẩn hoá theo khoá của khách (`SecretKey::derive_for`, mục đích `notifications.recipient`; 192 bit đầu, hex) — băm
  trần thì người đọc cột (bản xuất khách) băm thử địa chỉ đoán trước là biết người đó đã nhận tin; đổi khoá gốc thì tin
  cũ không còn khớp chống trùng (giao lại event cũ có thể gửi thêm một lần); quá hạn lưu job dọn thay khoá băm thành
  `purged:<id tin>` (dữ liệu cá nhân không giữ quá hạn lưu); migration `m0008_rekey_plain_recipient_keys` thay luôn
  khoá băm trần ghi trước đó bằng `purged:<id tin>` — chọn bỏ thay vì tính lại (cần bước nâng cấp dữ liệu có khoá gốc,
  và chỉ làm được cho dòng còn địa chỉ; cái được chỉ là chống trùng cho event cũ giao lại): giao lại event cũ tới địa
  chỉ thô sau nâng cấp có thể gửi thêm một lần. Gửi `tenant_admins` ghi cho mỗi quản trị viên khoá
  `~admins:<khoá>` (tiền tố `~` người gọi không đặt được). Giới hạn mỗi giờ của tin gửi nhiều người (`~admins`, `~group`)
  đếm ở ngăn riêng mỗi cách chọn (nếu chung ngăn với gửi thẳng thì `throttled` lộ ai trong nhóm; đổi lại một người có thể
  nhận tới 3 lần trần mỗi giờ). `POST /messages/{id}/retry` cần thêm `notifications.messages.read` (kết quả là dòng nhật
  ký có người nhận và địa chỉ: chỉ `send` thì gửi `tenant_admins` rồi gửi lại từng tin là đọc được email quản trị viên).
  Vì: khoá do bên gọi đặt; chung không gian giữa các loại thì tin loại này (kể cả loại máy tự gửi) bị coi là đã gửi; chung
  giữa các người nhận / cách chọn người nhận thì kết quả lộ tin của người khác — dò được ai là quản trị viên
  (`tenant_admins` khoá `K` rồi `user_id = X` khoá `K:X`) hay ai đã nhận một khoá. Kết quả một yêu cầu chỉ phụ thuộc tin
  trước đó của chính (loại, người nhận / `tenant_admins`, khoá); gọi lại y hệt vẫn không gửi trùng.
  Gửi tay `tenant_admins` (REST, MCP) trả kết quả rỗng: số tin / kênh bị bỏ theo từng quản trị viên cho người chỉ có
  `notifications.send` đếm được khách có bao nhiêu quản trị viên; người có `notifications.messages.read` tìm tin qua
  nhật ký gửi (lọc `kind`, khoá `~admins:<khoá>`). `Notifier::notify` của module khác vẫn trả đủ (bên gọi là code tin
  cậy, cần biết đã gửi được chưa). Gửi theo nhóm (`/messages/group`) cũng không trả số người (mục gửi theo nhóm). Giới hạn: phản hồi `POST /messages` có `Idempotency-Key` lưu
  trước bản này vẫn được phát lại nguyên (có `message_ids`) tới khi khoá hết hạn giữ; thời gian trả lời tăng theo số
  quản trị viên (ghi tin từng người trong lượt gọi) — đo được về lý thuyết, chấp nhận.
  Giới hạn: tin ghi trước `m0006` có `recipient_key` rỗng, yêu cầu gọi lại qua lần nâng cấp có thể gửi thêm một lần —
  kể cả tin sự cố tự động gửi quản trị viên (`webhooks.endpoint_paused`, `files.file_infected`,
  `mail.address_suppressed` giao lại sau nâng cấp); gửi lại tới địa chỉ thô sau hạn lưu cũng gửi thêm một lần.
- **Báo sự cố và việc chờ duyệt tới người phụ trách** (`modules/notifications/src/responsible.rs`; 24/12/2026, do AI chọn): người giữ
  permission xử lý được việc đó, tại đơn vị của nó (giữ ở đơn vị cha cũng tính; việc chỉ xử lý được ở gốc thì tra ở gốc; role chờ duyệt chỉ tính
  membership ở đơn vị đó hay trên nó, vì `auth` coi người nhánh khác duyệt là từ chối), trừ
  người vừa làm việc đó; không tới được ai thì mọi quản trị viên. Tên permission viết thẳng như nhắc hạn `privacy.*`.
  File nhiễm và địa chỉ bị chặn vẫn tới mọi quản trị viên. Bảng loại tin và người nhận: `docs/NOTIFICATIONS.md`.
  Bảo mật (không tắt được): role chờ duyệt, sự cố dữ liệu cá nhân, file nhiễm, nhật ký kiểm toán hỏng; còn lại `transactional`.
  SMTP riêng của khách hỏng thì không báo qua email, vì thư đi đúng máy chủ đang hỏng.
  Việc chờ duyệt gộp một tin mỗi người mỗi giờ: nhập trăm đơn vị một lúc không thành trăm email.
  Giới hạn: việc chờ duyệt phát sinh thêm trong cùng giờ không báo lại (câu chữ nói rõ; số còn chờ ở số liệu tổng quan).
- **Chỉ nghe event có module khai** (`context.events().contains`): module nguồn tắt hay bản chưa có event đó thì loại tin nằm yên,
  không chặn khởi động.
- **Tắt một loại tin có hiệu lực cả với tin đang chờ** (24/12/2026, do AI chọn): lần gửi và bản gộp đọc lại lựa chọn ngay trước khi
  gửi (`preference_off`); tin bảo mật không xét.
- **Hạn lưu áp mọi kênh:** quá hạn thì xoá địa chỉ, tham số và link của tin ở nhật ký gửi, cả trong ứng dụng và push; gửi lại tin đã
  xoá giá trị → 409 `notifications.message_expired`.
- **Khoá gộp của tin sự cố.** Gom bằng `dedupe_key` theo sự cố và khoảng thời gian tính từ `occurred_at` của event (không phải lúc
  nhận, nên giao lại không gửi trùng): một tin mỗi endpoint mỗi ngày UTC; file nhiễm và địa chỉ bị chặn một tin mỗi khách
  mỗi giờ UTC (đợt tải lên hàng loạt hay gửi tới danh sách hỏng không thành hàng trăm tin; câu chữ nói rõ sự cố cùng giờ
  không báo lại). Tin chỉ mang ID, mã lý do, `scheme://host` của webhook, tên mối đe doạ (lọc ký tự) — không địa chỉ
  email, tên hay nội dung file. Chặn tay (`manual`) không báo: chính quản trị làm.
- **`server_only` trên `NotificationKind`:** loại có cờ này chỉ máy chủ gửi — gửi tay hay gửi lại tin gửi tay của loại đó
  → 422 `automatic`. Loại `Security` mặc định `server_only`; mọi loại có sẵn của `notifications` đều `server_only`.
  `GET /kinds` công khai cờ cho giao diện. `notifications.platform_notice` khoá mẫu như `Security` (khách không thay
  mẫu), vì câu chữ là `{title}` / `{body}` tuỳ ý của nền tảng.
- **Gỡ kênh đẩy khi mất truy cập:** `auth.access_revoked` lý do `locked_out` / `recovered` thì `notifications` xoá push
  subscription và device token của người đó (người lạ có thể đã giữ tài khoản, không để tin tiếp tục tới thiết bị cũ).
- **Gửi theo nhóm người giữ permission hay thành viên đơn vị** (`Recipient::Holders`, `POST /messages/group`, tool `send_group_notification`;
  tra bằng `unstable::access::PermissionHolders`, `Manifest::optional` — không phụ thuộc `auth`): người gọi cần
  `notifications.send` và `notifications.send_group` (theo nút) **tại đơn vị nhắm tới**; tính cả nhánh dưới
  (`include_below`) thì phải giữ nó ở gốc khách (`require_at_root`) — vì nhánh dưới có thể ngoài phạm vi người gọi và
  kernel chưa có cách hỏi "quyền này phủ cả cây con không". REST / MCP / GraphQL chỉ trả `queued`, không danh sách
  hay số người (chủ dự án, 16/12/2026); lỗi vượt trần chỉ nêu trần. Giới hạn: 422 vượt trần vẫn cho biết nhóm có hơn
  `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` người (một ngưỡng do máy chủ đặt, không dò dần được); phản hồi có
  `Idempotency-Key` lưu trước bản này vẫn phát lại `recipients` tới khi khoá hết hạn giữ. Vì: nhóm mặc định tính cả người thừa kế quyền từ đơn vị cha / gốc — ngoài
  phạm vi người gửi chỉ giữ `send_group` ở đơn vị con (gửi permission chỉ quản trị viên có tại đơn vị con thì số người
  ≈ số quản trị viên cả khách); đếm riêng phần trong phạm vi thì phức tạp, nên không trả số. Người có
  `notifications.messages.read` tìm tin qua nhật ký gửi (lọc `kind`). Lúc nhận yêu cầu chỉ kiểm (permission
  có trong danh mục, một câu đếm `total`) rồi xếp job; job mở từng trang 50 người theo user id, phần đọc của từng người
  như gửi cho một người (tuỳ chọn, giờ yên lặng, đồng ý, giới hạn mỗi giờ), rồi ghi cả trang cùng job trang kế trong
  một transaction. Chống trùng: mỗi lần gửi có mã = băm (SHA-256, 32 hex) của loại + khoá + bộ chọn nhóm (permission hay
  `members`, đơn vị, `inherited`, `below`) — không có bộ chọn thì gửi cùng khoá tới nhóm khác trả `queued: false`, lộ
  rằng đã có ai dùng khoá đó cho một nhóm, và nhóm mới lỡ tin (giới hạn: lặp lại đúng một yêu cầu đã gửi bằng 0.0.7 sau
  khi nâng cấp ra mã mới, nên nhóm nhận lại một lần — 0.x chấp nhận, ghi ở changelog); tin của từng người
  mang khoá `~group:<mã>:<user id>` (khoá duy nhất của bảng tin), job đầu `unique_key` `group:<mã>`, job trang kế
  `group:<mã>:<số trang>` — độ dài cố định (job queue giới hạn 200 ký tự), và người gọi không đặt được khoá bắt đầu
  bằng `~` (nếu đặt được thì dò ra ai có trong nhóm hay chặn trước một người khỏi lần gửi). Gọi lại cùng loại + khoá
  + nhóm trả `queued: false`. Lỗi của riêng một người (tài khoản vừa xoá…) thì bỏ người đó, lỗi tạm thời (500 / 503) thì cả
  trang thử lại. Bên cung cấp không trả `total` → lỗi nội bộ (không kiểm được trần). Giới hạn: khoá job chỉ giữ 7 ngày sau khi
  job xong, nên gửi lại cùng loại + khoá + nhóm đúng lúc khoá trang đầu đã hết mà khoá trang sau còn thì chuỗi trang dừng
  sớm (không ai nhận trùng; chỉ người mới vào nhóm có thể bị sót). **Trần** `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS`
  (mặc định 1000): quá trần lúc xếp → 422 `notifications.group_too_large` (cách đơn giản, người gọi biết ngay); nhóm
  lớn lên sau đó thì job dừng ở trần (log cảnh báo, không có bảng trạng thái). Không có bên cung cấp → 422
  `notifications.group_unavailable`. Tài khoản dịch vụ không bao giờ nhận. Giới hạn: job không kiểm lại quyền người
  gọi (như mọi tin đã xếp hàng). **Thành viên đơn vị** (`HolderGroup::members(unit)`; REST / MCP `members: true`,
  không kèm `permission` — có cả hai, thiếu cả hai, hay `include_inherited` với `members` → 422 báo mọi lỗi một lần):
  cùng quyền người gọi (ở đơn vị; `include_below` ở gốc), cùng trần, cùng job / khoá chống trùng (job mang
  `members: true`, `permission` rỗng; job cũ thiếu trường thì là người giữ quyền). Chọn bằng cờ thêm vào `HolderGroup`
  thay vì biến thể `Recipient` mới: luồng `Recipient::Holders` (xếp job, lý do `role`) dùng lại nguyên vẹn. Lỗi chọn
  nhóm báo cùng lỗi giá trị trong một lần 422, sau bước kiểm quyền. Giới hạn: job `members` do bản cũ nhận (triển khai
  cuốn chiếu) đọc thành permission rỗng và bị bỏ (log cảnh báo); nhóm thành viên ở gốc khách là quét cả khách (kế hoạch
  truy vấn chỉ kiểm cho nút không phải gốc).
- **Một lần gửi về nhiều đơn vị** (`Recipient::HoldersAcross(HolderUnits)`, chủ dự án duyệt): mỗi người MỘT tin, số liệu
  cộng trên đúng các đơn vị người đó với tới ("với tới" = gửi riêng đơn vị đó cũng tới họ), link của đơn vị khi chỉ một,
  link chung khi nhiều. Vì: gửi từng đơn vị thì người có quyền từ nút trên nhận một tin mỗi đơn vị, và quá giới hạn mỗi
  giờ thì tin bị bỏ. Chỉ code của module gọi được, không có REST / MCP. Nội dung từng người ghép ở đúng một hàm
  (`HolderUnits::content_for`, bản giả dùng chung); dòng tin chỉ lưu tổng của người đó. Mỗi đơn vị chỉ mang SỐ (cộng
  được), không mang chữ: chữ của nhiều đơn vị không gộp được, và số `1` ở mỗi đơn vị cho luôn "bao nhiêu đơn vị".
  Mã lần gửi gồm loại, khoá và cách chọn người, KHÔNG gồm danh sách đơn vị (khác gửi một đơn vị): bên gọi chạy lại
  thường đếm lại ra danh sách hơi khác, tính cả danh sách thì mỗi người nhận tin thứ hai. Danh sách đơn vị nằm trong
  payload của job (không bảng mới, không API nào trả payload), chép sang job trang kế: vì vậy trần 500 đơn vị và khoảng
  250 KB. Loại job riêng `notifications.units_send`: thêm trường vào `GroupSend` thì worker bản cũ bỏ qua trường lạ và gửi
  sai người. Giới hạn như gửi một đơn vị: quyền đọc lại ở mỗi trang 50 người, không đọc lại lúc giao từng tin (tin chờ
  giờ yên lặng / mail tổng hợp vẫn đi khi người đó vừa mất quyền). Đơn vị không thuộc khách: 404 lúc xếp hàng; rời khách sau
  đó (tách khách) thì bị bỏ, người của các đơn vị còn lại vẫn nhận — một đơn vị không được làm hỏng cả lần gửi.
- **Gói chỉ đọc không giữ thông báo lại** (`Manifest::always_enabled`): job của `notifications` và `mail` chạy như thường,
  mọi đường (hộp thư, email, mail tổng hợp, thử lại); test `plan_read_only.rs` giữ điều này. Vì vậy không có cờ "vẫn gửi
  khi chỉ đọc" theo loại tin. Thứ đứng lại khi gói chỉ đọc là job và event của module GỬI: module đó đánh dấu
  `allowed_while_read_only()`.
- **Gửi tay tới địa chỉ thô cần thêm `notifications.send_external`:** gửi tay tới email / số điện thoại thô, `cc` / `bcc`, và
  gửi lại tin gửi tay như vậy. Gửi tới người dùng của khách (theo id) hay mọi quản trị viên chỉ cần `notifications.send`.
  Vì: địa chỉ thô là đường đưa dữ liệu ra ngoài khách mà không qua danh bạ của khách.
- **Email theo tài khoản chỉ tới địa chỉ đã xác minh:** người nhận `Recipient::User` có `email_verified_at` rỗng (đọc
  qua `autoxide_auth::api::Users`) thì kênh email bỏ với `no_address`, mọi nhóm tin kể cả bảo mật; kênh khác vẫn gửi.
  Job gửi hỏi lại ngay trước khi gửi (tài khoản còn hoạt động, đã xác minh, email vẫn là địa chỉ đã chụp): che tin chờ
  giờ yên lặng / mail tổng hợp, tin gửi lại, tin ghi trước luật này, tài khoản đổi email trong lúc tin chờ.
  Vì: địa chỉ chưa xác minh có thể là của người khác (gõ nhầm, mạo danh lúc đăng ký) — gửi tới đó là lộ dữ liệu cá nhân.
  Thư buộc tới địa chỉ chưa xác minh (xác minh email, đặt lại mật khẩu, link đăng nhập, lời mời) do `auth` gửi thẳng
  qua `mail`; link yêu cầu của `privacy` đi theo địa chỉ thô (`Recipient::Email`), không theo tài khoản.
  Căn cứ (do AI rà 16/12/2026; nguồn như mục "Căn cứ và phạm vi" của chương Dữ liệu cá nhân): Luật 91/2025/QH15 và
  NĐ 356/2025/NĐ-CP đòi bên xử lý bảo vệ dữ liệu cá nhân khỏi bị lộ cho người không có quyền; đây là biện pháp kỹ thuật,
  không phải nghĩa vụ riêng của một điều luật.
  Giới hạn: quản trị viên tạo bằng `autoxide user create` / lúc khởi động chưa xác minh email thì chỉ nhận tin bảo mật
  trong ứng dụng tới khi xác minh; gửi tay theo `user_id` trả `skipped: no_address` nên người gửi đoán được tài khoản
  đó chưa có email dùng được. Tin đang chờ mà tài khoản đã đổi sang email mới thì bỏ, không chuyển sang địa chỉ mới.
  `Users::find` của `auth` đọc `read()` (bản sao có thể trễ): ngay sau khi đổi email, thư có thể còn tới địa chỉ cũ
  (đã xác minh của chính tài khoản) — muốn kín cần `auth` công bố hàm đọc bản vừa commit.
- **Web push mỗi trình duyệt tối đa một lần mỗi tin:** lỗi của một trình duyệt không cắt lượt gửi; tin chỉ thử lại khi
  chưa trình duyệt nào nhận; dịch vụ báo mất (404 / 410) thì gỡ đăng ký. Đẩy di động cùng luật; ghi sổ (lần dùng, đếm
  lỗi, gỡ token) sau khi gửi hỏng chỉ log, không làm job chạy lại.
  Vì: không cần bảng ghi nhận theo thiết bị mà vẫn không gửi trùng khi thử lại.
  Giới hạn: thiết bị lỗi tạm trong lúc thiết bị khác đã nhận thì lỡ tin đó; job chết giữa lượt hay ghi kết quả tin
  hỏng sau khi đã gửi thì lần chạy lại có thể gửi trùng — `PushContent::reference` (ID tin): bộ nối gửi làm `Topic`
  web push (RFC 8030) / collapse key, service worker dùng làm `tag`, để bản lặp thay bản trước (ghi ở NOTIFICATIONS.md).
  Không làm bảng ghi nhận theo thiết bị: ghi "đã gửi" trước khi gửi thì job chết là mất tin, ghi sau thì vẫn còn khe
  trùng — đánh đổi không đáng cho kênh đã có cách gộp ở phía nhận; bộ gửi web push ở repo riêng (chủ dự án).
  Web push bị từ chối hẳn (lỗi `Validation`) không gỡ đăng ký (chỉ đẩy di động gỡ).
- **Trần thiết bị mỗi người** (`devices.rs`): tối đa 10 đăng ký web push và 10 token di động; đăng ký thêm gỡ dòng lâu
  không dùng nhất (`last_used_at`, chưa dùng thì `created_at`; sắp trong Rust vì hai database xếp NULL khác nhau), cùng
  transaction, event `push_subscription_removed` lý do `limit`; đầu transaction đăng ký khoá các dòng của người đó (lệnh
  ghi không đổi gì) nên hai đăng ký đồng thời không vượt trần trên Postgres. Job gửi đọc tới trần, mới tạo trước.
  Vì: endpoint web push do người dùng gửi (đường dẫn tuỳ ý trên dịch vụ đẩy) — không trần thì một người khiến máy chủ gọi hàng
  nghìn URL mỗi tin; và đọc có giới hạn mà không trần thì có thiết bị lặng lẽ không nhận.
- **Endpoint web push chỉ trên dịch vụ đẩy được phép** (`AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS`; host trùng hay host con
  sau dấu chấm), ngoài việc chặn mạng nội bộ; khác → 422 `notifications.push_subscription_invalid`. Một hàm kiểm dùng
  chung lúc đăng ký và lúc gửi (`me::allowed_push_endpoint`): `https`, không userinfo, host là tên miền (không IP, không
  dấu chấm cuối), cổng mặc định; lưu và gửi URL đã chuẩn hoá, không lưu chuỗi gốc (`\` là `/` với URL https — kiểm một
  chuỗi mà gửi chuỗi khác thì bộ phân tích khác ra host khác). Mục cấu hình phải có ít nhất hai nhãn, không IP, không
  cổng; mô tả cảnh báo đuôi rộng (`googleapis.com`). Bộ gửi không theo redirect (hợp đồng `WebPushSender`). Đăng ký đã
  lưu trên host không còn được phép không được gửi và bị gỡ trước tiên khi đủ trần thiết bị.
  Mặc định `fcm.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com`, `push.apple.com`
  (do AI rà 18/12/2026): Apple yêu cầu cho phép `*.push.apple.com` (developer.apple.com, "Sending web push notifications
  in web apps and browsers"; WWDC22 phiên 10098); Firebase liệt kê `fcm.googleapis.com` (firebase.google.com/docs/
  cloud-messaging, network configuration); Firefox dùng `updates.push.services.mozilla.com`; Edge dùng
  `*.notify.windows.com`; danh sách dịch vụ đẩy đã biết của pushpad.xyz có thêm `jmt17.google.com` (Chrome còn cấp) và
  `android.googleapis.com` (GCM cũ, Google đã tắt — không thêm).
  Vì: endpoint do người dùng gửi, chỉ đòi "URL công khai" thì máy chủ gọi URL bất kỳ thay người dùng. Trình duyệt dùng
  dịch vụ khác: nhà vận hành thêm host.
- **Số điện thoại không đoán nước:** `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` (mã gọi, vd `84`) cho số dạng trong
  nước; không đặt thì chỉ nhận số quốc tế (`+…`, `00…`), số dạng trong nước → 422 `recipient.phone`. Vì: core trung lập,
  không gắn một nước. Địa chỉ đã lưu là E.164 nên lúc gửi đọc lại không cần mã nước.
- **SMS tới tài khoản chỉ tới số đã xác minh:** kênh `sms` của tin gửi theo tài khoản dùng số `auth` công bố qua
  trait `autoxide_auth::api::VerifiedPhones` (lấy bằng `context.require` tuỳ chọn; tra chỉ khi loại tin có kênh `sms`).
  Không có số đã xác minh, tài khoản bị khoá, hay không có `auth` → `no_address`. Job gửi hỏi lại ngay trước khi gửi
  (tài khoản còn hoạt động, số vẫn là số đã chụp): số bị gỡ / đổi trong lúc tin chờ thì `no_address`, không gửi tới số
  cũ. Vì: như email — số chưa xác minh có thể là của người khác. Tài khoản không email cũng nhận được SMS khi có số đã
  xác minh.
- **Huỷ nhận một chạm** (`unsubscribe.rs`, RFC 8058): email của loại tin `transactional` gửi tới tài khoản mang
  `List-Unsubscribe: <AUTOXIDE_HTTP_PUBLIC_URL/api/v1/notifications/public/unsubscribe/{token}>` +
  `List-Unsubscribe-Post`; `POST` công khai lưu `kind:<khoá>` / `email` / `false` cho người đó (cùng đường lưu với
  `PUT /me/preferences`, actor hệ thống). Token = `link_token` của kernel (khách lấy từ token, lý do xuyên khách
  `notifications.unsubscribe`) + ID người dùng, 8 hex băm khoá loại tin, 32 hex HMAC-SHA256 (khoá `derive_for(khách,
  "notifications.unsubscribe")`, nhận cả khoá cũ sau đổi khoá gốc); không hạn dùng (thư cũ vẫn huỷ được, token chỉ tắt
  đúng một loại email của một người); chỉ `POST` (trình quét link GET không huỷ); khách chỉ đọc vẫn
  huỷ được (`allowed_while_read_only`; người nhận từ chối bất cứ lúc nào, NĐ 91/2020/NĐ-CP Điều 13 khoản 4); tài khoản đã xoá → trả như thành công, không ghi (không tạo lại dữ liệu gắn ID người đã
  xoá). Không có link: tin bảo mật, tin tới địa chỉ thô, mail tổng hợp, `AUTOXIDE_HTTP_PUBLIC_URL` chưa đặt hay không
  `https` (RFC 8058). Link dùng địa chỉ máy chủ, không `kernel.public_url` của khách (đó là giao diện).
  Giới hạn: ai có thư (người nhận chuyển tiếp thư) tắt được email loại đó của người nhận — chỉ một kênh, bật lại được.

### address
- **`ETag` = bộ đang hiệu lực tại `as_of` (mặc định hôm nay giờ VN) ghép với bộ nhập mới nhất:** nhập một bộ hiệu lực
  tương lai đặt `valid_to` cho đơn vị bị thay ngay lúc nhập (và `valid_to` nằm trong dữ liệu trả về), nên `ETag` phải
  đổi lúc nhập; tới ngày hiệu lực dữ liệu đổi nên `ETag` đổi lần nữa. Handler chốt `as_of` và `max-age` từ một đồng hồ
  duy nhất, đọc `ETag` trước dữ liệu. Khi `as_of` mặc định, `max-age` bị cắt tới 00:00 giờ VN hôm sau (sàn một phút).
- **Danh mục hành chính VN sau sáp nhập** (34 tỉnh, 3.321 xã, không cấp huyện) dùng chung mọi khách; mọi module cần địa
  chỉ dùng `api::AdministrativeUnits` (chủ dự án).
- **Dữ liệu đóng gói là chuỗi bộ theo ngày hiệu lực** (`modules/address/data/vn-2025`, `vn-2026-04-30`, `vn-2026-09-01`,
  `vn-2026-09-20`), mỗi bộ đủ mọi đơn vị tại ngày đó; `address.import` không nêu `path` nhập hết theo thứ tự ngày, bộ đã
  nhập thì bỏ qua. Bộ đã phát hành không sửa; đổi danh mục thì thêm bộ mới ở cuối. Mã đơn vị không đổi nghĩa: xã lên
  phường và tỉnh lên thành phố giữ mã, chỉ đổi tên và loại từ ngày hiệu lực (`as_of` trả tên cũ trước ngày đó). Vì: nhập
  một bộ gộp sẽ đẩy cả ba thay đổi về cùng một ngày và sai lịch sử.
  Căn cứ (do AI rà 14/12/2026): NQ 237/NQ-UBTVQH16 ngày 14/4/2026 (UBTVQH, thành lập 10 phường Đồng Nai trên cơ sở nguyên
  trạng 10 xã cùng tên, Điều 1; hiệu lực 30/4/2026, Điều 2) — đã đọc bản gốc PDF
  (datafiles.chinhphu.vn/cpp/files/vbpq/2026/4/nq-237.pdf; vanban.chinhphu.vn/?docid=217876&pageid=27160); NQ 36/2026/QH16
  ngày 24/8/2026 (thành lập thành phố Quảng Ninh trên toàn bộ tỉnh Quảng Ninh, Điều 1; hiệu lực 01/9/2026, Điều 2) và NQ
  39/2026/QH16 ngày 24/8/2026 (thành phố Bắc Ninh; hiệu lực 20/9/2026) — đã đọc bản gốc PDF ký số
  (datafiles.chinhphu.vn/cpp/files/vbpq/2026/9/nq36.nqtl_tpqn_0001_1.signed.pdf, …/nq39.nqtl_tpbn_0001.signed.pdf);
  NQ 388/NQ-UBTVQH16 ngày 04/8/2026 (12 phường Bắc Ninh trên cơ sở nguyên trạng 12 xã; hiệu lực 20/9/2026) — chỉ đọc
  trang Công báo số 495 (congbao.chinhphu.vn/van-ban/nghi-quyet-so-388-nq-ubtvqh16-470313.htm: số, ngày, hiệu lực) và
  tin báo, chưa đọc điều khoản; NQ 30/2026/QH16 (thành phố Đồng Nai, hiệu lực 30/4/2026) — đọc bản "toàn văn" đăng trên
  xaydungchinhsach.chinhphu.vn, chưa đọc PDF ký số. Công văn 1123 của Cục Thống kê (2026) không tìm được bản gốc, không
  dùng làm căn cứ: danh sách đơn vị lấy từ web service chính thức của Cục Thống kê
  (danhmuchanhchinh.nso.gov.vn/DMDVHC.asmx, hỏi ngày 14/12/2026 cho từng ngày hiệu lực; mỗi bộ khớp từng đơn vị về tên,
  loại, tỉnh; mã không đổi). Các nghị quyết trên chỉ đổi tên và loại, không gộp hay tách đơn vị; tổng vẫn 34 tỉnh /
  thành, 3.321 đơn vị cấp xã. Chưa kiểm: nghị quyết nào khác sau 20/9/2026 (web service không báo thay đổi tới 14/12/2026).
- **Bộ đầu `vn-2025` từ provinces.open-api.vn** nhúng binary (chủ dự án cho phép), đã đối chiếu web service chính thức
  `DMDVHC.asmx` (`DenNgay` 01/07/2025, hỏi 17/12/2026): 34 tỉnh / thành, 3.321 xã khớp từng đơn vị về mã, tên, loại, tỉnh;
  nguồn chỉ thừa khoảng trắng ở 42 tên. Manifest giữ tên nguồn cũ (bộ đã phát hành không sửa). Ba bộ 2026 lấy từ web
  service của Cục Thống kê (nguồn chính thức).
- **Tự nhập bộ đóng gói**: job `address.import_bundled` mỗi giờ trên database điều khiển (lượt đầu ngay khi khởi động)
  nhập các bộ đóng gói khi chưa có gì hay bản cập nhật mang bộ mới hơn; bộ đóng gói cũ hơn bộ đang dùng thì bỏ qua.
  Vì: bản cài mới không kiểm được địa chỉ tới khi người vận hành nhớ chạy `address.import`. Bảng đổi đóng gói có điều kiện
  riêng (chưa từng nhập, và bảng đang dùng có ngày tải cũ hơn), nên lượt trước hỏng giữa chừng thì lượt sau nhập nốt.
- **"Đã nhập" nghĩa là đang dùng** (24/12/2026, do AI chọn): nhập đích danh (`path`) một bộ từng nhập nhưng đã bị thay thì
  nhập lại — cách bỏ một bộ đính chính sai. Bộ đóng gói (không nêu `path`, hay job) thì từng nhập là bỏ qua, để không đè bộ
  đính chính của người vận hành. Cột `sha256` không được trùng nên cùng nội dung với ngày hiệu lực khác ghi mã băm kèm ngày
  (`import.rs`, `dated`), không thêm migration.
- **`AdministrativeUnits::validate` trả hai lớp lỗi**: `Result<Result<Address, Vec<FieldError>>, Error>` — lỗi nhập
  liệu bên trong để bên gọi gộp vào lỗi của mình, lỗi máy chủ bên ngoài (503 `address.unavailable`), không gói lỗi
  database thành 422.
- **Tìm `q` bằng `LIKE '%…%'` trên `name_folded`** (không index phục vụ được): danh mục vài nghìn dòng dùng chung, quét
  đủ nhanh; không thêm `TextIndex`.
- **Bảng đổi địa chỉ cũ → mới** (`modules/address/data/vn-2025-mapping`: `manifest.json` + `mappings.csv`, 10.571 dòng,
  1,28 MB nhúng binary) chuyển từ file xlsx chính thức của Cục Thống kê, sheet `Tổng hợp_không merge`
  (danhmuchanhchinh.nso.gov.vn/TAPTIN/BangChuyendoiĐVHCmoi_cu_final.xlsx, tải 15/12/2026, SHA-256
  `213966723785859dedd7c88965d6f12f8c3c508c91796e003804cf60a1054fc2`; SHA-256 và nguồn ghi ở manifest). Chuyển bằng
  script ngoài repo, không sửa tay giá trị nào: chỉ gộp khoảng trắng, đệm số 0 đầu cho mã bị Excel cắt, tách mã trong
  ngoặc ở tên tỉnh / huyện, dòng không có xã cũ (4 đặc khu đảo, Thổ Châu, vùng bãi bồi Kim Đông) giữ mã xã cũ rỗng và
  đưa mô tả của nguồn vào ghi chú. Mỗi dòng là một cặp (đơn vị cũ, đơn vị mới) nên quan hệ nhiều–nhiều nằm ở chính các
  dòng (xã cũ tách → nhiều dòng cùng mã cũ; nhiều xã cũ gộp → nhiều dòng cùng mã mới), kèm `portion` (`whole` /
  `partial`, suy ra từ chữ "phần" trong ghi chú) và `note` nguyên văn nguồn; nguồn không có tỷ lệ. Bảng `address_mapping_set`
  (mỗi file nhập, SHA-256 của `mappings.csv`) và `address_unit_mapping`, migration `m0003`. Nhập cùng lệnh
  `address.import` (không nêu `path` thì nhập luôn bảng đóng gói; thư mục có `mappings.csv` thì nhập bảng đổi): cùng SHA-256
  với bảng đang dùng thì bỏ qua, nội dung khác thì thay cả bảng trong một transaction (dữ liệu dẫn xuất từ một file, không có lịch sử từng
  dòng). Tra: `GET /api/v1/address/unit-mappings` (lọc `old_province`, `old_district`, `old_commune`, `new_commune`),
  tool `address.list_unit_mappings`, `AdministrativeUnits::replacements`; công khai như các endpoint danh mục; bộ lọc
  không khớp → 404 `address.mapping_not_found`. Tên đơn vị mới là tên trong file nguồn (tên danh mục có thể khác dấu
  thanh / dấu nháy), muốn tên hiện hành thì hỏi `units`. Đối chiếu (do AI rà 15/12/2026): cả 3.321 đơn vị mới trong
  bảng có trong bộ `vn-2025`, cùng tỉnh và tên (bỏ dấu thanh, dấu nháy; có test); chưa đối chiếu từng dòng bảng với web
  service `DMDVHC.asmx` (web service chỉ có danh mục, không có quan hệ cũ → mới). Lỗi của nguồn, giữ nguyên: ba mã xã cũ
  gán cho hai xã khác tên trong cùng huyện (`00553` Cổ Bi / Đặng Xá, `01615` Hồng Quang / Mỹ Hưng, `02485` Công Đa / Phú
  Thịnh) — tra theo mã trả cả hai, phân biệt bằng tên. Không có căn cứ pháp lý riêng: bảng là công cụ tra cứu của Cục
  Thống kê, không thay văn bản gốc (QĐ 19/2025/QĐ-TTg).
- **Nhập bộ đơn vị:** cùng ngày hiệu lực = đính chính (sửa tại chỗ, mở lại đơn vị đóng nhầm); bộ cũ hơn bộ đang dùng →
  409 `address.import_older`. Bộ đang dùng chọn theo `effective_from` rồi `imported_at`; "hôm nay" theo múi +07:00 cố
  định. Tool MCP `get_unit` cùng `search_units`, `validate_address`.

## Dữ liệu cá nhân

### Căn cứ và phạm vi
- **Căn cứ chung của chương.** Nơi lưu và log: core không tự đặt `data_residency`; người vận hành tự đặt hạn giữ log
  đăng nhập / request.
  Căn cứ (do AI rà 08/12/2026): Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 (hiệu lực 01/01/2026; đã đọc bản ký Điều
  19–24) và NĐ 356/2025/NĐ-CP (hiệu lực 01/01/2026, thay NĐ 13/2023). NĐ 392/2026/NĐ-CP (hiệu lực 15/11/2026, Điều
  48) sửa NĐ 356: Điều 17 (thêm khoản 2a, NĐ 392 Điều 42), Điều 18 khoản 4–6 và Điều 19 khoản 4–6 (hồ sơ đánh giá tác
  động, Điều 43–44), Điều 20 khoản 3 (Điều 45), Điều 25 khoản 1, 3 (hồ sơ cấp giấy chứng nhận kinh doanh dịch vụ xử lý
  dữ liệu cá nhân: bỏ bản sao đăng ký doanh nghiệp, nộp qua Cổng dịch vụ công, thẩm định 08 ngày làm việc, bổ sung 11
  ngày làm việc; Điều 46) và thay cả Điều 26 (cấp lại / cấp đổi gộp một thủ tục, 05 ngày làm việc; Điều 47); không sửa
  Điều 5, 6. Phần Điều 25–26 (do AI rà 12/12/2026): đã đọc nguyên văn NĐ 392 bản Công báo số 566 ký số 30/10/2026 (ban hành
  20/10/2026, Điều 46–47, Điều 48 hiệu lực 15/11/2026, Điều 49 khoản 3 chuyển tiếp; URL ở mục `privacy` dưới) và Điều
  25–26 cũ ở bản ký số NĐ 356 (datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf; bản cũ Điều 25 khoản 1
  điểm b là bản sao giấy chứng nhận đăng ký doanh nghiệp). Điều 25–26 là
  thủ tục hành chính của doanh nghiệp kinh doanh dịch vụ xử lý dữ liệu cá nhân, core không làm phần nào. Lưu tại Việt Nam: Luật An ninh mạng 116/2025/QH15 (hiệu lực 01/7/2026) Điều 25 và NĐ
  333/2026/NĐ-CP (hiệu lực 19/8/2026, Công báo số 499) Điều 19–20: doanh nghiệp trong nước lưu tại Việt Nam thông tin
  cá nhân của người dùng tại Việt Nam, doanh nghiệp nước ngoài chỉ khi Bộ trưởng Bộ Công an quyết định; nhật ký hệ
  thống giữ tối thiểu 12 tháng.
- **Phân vai.** Core giữ phần chung: phân loại và che trường, xuất / xoá theo người dùng (`PersonalData`,
  `USER_DELETED`), hạn lưu theo module, nơi lưu theo khách, sổ bên xử lý. Module nền `privacy` (chủ dự án, 09/12/2026)
  giữ đồng ý, yêu cầu của chủ thể, sổ sự cố, sổ hoạt động xử lý và hồ sơ đánh giá tác động (xử lý; chuyển ra nước
  ngoài).

### Module `privacy`: đồng ý, yêu cầu của chủ thể, sổ sự cố, hồ sơ

Hợp đồng và luồng: `docs/PRIVACY.md`.
- **Chủ thể không có tài khoản** (khách vãng lai, người nhận tin, khách do nhân viên nhập) phải ghi nhận được đồng ý
  (chủ dự án, 14/12/2026). Chủ thể = loại + giá trị (`email`, `phone` E.164, `contact` = ID bản ghi người của module
  khác, `user`), bảng `privacy_subject`; `subject_id` (duy nhất TRONG khách: khách khác nêu cùng ID người dùng không
  chiếm được) nằm ở cột `user_id` của sổ đồng ý như ID người dùng, nên quy tắc đồng ý / hạn chế / lịch sử dùng chung một
  đường. Xoá chủ thể để lại dòng đánh dấu `erased_at` (không mã băm, không ngày sinh): ID trần không nhận đồng ý nữa,
  loại của nó vẫn biết. Email theo luật email chung của kernel (`email::checked`, như auth / mail / notifications); chủ
  thể đã lưu với địa chỉ luật đó nay từ chối giữ ID, không tra / đăng ký theo địa chỉ đó nữa — lỗi kiểm chỉ theo chuỗi
  gõ vào, nên form xin link công khai không lộ ai có hồ sơ. Email / số điện thoại chuẩn hoá rồi chỉ lưu
  HMAC-SHA256 với khoá dẫn xuất theo khách (`SecretKey::derive_for`, tra bằng `verification_keys_for`: sau khi đổi
  khoá gốc, chủ thể được đăng ký / tra lại (`resolve`) hay xin link bằng email thì băm lại theo khoá mới; chủ thể không
  quay lại trước khi gỡ khoá cũ thì mất — chủ thể không có hạn lưu nên giữ khoá cũ chừng nào họ còn có thể quay
  lại, `docs/OPERATIONS.md`); không lưu, không trả bản thô. Module khác hỏi / ghi đồng ý qua hợp đồng ổn định của kernel
  `autoxide_kernel::privacy::SubjectConsents` (`privacy` cài; chủ dự án, 22/12/2026: cập nhật mục này theo hợp đồng
  kernel của 0.3.0, vì module ở repo riêng chỉ dựa vào phần ổn định, không dựa `privacy::api`). Rút không cần tài khoản: token
  ký HMAC theo khách trong link thư, `POST /privacy/withdrawals` công khai, không hết hạn, chỉ rút được; không còn gì
  để rút thì không thêm dòng sổ hay event (bấm lại không làm phình sổ). Xuất / xoá theo
  chủ thể (xoá bỏ mã băm, ngày sinh, trạng thái; sổ đồng ý giữ dưới ID trần; event `privacy.subject_erased`) gọi cả phần
  của mọi module qua `autoxide_kernel::privacy::SubjectData` — mục ngay dưới.
  Giới hạn: `privacy` không phụ thuộc `auth` nên không kiểm một ID
  `user` có là người dùng của khách không (chỉ ảnh hưởng chính khách đó); số điện thoại không bỏ số 0 sau mã nước
  (`+840912…` khác `+84912…`).
- **Xuất / xoá người không có tài khoản ở mọi module** (22/12/2026, do AI chọn): module giữ dữ liệu theo email, số điện
  thoại hay bản ghi người góp `privacy::SubjectData` (`export`, `erase`), kể cả khi tắt (`DormantContext::subject_data`).
  `privacy` gọi mọi module khi nhân sự xuất (`POST /subjects/{id}/export`) hay xoá (`POST /subjects/{id}/erase`); module
  ngoài không nghe `privacy.subject_erased` để xoá. Nhân sự nêu lại giá trị (`value`), service so với mã băm rồi mới chuyển cho module; không nêu thì dùng địa chỉ
  của chính người đó còn giữ trong yêu cầu của họ; không ai còn biết thì `skip_modules: true` (chỉ phần của `privacy`; dữ liệu
  ở module khác ở lại, không có tin nào báo chúng xoá sau). Bản ghi người (`contact`) thì ID đã biết nên luôn hỏi module, kể cả khi
  gửi `skip_modules`; vì thế module nào hỏng hẳn thì chủ thể loại này chỉ xoá được sau khi sửa module đó.
  Module xoá trước, dòng chủ thể sau cùng: module nào lỗi thì chủ thể còn nguyên, gọi lại đúng lệnh đó.
  Lỗi của module trả thành một lỗi tạm `503 kernel.subject_data_failed` chỉ nêu tên module (câu lỗi của module có thể lỡ
  mang địa chỉ; lỗi 4xx thì lớp idempotency lưu và phát lại cho lần gọi tiếp). Người có hai dòng chủ thể (xoay khoá mà
  quên đặt khoá cũ) được xuất / xoá cả hai. Bằng chứng `subject_erased` và hai event mang `modules` (`null`: bỏ qua).
  Vì: `privacy` chỉ giữ mã băm; lưu thêm bản thô (hay cho nó vào event / payload job) để gọi module sau là giữ đúng thứ
  luật bảo phải xoá. `POST /requests/{id}/export` từ chối người không có tài khoản
  (`409 privacy.subject_without_account`), đóng tay yêu cầu xoá của họ (xoá một phần) ghi `remaining: null`: bản xuất
  theo tài khoản không thấy gì về họ nên sẽ trả bản thiếu và ghi bằng chứng sai.
  Căn cứ: Luật 91/2025/QH15 Điều 4 khoản 1, Điều 14 (như hai mục bên cạnh; do AI rà 15–16/12/2026).
  Giới hạn: nhật ký gửi của `mail` / `notifications` và lời mời của `auth` chưa góp phần (hết hạn theo hạn lưu của
  chúng; thư riêng tư cố ý không lộ người nhận); địa chỉ `mail` chặn vì khiếu nại hay chặn tay giữ tới khi nhân sự xoá; dữ liệu module ghi cho người đó trong lúc lệnh xoá đang chạy có thể sót;
  email của người có tài khoản nằm trong dữ liệu gửi lúc chưa đăng nhập phải xoá riêng theo email.
- **Yêu cầu của chủ thể không có tài khoản** (chủ dự án, 14/12/2026: mọi chủ thể, không chỉ người dùng). Ba đường,
  cùng hạn luật định và nhắc hạn: người dùng tự gửi (`/me/requests`); link trong thư — token ký HMAC theo khách
  (`r1.<chủ thể>.<hết hạn>.<HMAC>`, khoá dẫn xuất riêng, không mở được bằng token rút), phát cho nhân sự có
  `privacy.requests.manage` (`GET /subjects/{id}/request-token`) hay module khác (`api::Subjects::request_token`),
  gửi tới `POST /privacy/subject-requests` công khai, kênh `link`; nhân sự ghi thay yêu cầu nhận trực tiếp / giấy tờ
  (`POST /requests` với ID chủ thể). Token CÓ hạn 30 ngày (khác token rút không hạn): nó mở yêu cầu xem / xoá, nên thư
  cũ bị chuyển tiếp không dùng mãi được; bên kiểm soát vẫn xác minh trước khi trả dữ liệu, kênh trả lời là địa chỉ đã
  nhận link. Không dò được chủ thể: endpoint không nhận email / số điện thoại; token sai, của khách khác, của chủ thể
  chưa có / đã xoá trả cùng một lỗi `privacy.invalid_request_token`; chống lạm dụng: cần token do bên kiểm soát phát,
  tối đa 5 yêu cầu còn mở qua link mỗi chủ thể (429; đếm trong transaction ghi sau khi khoá ghi dòng chủ thể, nên
  lệnh gửi cùng lúc xếp hàng, không vượt trần), cộng giới hạn theo IP chung. Không phát token cho người dùng
  (`409 privacy.subject_is_user`: đăng nhập để gửi). Trẻ em (theo ngày sinh đã ghi, mọi tuổi dưới 16, tuổi tính lúc nhận yêu cầu): yêu cầu nêu
  cha, mẹ / người giám hộ gửi thay (`guardian`, cột `guardian_relation` / `guardian_name`, migration
  `m0008_request_guardian`), thiếu thì `409 privacy.guardian_required` — trừ `withdraw_consent` / `restrict` /
  `object` (chỉ làm dừng xử lý: nhận cả khi trẻ tự gửi, hướng an toàn cho chủ thể, như link rút); người thành niên kèm
  `guardian` thì `409 privacy.not_a_child`. Áp cho cả ba đường. Tên người gửi thay không vào event (chỉ quan hệ); xoá
  cùng nội dung tự do. Xoá chủ thể không tài khoản đóng yêu cầu còn mở của họ như xoá tài khoản (xoá `completed`, bằng
  chứng `{"subject_erased": {"by", "modules"}}`; còn lại `cancelled`; nội dung tự do xoá; `subject_deleted_at`).
  Căn cứ (do AI rà 15/12/2026; đọc bản gốc): Luật 91/2025/QH15 bản Công báo số 971+972
  (congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf) Điều 2 (chủ thể là mọi
  người có dữ liệu được xử lý), Điều 4 khoản 1 (quyền), khoản 4 (không gây khó khăn, cản trở việc thực hiện quyền),
  khoản 5 (thực hiện trong thời hạn Chính phủ quy định), Điều 24 khoản 2 (trẻ em: người đại diện theo pháp luật thay mặt
  thực hiện các quyền của chủ thể); NĐ 356/2025/NĐ-CP bản ký số gốc
  (datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf, trang 3–4 đọc bản quét) Điều 5 khoản 1 (bên kiểm
  soát xây dựng quy trình, thủ tục, biểu mẫu để chủ thể thực hiện quyền), khoản 2–4 (thời hạn, không đổi — bảng
  `rules/vn.json`); tìm văn bản sửa Điều 5 sau NĐ 392/2026: không thấy; Bộ luật Dân sự 2015 Điều 136 (như mục trẻ em).
  Giới hạn: ở đường link, người xưng là cha mẹ không được máy xác minh; nhân viên xác minh trước khi thực hiện.
- **Người không có tài khoản tự theo dõi và tự xin link.** Xem trạng thái: dùng lại chính token yêu cầu (không token
  riêng — một link vừa gửi yêu cầu vừa xem, không thêm khoá hay bảng; đọc được thì cũng đã gửi yêu cầu được), `POST
  /privacy/subject-requests/status` công khai (token trong thân, không trên URL), `Page` mọi yêu cầu của chủ thể đó chỉ
  gồm loại, trạng thái, ngày nhận, hai hạn luật định, ngày đóng — không nội dung tự do, không người gửi thay; token sai /
  khách khác / chủ thể chưa có, đã xoá, là người dùng: cùng lỗi `privacy.invalid_request_token`. Xin link: `POST
  /privacy/subject-requests/links` `{email}` luôn `202` rỗng; request chỉ kiểm dạng email, đếm theo địa chỉ mạng (10 /
  giờ, quá thì 429 — không phụ thuộc email), cả khách (60 / giờ, quá thì 429 `privacy.request_link_busy` — không phụ thuộc
  email nên không lộ gì, người thật biết phải chờ; mỗi lần xin gửi một thư qua SMTP chung không tính hạn mức thư của
  khách, nhiều địa chỉ mạng không biến endpoint thành đường gửi thư hàng loạt; đánh đổi: kẻ có vài chục địa chỉ mạng
  khoá được kênh này của khách từng giờ — người thật vẫn đăng nhập được, hay nhờ nhân sự cấp token; các trần đều theo
  từng khách: máy chủ có N khách (khách chỉ do nền tảng tạo) nhận gấp N, chưa có trần chung toàn máy chủ) và theo
  email (3 / ngày, quá thì im lặng bỏ), rồi ghi lần xin vào
  `privacy_request_link` (email thô, ngôn ngữ, chưa biết chủ thể) và xếp job `privacy.send_request_link` mang ID của nó
  — không tra gì, nên câu trả lời và thời gian như nhau. Job so HMAC; khớp chủ thể loại `email` còn sống thì gắn
  `subject_id`; khớp hay không đều cùng một câu cập nhật có điều kiện (`resolved_at`: job chạy lại không ghi lần hai) và
  event `privacy.request_link_requested` (chỉ `link_id`) cùng transaction — event chỉ khi khớp thì audit log / webhook
  (mọi event, có giờ) thấy địa chỉ vừa gõ có trong sổ. `notifications` nghe event, gọi trait `api::RequestLinks`: khớp
  thì địa chỉ + token sinh lúc đó, gửi loại `notifications.privacy_request_link` (trang `privacy.link.subject_request`
  của khách) hay `…_request_token` (chưa đặt trang); không khớp (hay chủ thể vừa bị xoá) thì thư
  `…_request_none` (câu trung tính "địa chỉ này không dùng được để xin link") tới cùng địa chỉ — hai trường hợp đều đúng một thư riêng tư, cùng dấu "đã gửi",
  dòng lần xin ở lại tới hạn như nhau; khoá chống trùng theo `link_id`. Ngoại lệ đã biết: lỗi tạm thời ở bước chỉ nhánh
  khớp có (cấp token, băm lại mã chủ thể) để lại một dòng log cảnh báo phía máy chủ (không địa chỉ); chỉ người vận hành
  đọc được. `privacy` vẫn không phụ thuộc `mail` /
  `notifications`.
  Vì: email thô không được vào event (audit log, webhook nhận mọi event), payload job (job lỗi hẳn giữ payload 90 ngày
  ở hàng chết) hay log; bảng riêng giữ nó tối đa 1 ngày (job `privacy.remind` xoá; hạn lưu `privacy.request_links`).
  Bảng không vào bản xuất dữ liệu khách (`Manifest::unexported_tables`): dòng khớp có `subject_id`, dòng không khớp
  thì không — bản xuất chụp lúc đó là lộ địa chỉ có trong sổ.
  Tin `notifications.privacy_request_link` / `…_request_token` / `…_request_none` không ghi dòng nhật ký gửi của
  `notifications` và đi `mail` dạng người nhận riêng tư; dấu chống gửi trùng nằm ở bảng throttle (khoá HMAC theo khách).
  Căn cứ (do AI rà 16/12/2026; đọc bản gốc): Luật 91/2025/QH15 bản Công báo số 971+972 ngày 24/7/2025
  (congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf, hiệu lực 01/01/2026 theo
  Điều 38) Điều 4 khoản 1 điểm a (được biết về hoạt động xử lý), c, d (xem, yêu cầu cung cấp…), khoản 4 (tạo điều kiện
  thuận lợi, không gây khó khăn, cản trở), khoản 5 (kịp thời thực hiện trong thời hạn), Điều 3 khoản 2, 3 (đúng mục đích;
  lưu trong thời gian phù hợp mục đích — cơ sở giữ email thô một ngày); NĐ 356/2025/NĐ-CP bản ký số gốc
  (datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf, trang 3–4 bản quét, ban hành 31/12/2025, hiệu lực
  01/01/2026) Điều 5 khoản 1 (quy trình, thủ tục, biểu mẫu rõ ràng; bảo đảm chủ thể được biết về thủ tục thực hiện quyền
  của Điều 4 khoản 1 Luật), khoản 2–3 (phản hồi 02 ngày làm việc, cung cấp đầy đủ thông tin về thủ tục). Văn bản sửa
  đổi: trang văn bản của NĐ 356 trên chinhphu.vn không liệt kê văn bản sửa đổi / thay thế; NĐ 392/2026/NĐ-CP (như mục
  "Căn cứ và phạm vi") không sửa Điều 5; tìm văn bản mới hơn không thấy.
  Giới hạn: thư mang token nằm ở payload job gửi của `mail` (job lỗi hẳn giữ ở hàng chết tới 90 ngày, lâu hơn
  hạn 30 ngày của token; hàng job không vào bản xuất khách, API hàng chết không trả payload); địa chỉ ở
  `mail_private_recipients` tới khi job xong; xoá chủ thể xoá luôn các lần xin của họ; chủ thể loại `phone` / `contact` không tự xin được (không gửi SMS); người cầm token thấy mọi yêu cầu
  của chủ thể, kể cả yêu cầu nhân sự ghi thay; quá 3 lần xin / ngày cho một email thì khoá email đó 24 giờ — người lạ
  xin 4 lần mỗi ngày là chặn được việc tự xin của chủ thể (người đó vẫn liên hệ nhân sự), và lần xin bị khoá trả nhanh
  hơn (chỉ lộ "email này vừa bị xin nhiều", không lộ có trong sổ); khách đặt / bỏ trang
  `privacy.link.subject_request` đúng lúc event được giao lại thì có thể gửi hai thư (chống trùng theo loại tin).
- **Trẻ em: đồng ý của cha mẹ / người giám hộ.** Ghi ngày sinh của chủ thể (`privacy_subject.birth_date`; chưa ghi =
  thành niên); ngưỡng tuổi là dữ liệu có ngày hiệu lực (`rules/vn.json`, mục `children`: dưới 16 là trẻ em; từ đủ 7
  cần đồng thời đồng ý của trẻ và người đại diện, dưới 7 chỉ người đại diện). Đồng ý thay ghi `party = guardian`, quan
  hệ (`parent` / `guardian` / `court_appointed`), tên, bằng chứng (bắt buộc); chỉ nhận khi chủ thể là trẻ em theo ngày
  sinh đã ghi. Rút của bất kỳ ai (trẻ, người đại diện, link) đặt cả hai về `false`; hạn chế / phản đối chỉ gỡ khi MỌI
  bên bắt buộc đồng ý lại sau nó. Người 16–17 tuổi (chưa thành niên theo Bộ luật Dân sự nhưng không còn là trẻ em) tự
  đồng ý: Luật 91 Điều 24 dùng "trẻ em" (Luật Trẻ em Điều 1: dưới 16), không dùng "người chưa thành niên".
  Ngày sinh ghi được bằng ba đường: nhân sự (`PUT /subjects/{id}/birth-date`), module khác
  (`api::Subjects::record_birth_date`, được ghi đè — module đã tự kiểm tuổi), chính người dùng (`PUT /me/birth-date`)
  chỉ MỘT lần: ngày khác đã ghi thì `409 privacy.birth_date_recorded`, vì trẻ em tự sửa thành người lớn sẽ bỏ qua đồng
  ý của cha mẹ.
  Giới hạn (thêm): tách khách thì `privacy_subject` ở lại khách nguồn — khách mới phải ghi lại ngày sinh của trẻ
  (`copy_on_split` chép cả chủ thể email của khách nguồn, không hợp); người giám hộ RÚT đồng ý của người thành niên vẫn
  được ghi (chỉ đồng ý bị chặn) — hướng an toàn cho chủ thể.
  Vì: Luật chỉ đòi đồng ý kép khi công bố đời tư, NĐ 330 phạt mọi xử lý thiếu đồng ý kép từ đủ 7 tuổi — theo văn bản
  chặt hơn, áp cho cả bản quy định 01/01/2026 (Luật Trẻ em Điều 6 khoản 11 đã cấm công bố khi thiếu đồng ý kép).
  Căn cứ (do AI rà 15/12/2026; đọc bản gốc): Luật 91/2025/QH15 Điều 24 khoản 2, 3 (Công báo số 971+972; Luật không
  định nghĩa trẻ em, không giao Chính phủ hướng dẫn — NĐ 356 Điều 1 không có Điều 24); NĐ 330/2026/NĐ-CP Điều 60 khoản 1
  điểm a–c, khoản 2 điểm b, khoản 3 (Công báo số 498 ngày 04/9/2026, hiệu lực 19/8/2026); Luật Trẻ em 102/2016/QH13
  Điều 1, Điều 6 khoản 11 (văn bản hợp nhất 108/VBHN-VPQH ngày 27/8/2025); Bộ luật Dân sự 2015 Điều 136 khoản 1, 2.
  Giới hạn: xác minh tuổi (NĐ 330 Điều 60 khoản 1 điểm a) là việc của khách — module chỉ áp tuổi được ghi; xoá dữ liệu trẻ khi người đại diện rút (NĐ 330 Điều 60 khoản 3) là việc của module giữ dữ liệu, nghe
  `privacy.consent_recorded`. NĐ 56/2017/NĐ-CP chưa xác minh bản gốc.
- **Căn cứ của module.**
  Căn cứ (do AI rà 11/12/2026; đã đọc Luật 91/2025/QH15 bản Công báo số 971+972 —
  congbao.chinhphu.vn/van-ban/luat-so-91-2025-qh15-45578.htm; NĐ 356/2025/NĐ-CP bản ký số gốc —
  datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf, trang Công báo của NĐ 356 không tìm được; NĐ
  392/2026/NĐ-CP bản Công báo số 566 — congbao.chinhphu.vn/van-ban/nghi-dinh-so-392-2026-nd-cp-470847.htm, chỉ sửa
  Điều 17 (thêm khoản 2a), 18–20, 25, 26 của NĐ 356, không chạm các điều dưới):
  Luật 91/2025 Điều 4 khoản 1 (quyền: biết, đồng ý / không đồng ý / rút, xem, sửa, cung cấp, xoá, hạn chế, phản đối, yêu
  cầu biện pháp bảo vệ) và khoản 5 (thực hiện trong thời hạn Chính phủ quy định); Điều 9 (đồng ý theo từng mục đích,
  biết rõ loại dữ liệu / mục đích / bên kiểm soát / quyền, kiểm chứng được, im lặng không là đồng ý); Điều 10 (rút đồng
  ý, hạn chế; không áp cho xử lý trước đó); Điều 23 khoản 1 (báo cơ quan chuyên trách chậm nhất 72 giờ từ khi phát
  hiện), khoản 2 (bên kiểm soát lập biên bản xác nhận vi phạm); Điều 13 khoản 3, Điều 14 khoản 5 (không sửa / không xoá
  được vì lý do chính đáng thì báo chủ thể); Điều 10 khoản 1, Điều 14 khoản 2 (từ chối rút đồng ý, hạn chế, xoá chỉ
  trong các trường hợp Điều 19 — xoá thêm trường hợp vi phạm Điều 4 khoản 3); Điều 19 khoản 1 (xử lý không cần đồng ý,
  điểm a–đ), khoản 2 (cơ chế giám sát); Điều 22 (cập nhật hồ sơ đánh giá tác động). NĐ 356 Điều 5 khoản 2–5 (phản hồi
  02 ngày làm việc; thực hiện 15 / 10 / 20 / 15 ngày; có bên xử lý / bên thứ
  ba 20 / 15 / 30 ngày; gia hạn tối đa một lần 15 / 10 / 20 / 15 ngày, báo lý do); Điều 6 (cách xin đồng ý kiểm chứng
  được, lưu sự đồng ý, bên kiểm soát chứng minh, không mặc định đồng ý, báo khi là dữ liệu nhạy cảm); Điều 28 (nội
  dung thông báo vi phạm, Mẫu số 08); Điều 29 (dữ liệu vị trí / sinh trắc học: báo chủ thể trong 72 giờ, công khai khi
  không gửi kịp, giữ hồ sơ sự cố có dữ liệu vị trí / sinh trắc học tối thiểu 5 năm kể từ ngày khắc phục xong); Điều 42
  khoản 2 (NĐ 13/2023/NĐ-CP hết hiệu lực từ 01/01/2026). Rà lại 17/12/2026 (AI, đọc toàn văn: Luật bản PDF Công báo
  congbaocdn.chinhphu.vn/CongBaoCP/VanBan/2025/6/45578/57730-1-2025971-97291-2025-qh15.pdf; NĐ 356 bản ký số quét, nhận
  dạng chữ trang 1–40, đối chiếu ảnh trang 5, 28; NĐ 392 bản Công báo số 566): Luật thông qua 26/6/2025, hiệu lực
  01/01/2026; NĐ 356 ký 31/12/2025, hiệu lực 01/01/2026; không thấy văn bản nào khác sửa NĐ 356; Phụ lục mẫu chưa đối
  chiếu lại.
- **Căn cứ xử lý theo mục đích.** Mỗi phiên bản thông báo ghi `legal_basis` (`consent` mặc định, hay một trường hợp
  Điều 19 khoản 1: `vital_interest`, `emergency`, `state_function`, `contract`, `legal_obligation`) kèm `basis_detail`
  bắt buộc với căn cứ khác `consent`; danh sách là dữ liệu có ngày hiệu lực (`legal_bases` trong `rules/vn.json`, mỗi
  căn cứ đánh dấu dùng cho mục đích và / hay để từ chối). Mục đích không dựa trên đồng ý: không nhận đồng ý
  (`409 privacy.consent_not_basis`), `has_consent` trả "được xử lý" = mục đích còn hiệu lực và không đang hạn chế /
  phản đối (một hàm cho module khác, thay vì bắt chúng biết căn cứ). Đổi căn cứ phải xin lại (`consent_from_version`
  tăng) để đồng ý cũ không sống lại khi quay về `consent`. Hồ sơ điền sẵn mục đồng ý / căn cứ (`prefill: legal_bases`).
  Agent AI khai mục đích / đăng thông báo phải chờ người duyệt (`approval = "agent"`, tool
  `requires_approval_for_agent`): một căn cứ khác `consent` mở xử lý cho mọi người. `GET /notices/{key}` và
  `current_notice` trả `legal_basis` để giao diện chỉ hỏi đồng ý khi cần.
  Giới hạn: cơ chế giám sát của Điều 19 khoản 2 (quy trình, đánh giá rủi ro, kiểm tra định kỳ, kênh phản ánh) là tổ
  chức của khách, core không đo được.
- **Từ chối có căn cứ.** Đóng `rejected` yêu cầu xoá, rút đồng ý, hạn chế, phản đối bắt `refusal_basis` (căn cứ có
  `refusal`: các trường hợp Điều 19, hay `others_rights` — Điều 4 khoản 3); loại khác không bắt (sửa: "lý do chính đáng"
  không có danh sách). Gia hạn và đóng (`completed` / `rejected`) ghi event `privacy.request_outcome` (chỉ ID, loại,
  kết quả, hạn) để module gửi tin báo chủ thể; lý do đọc cùng yêu cầu (`GET /me/requests/{id}`, trang trạng thái theo
  token — trả `extension_reason`, `resolution`, `refusal_basis`). `privacy` không phụ thuộc `notifications` (chiều phụ
  thuộc có sẵn: `notifications` nghe event của `privacy`).
  Căn cứ: NĐ 356/2025 Điều 5 khoản 2–5 (gia hạn phải thông báo lý do cho chủ thể); Luật 91/2025 Điều 13 khoản 3, Điều 14
  khoản 5 (do AI rà 17/12/2026, nguồn ở mục "Căn cứ của module").
  Người không có tài khoản và người gửi thay được báo qua địa chỉ để lại cùng yêu cầu (mục "Địa chỉ nhận tin của yêu
  cầu", phần `notifications`), ngoài trang trạng thái theo link. Yêu cầu đóng vì tài khoản / chủ thể đã xoá không phát
  event: không còn ai để báo (địa chỉ đã xoá cùng chủ thể).
- **Đóng `completed` yêu cầu rút đồng ý** thì rút lời đồng ý đã có TRƯỚC yêu cầu, cùng transaction: của mục đích nêu trong đó, hay của mọi
  mục đích khi không nêu — đóng "đã làm" mà không rút gì là sai với điều họ xin. Đồng ý đưa ra sau yêu cầu là câu trả lời mới hơn, giữ, dù
  có nêu mục đích hay không (do AI chọn, 26/12/2026). Lời của chính người đó và lời của cha mẹ / người giám hộ xét riêng: một bên trả lời
  lại sau yêu cầu không giữ hộ lời cũ của bên kia. Rút một bên mà đồng ý vẫn còn tính thì event mang `consent_remains: true`, `api::withdrawal` không
  báo dừng, và dòng sổ ghi rõ chỉ lời của bên đó. Trước / sau là thứ tự database ghi (ID của yêu cầu), không phải `received_at` nhân sự khai.
  Nêu mục đích mà người đó chưa trả lời thì vẫn ghi một lần từ chối, làm bằng chứng.
- **Giao yêu cầu cho ai** ghi thêm event `privacy.request_assigned` (ID yêu cầu, loại, người mới, người cũ, các hạn; không nội
  dung) khi `assignee_id` đổi sang một người: `notifications` nghe đúng event này, không so trước / sau của
  `privacy.request_updated`. Sự cố vừa
  ghi đã có `privacy.breach_recorded`.
- **Danh sách yêu cầu cho nhân sự** lọc `kind`, `assignee_id`, `due_before` (chỉ yêu cầu còn mở), sắp `sort=due`.
  Index (`m0012_request_lists`) cho các cách dùng hằng ngày: sắp theo hạn (cả khi lọc `status` hay `due_before`), lọc
  người xử lý, lọc chủ thể + trạng thái. Lọc `kind` (8 giá trị) và các tổ hợp hiếm khác chạy trong thứ tự của index
  đã chọn, không thêm index riêng: bảng ít dòng mỗi khách, thêm index cho mọi tổ hợp chỉ làm chậm lần ghi.
- **Agent ghi "đồng ý" thay người khác phải có người duyệt; rút thì không bao giờ chờ** (chủ dự án, 25/12/2026). Chốt ở
  `PrivacyService::append`, một chỗ cho REST, MCP, GraphQL: `granted: true` của agent, hay của bất kỳ lời gọi nào qua MCP, mà không
  kèm lượt duyệt thì từ chối. `/me/consents` cũng vậy (agent không phải là chủ của nó; chính chủ duyệt). Sổ đồng ý ghi credential
  của agent, yêu cầu duyệt, người duyệt; chủ thể chỉ thấy là có agent ghi. Người đó rút, phản đối, hay gửi yêu cầu rút sau lúc
  agent xin (yêu cầu rút lúc xin còn mở cũng tính, dù sau đó đã đóng) thì lượt duyệt không ghi được (`privacy.refused_since_asked`): ý chí mới
  nhất thắng. Yêu cầu hạn chế / phản đối còn hiệu lực thì chặn dù ghi TRƯỚC lúc agent xin (`privacy.restriction_in_force`; do AI chọn,
  26/12/2026): người duyệt có thể không biết có nó, và một chương trình không gỡ được lời phản đối; chính người đó đồng ý lại, hay nhân
  sự ghi / gỡ. Lần rút đã xong từ trước lúc xin thì không chặn: rút là một câu trả lời, câu trả lời sau thay được nó.
  Vì thế bấm link rút khi chưa từng trả lời ghi một lần từ chối; đã rút rồi thì chỉ làm mới `refused_at`.
  Căn cứ: Luật 91/2025/QH15 Điều 9 khoản 1, 2 (đồng ý là của chính chủ thể, tự nguyện, biết rõ), Điều 10 (rút đồng ý); NĐ 356/2025
  Điều 6 khoản 1–2 (kiểm chứng được ai đồng ý) — nguồn ở mục căn cứ.
  Khi xét một lượt duyệt, "sau lúc xin" so giờ do các máy chủ khác nhau ghi, nên có biên 5 phút nghiêng về lời từ chối (`consent::CLOCK_SKEW`; do AI chọn,
  26/12/2026). Vì: lúc xin nằm ở bảng của kernel, lời từ chối ở bảng của module, không có số thứ tự chung để so; ghi đè ý chí của người ta
  thì không gỡ được, còn agent xin lại sau vài phút là được.
  Giới hạn: máy lệch quá 5 phút thì vẫn có thể hiểu ngược; đóng `completed` một yêu cầu rút vẫn cần duyệt như mọi lần agent đóng yêu cầu (ghi rút thẳng vào sổ thì không);
  người dùng credential của mình qua MCP không ghi đồng ý bằng tool được, phải qua REST; module khác ghi qua
  `SubjectConsents` thì tự khai `approval` ở endpoint của nó (kernel không biết ai gọi).
- **Khoá hay xoá tài khoản xếp hàng với câu trả lời đồng ý** (do AI chọn, 26/12/2026): vô hiệu khi tài khoản bị khoá, dọn khi tài khoản bị
  xoá, xoá chủ thể, đổi người đại diện, đóng yêu cầu rút, và mọi lần ghi câu trả lời đều giữ `consent::answer_key` trước mọi khoá dòng. Chính người dùng, nhân sự (câu trả lời, yêu cầu, ngày sinh, người đại diện) và link rút ghi thì xếp job
  `privacy.settle_account` trong chính transaction ghi: job hỏi lại tài khoản, không còn thì dọn thứ vừa ghi. Là job, không phải một bước sau
  commit: tiến trình chết hay module tài khoản lỗi thì job chạy lại, còn người gọi không nhận lỗi cho việc đã ghi. Không hỏi trong
  transaction ghi: giữ một kết nối mà chờ kết nối nữa thì lúc tải nặng cùng kẹt. Tài khoản đã xoá từ trước thì nhân sự nhận
  `404 privacy.subject_not_found` ở mọi đường ghi. Module khác ghi thay thì không hỏi: nó có thể ghi trước khi tài khoản được tạo xong.

- **Chỉ dọn người ĐÃ XOÁ tài khoản, có bằng chứng** (`unstable::accounts::AccountPresence`, `auth` cài, `privacy` hỏi; do AI chọn, 28/12/2026). Một ID có ba
  trạng thái: còn tài khoản; đã xoá (dòng `auth_deleted_account`, chỉ ID, ghi cùng transaction xoá); không biết. Không tìm thấy tài khoản là "không
  biết", không phải "đã xoá": khách của nó bị xoá hẳn, nó ở lại phía bên kia một lượt tách, database khôi phục từ bản cũ, ID do nhân viên gõ.
  Lần xoá là yêu cầu gửi tới MỘT khách nên chỉ tính (`modules/auth/src/deleted_accounts.rs`): ở khách đó, cho dữ liệu nó giữ lúc ấy (một lượt gộp vào
  sau thì hết tính); ở khách tách ra SAU lần xoá (dấu được chép); và với tài khoản nhân sự, ở khách họ vào làm được (khách con, sandbox, mọi
  khách với nhân sự nền tảng), trừ khi dữ liệu hai khách từng ở chung một chỗ (khách này tách từ khách kia, hay cả hai có phần của một khách thứ
  ba, vd. khách cũ tách ra khách này rồi gộp vào khách nhà bây giờ) và tài khoản có từ trước lượt đó: hỏi sổ `kernel_relocations`
  (`TenantDirectory::tenant_sources`, `TenantSources::shared_with`). Lượt gộp làm lần xoá cũ hết tính ở khách nhận: bỏ mọi dấu ở khách nhận trong transaction chép
  (`after_merge`), và so giờ với sổ (`last_merge`) cho lúc `auth` tắt khi gộp. Khách nhận còn tự giữ một dòng cho mỗi khách đã gộp vào (`auth_merge_received`, đi theo dữ liệu qua
  mọi lượt tách / gộp sau): database chính khôi phục từ bản cũ hơn thì sổ không có khách đó trong các nguồn, và không biết dữ liệu từng ở đâu nên coi như hai bên từng
  chung dữ liệu. So từng khách, không so giờ của lượt gần nhất: lượt gộp sau sẽ che mất lượt mà sổ thiếu.
  **Dấu đọc ở khách nhà** (khách cha các cấp, khách gốc của sandbox, nền tảng) chỉ tính khi, từ lần xoá đó tới nay, khách này và mọi khách nhà của nó không tách, không gộp
  (`last_relocation`, lúc dữ liệu tới nơi chứ không phải lúc đóng băng; thêm 5 phút cho lệch giờ giữa hai máy): ai vào được khách nào và dữ liệu nằm ở đâu chỉ đổi bằng
  lượt tách / gộp, nên khi đó cây lúc xoá đúng là cây bây giờ. Không suy xem lượt nào thật sự liên quan: từng làm vậy, và mỗi hình cây mới lại là một đường xoá nhầm.
  Đổi lại, sau một lượt tách / gộp ở khách cha, thứ ghi muộn ở khách con của người đã nghỉ trước lượt đó ở lại tới khi có người xin.
  Khách nhà đã xoá hẳn thì hỏi sổ khách (`TenantDirectory::erased_tenants`), không mở: database của nó có thể không còn.
  **Chỉ lần bỏ tài khoản CUỐI CÙNG mới tính.** Sau lượt tách một người có thể có tài khoản ở hai khách; bỏ một cái rồi họ vẫn làm tiếp được (kể cả ở chính khách
  ấy, bằng cái kia), và cái kia có thể mất vì khách của nó bị xoá hẳn. Khách chưa từng tách / gộp (hay tài khoản tạo sau lượt đó), theo một sổ không thiếu lượt gộp nào khách đó nhớ, thì ghi `last_account` ngay;
  còn lại hỏi mọi khách ngay SAU khi xoá (hỏi sau thì hai khách cùng xoá một lúc vẫn ra đúng). Không hỏi được hết lúc đó (có khách đang dời, database không
  mở được) thì giữ, không hỏi lại: về sau không thấy tài khoản kia thì không biết họ đã bỏ nó hay nó mất cùng khách. Lần bỏ chưa phải cái cuối không bao giờ
  tính, dù về sau họ bỏ nốt cái kia: từng cho tính khi suy ra được họ không còn đường vào, và khách nhà đang xoá hẳn dở dang hay sổ khách đọc trễ là
  suy sai. Đổi lại, dòng ghi muộn ở khách của lần bỏ trước ở lại tới khi có người xin. Có nhiều dấu thì dấu muộn nhất, trong các nơi mà một tài khoản vào
  được khách này (chính nó, khách cha, khách gốc của sandbox, nền tảng), quyết. Cây khách đọc bản vừa commit (`tenant_ancestors`).
  Người có dấu mà lại thấy còn tài khoản (database của khách giữ nó khôi phục từ bản cũ) thì đúng dấu vừa đọc bị huỷ ngay lần hỏi đó (`disprove`; lần xoá mới đang chạy có dấu khác, không bị đụng): để lại thì khách ấy bị xoá hẳn về sau sẽ kéo theo
  dữ liệu họ làm từ lúc trở lại.
  Không sửa dấu ở khách khác lúc xoá hẳn một khách: phải ghi vào mọi database đúng lúc đó, sót một cái là xoá nhầm.
  **Quét trước khi tách / gộp** (`RelocationCheck::before_freeze`, `privacy` cài): sau lượt đó dấu không còn tính cho dữ liệu đã đi hay vừa tới, nên thứ đang
  chờ lượt đêm phải dọn trước, khi khách còn phục vụ; không quét được, hay khách của lượt đang bị tạm ngưng, thì lượt ở lại `planned`, job của nó hoãn 5 phút một lần tới
  khi được (không tính là hỏng; lượt chạy bằng lệnh không có job, chạy tiếp bằng `--resume`), nhiều nhất 24 giờ từ lúc lập rồi `failed`: chờ mãi thì khách không lập được lượt khác,
  và lượt tự chạy vào lúc không ai còn nhớ tới nó. Trước khi đóng băng, lượt kiểm lại mọi điều đã kiểm lúc lập (khách vẫn phục vụ nên nhánh, slug, placement đều có thể đã
  đổi): điều không tự qua được thì `failed` ngay, không khách nào bị giữ. Lượt mới lập không chặn xoá hẳn một khách đã tạm ngưng: nó không đóng băng được khách đó. Vì vậy lượt mới ở `planned` không tính là đang dời dữ liệu. Lần quét quá 5 phút mà khách chưa đóng băng thì quét lại.
  Còn hở: người xoá tài khoản ở khách cha trong lúc giữa lần quét đó và lúc đóng băng (nhiều nhất 5 phút). `privacy` tắt lúc đó thì không có bước này.
  Xin xoá ở khách không giữ tài khoản (`forget_on_request`) chỉ để lại dấu khi người đó không còn tài khoản ở đâu: còn thì mai kia họ trở lại, và
  dấu cũ sẽ xoá dữ liệu mới. Dấu đó ở cột riêng (`erasure_requested_at`) và chỉ nói về khách được xin, không thành bằng chứng cho khách khác. Module không
  nêu được danh sách lúc nhân sự ghi yêu cầu thì trả 503, không trả 404.
  Vì: xoá nhầm không gỡ được, sót thì còn đường xoá theo yêu cầu. Không suy từ `auth_events`: event bị dọn sau 7 ngày, không nói tài khoản là nhân sự
  hay người dùng cuối. Không ghi sổ "ai từng vào khách nào": thêm một lần ghi ở đường nóng.
  Có bằng chứng rồi mới tìm tài khoản ở MỌI database có khách đang sống (`TenantDirectory::tenant_homes`): còn ở đâu là còn. Database không mở được là
  lỗi; có lượt dời, tách, gộp chạy trong lúc hỏi thì `503 kernel.tenants_moving` (dòng có thể sang database đã hỏi xong), job hoãn lại; không xét chế độ
  một / nhiều khách; không dùng `every_database` (chỉ gồm database máy này chạy job). Chỉ dòng của khách
  đang đặt ở đúng database đó mới tính (bản sao `keep_source` thì không), và placement không có khách nào không bị hỏi. `belongs`: có tài khoản ở khách, hay đang có quyền vào.
  Lượt dời đã bỏ cuộc (`gave_up`) không chặn: không ai chạy nó nên không dòng nào đang di chuyển, và sổ khách nói nơi nào giữ bản đủ; tách /
  gộp dở dang thì vẫn chặn. Việc xoá khoá gốc (`secret/retire.rs`) thì vẫn tính lượt bỏ cuộc: bản dở còn giá trị niêm phong bằng khoá cũ.
  Giới hạn: tài khoản xoá trước khi có bảng này, hay xoá lúc chưa hỏi được mọi khách, là "không biết"; nhân sự khách cha làm ở khách từng chung dữ liệu với nó thì không tự dọn (trừ tài khoản tạo
  sau lượt tách hơn 24 giờ); người có hai tài khoản thì dòng ghi muộn ở khách của lần bỏ trước ở lại tới khi xin xoá; khách giữ dấu bị xoá hẳn thì dấu mất theo.
- **Khách mới tách là bên kiểm soát riêng; yêu cầu xoá ở khách cũ không lan sang** (do AI chọn, 28/12/2026). Không xoá ngầm, cũng không báo khách mới
  biết ai đã xoá tài khoản ở khách cũ. Người đó xin khách mới, hay khách cũ chuyển yêu cầu theo thoả thuận, thì nhân sự khách mới xoá: `POST
  /privacy/subjects/{id}/erase` nhận cả người dùng không có tài khoản lẫn đường vào ở khách này (`AccountPresence::forget_on_request`), và ghi thay được cho
  người mà bất kỳ module nào của khách giữ dữ liệu.
  Vì: luật giao nghĩa vụ cho bên NHẬN yêu cầu, không điều nào buộc bên chuyển giao báo tiếp cho bên nhận khi chia, tách; tự báo là cung cấp thêm dữ liệu
  cá nhân (ai đã rời khách cũ) mà không có căn cứ.
  Căn cứ (do AI rà 28/12/2026; Luật đọc bản Công báo số 971+972, NĐ 356 đọc ảnh bản ký số trang 4–8, URL ở mục "Căn cứ của module"): Luật
  91/2025/QH15 (hiệu lực 01/01/2026) Điều 2 khoản 7, 9 (bên kiểm soát là bên quyết định mục đích, phương tiện), khoản 10 (bên thứ ba là bên ngoài bên kiểm
  soát tham gia xử lý), Điều 4 khoản 5 (thực hiện khi NHẬN ĐƯỢC yêu cầu), Điều 14 khoản 3 (bên kiểm soát xoá, hay yêu cầu bên xử lý, bên thứ ba của
  mình xoá), khoản 1 điểm a và khoản 2 (xoá theo yêu cầu, trừ trường hợp Điều 19), Điều 17 khoản 1 điểm c (chuyển giao để tiếp tục xử lý khi chia, tách, sáp nhập);
  NĐ 356/2025/NĐ-CP (hiệu lực 01/01/2026) Điều 5 khoản 4 (thời hạn thực hiện yêu cầu xoá), Điều 7 khoản 1 điểm e (thoả thuận chuyển giao phải nêu trách
  nhiệm thực hiện các quyền của chủ thể). NĐ 392/2026/NĐ-CP không sửa Điều 5, 7; tìm văn bản mới hơn tới 27/12/2026 không thấy.
  Giới hạn: không văn bản nào nói riêng "yêu cầu xoá sau khi tách" — suy từ các điều trên; thoả thuận chuyển giao là việc của hai bên, core không giữ.
- **Người đã xoá tài khoản thì MỌI module của khách dọn** (`AccountPresence::forget_gone`; do AI chọn, 26/12/2026): module tài khoản ghi đúng event
  `auth.user_deleted` ở khách giữ dữ liệu, không thêm hợp đồng xoá thứ hai cho module. Tìm người qua mọi module (`PersonalData::people`, mục "Lần quét" dưới).
  Không phát event ở mọi khách con khi xoá một tài khoản khách cha: phần lớn chưa từng vào, khách con sẽ biết
  ID nhân sự của khách cha.
- **Yêu cầu xoá, hạn chế, phản đối chỉ đóng khi mọi module đã nhận xong event xoá** (`finishing.rs`, `unstable::event::finished_everywhere`): đóng sớm là
  ghi "đã xoá" hay cho xử lý tiếp trong khi dữ liệu còn. "Xong" hỏi theo sổ giao event, không theo bản xuất rỗng: có thứ module phải giữ (audit
  log), nên phần còn lại chỉ được đếm (từ bản vừa commit, không từ bản sao trễ) và ghi vào bằng chứng. Còn phần giữ lại thì hạn chế ở lại hiệu lực (`completed`), không phát `processing_resumed`.
  Các job của việc này không bị gói của khách giữ lại (`JobRegistration::allowed_outside_plan`), như chính event xoá: danh sách loại job
  được phép nằm ở `xtask/src/outside_plan.rs` (luật `outside-plan`, đóng). Mỗi người một job đóng; lượt quét chỉ xếp lại
  job đang thiếu, trước khi tìm người.
- **Đồng ý của chính chủ kiểm lại phiên trong transaction ghi** (`AccountPresence::still_signed_in`), sau khi giữ `consent::answer_key` — khoá mà lần khoá
  tài khoản cũng giữ tới lúc commit. Trong transaction đó vì hỏi bằng kết nối khác thì tải nặng cùng kẹt. Người vào từ khách khác không kiểm được: phiên
  của họ ở database khác.
- **Lần quét `privacy.forget_gone`** mỗi khách một lần mỗi ngày tìm người đã xoá tài khoản mà khách còn giữ dữ liệu: event `auth.user_deleted` chỉ tới khách có tài
  khoản. Một cơ chế cho cả người vào từ khách khác lẫn dòng module ghi muộn. Sổ đồng ý chỉ đọc dòng còn kèm giấy tờ chưa có hạn giữ, qua index một phần (`m0020`), không quét cả sổ mỗi đêm.
  - **Ai còn dữ liệu ở đây: mỗi module tự nêu** (`PersonalData::people`, hàm có mặc định "không ai"; do AI chọn, 27/12/2026), theo trang
    ID; kernel gộp trang của mọi module (`PeoplePage::merge`) nên mỗi người bị hỏi một lần mỗi đêm. Module chỉ nêu tài khoản, và chỉ khi còn thứ
    mà bên nghe event xoá của chính nó sẽ xoá: nêu người đã dọn xong thì mỗi đêm một event thừa. `audit` không nêu ai: dòng "ai làm gì" phải giữ theo
    hạn luật định, phần còn lại được dọn khi module khác tìm ra người đó. ID do người dùng gõ vào mà không ai kiểm là tài khoản (người nhận chia
    sẻ, ID nằm trong khoá bản ghi hay nội dung lệnh) thì không nêu: có thể là tài khoản của người lạ, mà mọi thứ giữ dưới ID được nêu bị xoá theo tài khoản đó.
  - Mỗi bảng đọc một lần cho cả lượt (`PeoplePage` nhớ phần đã đọc trước), và mỗi job chỉ đi 200 trang rồi xếp job kế: khách rất lớn không bao giờ
    chạm trần thời gian rồi làm lại từ đầu.
  - Người còn event xoá mà một module chưa xử lý xong thì không ghi thêm event (`unstable::event::unfinished_about`); module không nêu được
    danh sách (trả lỗi hay panic) thì bỏ qua nó, dọn người của module khác, rồi job báo hỏng để chạy lại; số đo `kernel_people_failures_total` nêu
    tên module, cảnh báo `AutoxidePersonalDataSweepIncomplete`.
- **Nhân sự ghi thay người không có tài khoản ở khách này**: được khi người đó đang có quyền vào, hay khi một module của khách đang giữ dữ liệu của họ
  (`PersonalData::people`) — hết quyền vào, hay sang cùng một lượt tách, không làm mất quyền yêu cầu về dữ liệu của mình.
- **Hỏi đồng ý theo lô** (`Consents::has_consent_many`): cùng quy tắc, bốn câu mỗi 1000 người; hàm mặc định của trait
  hỏi từng người (bản giả của module khác trong test không phải sửa).
- **Người thành niên có người đại diện theo pháp luật**: nhân sự (`privacy.consents.record`) ghi căn cứ
  (`privacy_subject.representative_basis`, 1–500 ký tự, vd. số quyết định của Toà án; `PUT /privacy/subjects/{id}/
  representative`, tool `set_subject_representative`), gỡ bằng `null`. Có căn cứ thì `requires = guardian` như trẻ dưới
  tuổi tự đồng ý (chỉ đồng ý của người đại diện tính; yêu cầu phải nêu `guardian`, trừ loại chỉ làm dừng xử lý); gỡ thì
  ngược lại. Mỗi lần đổi cờ (đặt, gỡ, đổi căn cứ) vô hiệu mọi câu trả lời đang giữ như khi tài khoản bị chiếm (dòng
  sổ rút kênh `voided`, event `privacy.consent_recorded`): chúng đưa ra dưới tình trạng cũ, không được tự có hiệu lực
  lại. Không chia mất / hạn chế năng lực: cả hai đều qua
  người đại diện, hướng an toàn cho chủ thể. Căn cứ ghi vào bản xuất dữ liệu của người dùng.
  Vì: tình trạng do Toà án tuyên, không suy được từ tuổi; một cờ kèm căn cứ là đơn giản nhất mà đủ chứng cứ.
  Căn cứ (do AI rà 16/12/2026, như mục trẻ em): Luật 91/2025/QH15 Điều 24 khoản 2, 3; Bộ luật Dân sự 2015 Điều 22–24,
  136 (văn bản hợp nhất trên vbpl.vn).
  Giới hạn: người hạn chế năng lực hành vi theo BLDS Điều 24 vẫn tự làm giao dịch nhỏ hằng ngày — module không phân
  biệt; người đại diện tự xưng ở đường link không được máy xác minh (như với trẻ em); cờ không có lịch sử — yêu cầu
  ghi lùi ngày nhận áp cờ hiện tại; cùng `privacy.consents.record` đặt cờ và ghi đồng ý thay (như ghi ngày sinh).
- **Thông báo đọc được không cần đăng nhập**: `GET /privacy/notices/{key}` công khai (khách của request) chỉ trả
  `purpose`, `version`, `text`, `sensitive`, `legal_basis`; mục đích tắt, không có, hay thông báo chưa đồng ý được (khách đã gộp
  đăng, khoá đổi sau khi đăng) cùng `404 privacy.purpose_not_found`; module khác
  đọc qua `SubjectConsents::current_notice`. Danh sách mục đích / lịch sử thông báo vẫn đòi đăng nhập.
  Căn cứ (do AI rà 17/12/2026, bản Công báo số 971+972): Luật 91/2025/QH15 Điều 9 khoản 2 (đồng ý chỉ có hiệu lực khi
  chủ thể biết rõ loại dữ liệu, mục đích, bên kiểm soát, quyền) và Điều 4 khoản 1 điểm a (quyền được biết) — người
  không có tài khoản phải đọc được điều họ đồng ý.
- **Đồng ý chỉ tính khi còn hiệu lực.** `has_consent`, `effective` (REST / MCP) cùng một quy tắc (`consent::counts`):
  câu trả lời gần nhất là đồng ý, mục đích bật, thông báo do chính khách đăng, phiên bản đã đồng ý ≥
  `consent_from_version`. Thông báo mới mặc định đòi xin lại (`reconsent`); `false` chỉ cho sửa câu chữ, bị chặn khi
  thêm loại dữ liệu, thêm dữ liệu nhạy cảm hay đổi bên kiểm soát. Đổi khoá mục đích cũng chấm dứt mọi đồng ý (module
  khác hỏi theo khoá). Dữ liệu có trước (migration `m0002_notice_reconsent`): mọi bản sau bản 1 tính là đổi trọng yếu,
  vì không biết bản nào chỉ sửa câu chữ — chặt hơn là an toàn. Tên, mô tả mục đích là nhãn; điều được đồng ý là chữ
  thông báo (đổi mục đích thì đăng bản mới).
  Căn cứ (do AI rà 11/12/2026; đã đọc bản Công báo số 971+972 ngày 24/7/2025 của Luật 91/2025/QH15, hiệu lực
  01/01/2026; NĐ 356/2025 Điều 6 đọc lại ở bản ký số gốc 11/12/2026, như mục trên): Luật 91/2025 Điều 9
  khoản 2 (đồng ý chỉ có hiệu lực khi tự nguyện và biết rõ loại dữ liệu, mục đích; bên kiểm soát; quyền, nghĩa vụ của
  chủ thể), khoản 4 điểm a, c (theo từng mục đích; hiệu lực tới khi chủ thể thay đổi hay theo luật), Điều 3 khoản 2
  (xử lý đúng phạm vi, mục đích cụ thể); NĐ 356 Điều 6 khoản 1 (kiểm chứng được thời điểm và nội dung đồng ý), khoản 4.
  Điều 39 khoản 1 (đồng ý theo NĐ 13/2023 trước 01/01/2026 không phải xin lại) chỉ cho đồng ý trước luật, không cho
  thông báo đổi sau đó.
  Giới hạn: không văn bản nào nêu riêng "xin lại đồng ý" — suy từ Điều 9 khoản 2. Nội dung chữ trọng yếu hay không do
  khách tự đánh giá khi đặt `reconsent: false`; máy chỉ chặn phần thấy được. Khoá đã đổi ở bản 0.0.1 (trước migration)
  không còn dấu vết: đồng ý cho bản thông báo đang dùng dưới khoá cũ vẫn tính.
- **Thời hạn là dữ liệu có ngày hiệu lực** (`modules/privacy/rules/vn.json`). Chỗ văn bản vênh, luôn chọn hạn chặt hơn:
  "cung cấp" có bên thứ ba giữ 10 ngày (khoản 3 chỉ cho thêm hạn khi cần bên thứ ba CHỈNH SỬA; khoản 4 nêu 30 ngày cho
  "cung cấp, xóa, hạn chế" qua bên thứ ba); "hạn chế" có bên thứ ba 20 ngày theo khoản 2 (thay vì 30 của khoản 4); "xem"
  có bên thứ ba giữ 10 ngày.
  Trường mới (`legal_bases`, `update_months` / `update_days`, `reminders.dossier_hours_before`) thêm vào cả hai phiên
  bản vì luật đã có từ 01/01/2026; không đổi hạn nào đã tính.
  Giới hạn: ngày làm việc chỉ bỏ thứ Bảy / Chủ nhật, không biết ngày lễ — hạn tính ra không bao giờ muộn hơn hạn thật.
  Mức phạt và mẫu biểu không có trong module (khách tự dùng Mẫu số 08).
- **Yêu cầu dùng đường có sẵn**: "xem" / "cung cấp" bằng `PersonalDataExport`, "xoá" bằng xoá tài khoản (`privacy` nghe
  `auth.user_deleted`); sổ đồng ý giữ làm bằng chứng (mục dưới). `privacy` không phụ thuộc `auth`.
- **Bằng chứng đồng ý sau khi xoá người** (24/12/2026, do AI chọn; tài khoản và chủ thể không tài khoản như nhau): dòng sổ
  (mục đích, bản thông báo, kênh, bên trả lời, lúc nào) ở lại dưới ID trần. Tên cha mẹ / người giám hộ và `evidence` thì: lần
  RÚT bỏ ngay (không chứng minh việc đã đồng ý); lần ĐỒNG Ý giữ 3 năm từ lúc xoá (`proof_until`), rồi job `privacy.remind` bỏ.
  Hạn là dữ liệu có ngày hiệu lực (`consents` trong `rules/vn.json`); hạn lưu khai ở `privacy.consent_proof`.
  Vì: không có tên người đồng ý thay và cách nhận ra họ thì không chứng minh được sự đồng ý cho trẻ em; giữ mãi thì vượt mục đích.
  Căn cứ (do AI rà 24/12/2026): Luật 91/2025/QH15 (hiệu lực 01/01/2026; đọc bản Công báo số 971+972) Điều 4 khoản 1 điểm
  d và Điều 14 khoản 1 (quyền xoá), Điều 4 khoản 3 điểm b và Điều 14 khoản 2 (không cản nghĩa vụ của bên kiểm soát),
  Điều 3 khoản 3 (lưu trong thời gian phù hợp mục đích), Điều 14 khoản 5 (không xoá được phần nào thì báo chủ thể);
  NĐ 356/2025/NĐ-CP (hiệu lực 01/01/2026; đọc bản ký số, trang 6) Điều 6 khoản 2 (lưu trữ sự đồng ý, bên kiểm soát chứng minh
  khi có tranh chấp). Không văn bản nào nêu số năm: lấy thời hiệu khởi kiện 03 năm của Bộ luật Dân sự 2015 (91/2015/QH13)
  Điều 429, Điều 588 — xác nhận qua kết quả tìm trên trang Bộ Tư pháp, chưa mở được nguyên văn (vbpl.vn từ chối máy rà).
  Giới hạn: người đã xoá trước khi nâng cấp tính 3 năm từ lúc nâng cấp; tài khoản xoá trước đó mà chưa từng gửi yêu cầu thì
  module không biết đã xoá, nên bằng chứng của họ không có hạn. Ghi thêm cho tài khoản đã xoá:
  nhân sự bị 404 (hỏi loại `auth.user` ở sổ đối tượng của kernel); module khác ghi thì không hỏi (bản sao đọc trễ sẽ chặn nhầm
  tài khoản vừa tạo), và một lần ghi đúng lúc tài khoản đang bị xoá có thể lọt: phần kèm của các dòng đó không có hạn. Dấu
  "đã xoá" không tự chặn ai: tách rồi gộp khách thì người có dấu có thể còn tài khoản, nên luôn hỏi cả hai. Báo cho người đó phần còn giữ là việc của khách
  (câu mẫu ở `docs/PRIVACY.md`). Vụ kiện đang chạy lúc hết 3 năm: khách tự xuất bằng chứng trước.
- **Bản xuất dữ liệu cá nhân bỏ phần nói về người khác và nêu tên phần bỏ ở `left_out`**: bằng chứng của lần cha mẹ / người giám hộ
  trả lời thay (tả giấy tờ của họ), địa chỉ nhận tin khi người khác gửi thay hay chưa ai xác nhận, lý do nhân sự xác nhận
  thay địa chỉ. Tên người gửi thay / đồng ý thay thì có: chủ thể cần biết ai đã quyết thay mình. ID nhân sự (người xử lý, người
  ghi, người gỡ, người xác nhận xoá) không đưa ra ở bản xuất và mọi đường chủ thể tự đọc.
- **Hạn chế / phản đối có hiệu lực từ lúc GHI yêu cầu**, không chờ đóng: `has_consent` trả `false`, `is_restricted` trả
  `true` cho mục đích nêu (không nêu: mọi mục đích); event `privacy.processing_restricted`. Chặt hơn hạn thực hiện 15
  ngày của NĐ 356 Điều 5: trong lúc nhân sự xử lý, việc xử lý người đó đã phản đối không tiếp tục. Từ chối hay huỷ (tài
  khoản bị xoá) thì gỡ, event `privacy.processing_resumed`; hoàn tất thì giữ tới khi nhân sự gỡ (`POST
  /privacy/requests/{id}/lift`, cần `privacy.requests.manage` ở nút gốc: trạng thái `lifted`, ghi `lifted_at` / `lifted_by` /
  `lift_reason`, event `processing_resumed`; gọi lại an toàn). Cột `subject_deleted_at` chặn gỡ yêu cầu của người đã xoá tài
  khoản (409 `privacy.request_subject_deleted`): dữ liệu tự do của họ đã dọn, không còn xử lý để tiếp tục. **Ý chí mới nhất thắng**: ĐỒNG Ý lại một
  mục đích sau yêu cầu thì gỡ cho mục đích ấy; rút đồng ý không gỡ gì. "Sau" là thứ tự ghi vào database (do AI chọn, 26/12/2026):
  lần đồng ý và yêu cầu dừng của một người xếp hàng ở một khoá (`consent::answer_key`), bên ghi sau lấy mốc không sớm hơn bên kia, nên
  không phụ thuộc đồng hồ của máy ghi. Mốc dời như vậy chỉ để xếp thứ tự: lúc ghi thật ở sổ đồng ý (`recorded_at`), và chỗ cần giờ
  thật (vô hiệu đồng ý khi tài khoản bị khoá) đọc ở sổ. Mốc của yêu cầu là thời gian trong ID UUIDv7, so ở đơn vị mili giây, cùng mili giây thì tính là
  còn hạn chế; không so `received_at` (nhân
  sự được ghi lùi ngày nhận, so bằng nó thì event báo dừng mà `has_consent` vẫn `true`). Suy từ `privacy_request`,
  không bảng riêng. Yêu cầu `restrict` / `object` đã hoàn tất trước khi nâng cấp cũng chặn tới khi người đó đồng ý lại.
  Căn cứ (do AI rà 12/12/2026; đối chiếu các điều đã đọc ở mục "Căn cứ của module", bản Công báo / bản ký số gốc đọc
  11/12/2026): Luật 91/2025 Điều 4 khoản 1 (quyền hạn chế, phản đối xử lý), Điều 10 (rút đồng ý, hạn chế xử lý; không
  áp cho xử lý trước đó); NĐ 356 Điều 5 khoản 2–3 (phản hồi 02 ngày làm việc, thực hiện 15 ngày cho rút đồng ý / hạn
  chế / phản đối); Điều 9 khoản 4 điểm c (đồng ý có hiệu lực tới khi chủ thể thay đổi — nên lần nói sau cùng của họ là
  ý chí đang có hiệu lực).
- **Đóng yêu cầu xoá kèm bằng chứng** (cột `evidence`, trong event `privacy.request_updated` và bản xuất của chủ thể):
  xoá tài khoản đóng → ID event `auth.user_deleted` (audit log giữ event), lúc kiểm và phần các module còn giữ; nhân sự đóng `completed` → người xác nhận,
  lúc kiểm, và số mục bản xuất của người đó còn giữ ở từng module (trừ `privacy`: sổ đồng ý và yêu cầu là bằng chứng
  phải giữ). Không chặn khi còn dữ liệu: người đó có thể chỉ xin xoá một phần; phần còn lại được ghi rõ.
  Căn cứ (do AI rà 12/12/2026; như mục trên): Luật 91/2025 Điều 4 khoản 1 (quyền xoá), khoản 5 (thực hiện trong thời
  hạn). Giới hạn: không điều nào nêu riêng hình thức bằng chứng — ghi để bên kiểm soát trả lời được khi bị hỏi đã xoá
  gì, lúc nào.
- **Bản xuất dữ liệu cá nhân luôn đủ**, không cắt ở một trần: module đọc theo lô keyset (1000 dòng) tới hết, vì hợp
  đồng `PersonalData::export` trả một giá trị JSON (không có luồng). `notifications` (hộp thư, nhật ký gửi), `audit`
  (`actions`: việc người đó làm, không trước / sau vì đó là dữ liệu bản ghi có thể của người khác; `about_you`: thay đổi
  về tài khoản của họ, có trước / sau), `mail` (dòng sổ dội của địa chỉ hiện tại, nhật ký thư theo `recipient_hash`
  từ lúc tạo tài khoản — không tiêu đề, không nội dung). Audit và mail xuất cả khi module đang tắt (chế độ nghỉ).
  Căn cứ (do AI rà 12/12/2026; như mục trên): Luật 91/2025 Điều 4 khoản 1 (quyền được biết, xem, nhận dữ liệu của mình).
  Giới hạn của `mail`: địa chỉ cũ (trước khi người đó đổi email) không tra được; tài khoản đã có đổi sang một địa chỉ
  người khác từng dùng thì thư của chủ cũ sau ngày tạo tài khoản vẫn lẫn vào (`autoxide_auth::api` không cho biết từ
  lúc nào địa chỉ thuộc tài khoản); xoá dữ liệu mail khi tài khoản bị xoá chưa làm (event chỉ mang ID, tới sau khi địa
  chỉ đã mất) — dữ liệu tự hết hạn theo thời hạn lưu của mail.
- **Audit không xoá dòng khi tài khoản bị xoá** (giữ chuỗi băm): bộ ghi bỏ trước / sau / chi tiết của dòng về tài khoản
  đó; dòng người đó là người làm chỉ giữ ID và hết hạn theo thời hạn lưu (ít nhất 12 tháng). Mỗi lần xuất audit log ghi
  event `audit.log_exported` (ai, bộ lọc, định dạng, số dòng) — đọc nhật ký xử lý cũng để lại dấu vết.
  Vì sao: xoá dòng giữa chuỗi làm hỏng kiểm chuỗi chống sửa lén; phần dữ liệu của người đó đã bỏ, phần còn lại chỉ là
  ID. Không có điều luật riêng cho nhật ký audit trong các văn bản đã đọc — quyết định kỹ thuật, có thể đổi nếu có
  hướng dẫn mới.
- **Index một phần cho sổ dội của `mail`** (`suppressed_at IS NULL` / `IS NOT NULL`, migration `m0003`): lọc
  `?suppressed=` đi theo index, chạy được cả SQLite và Postgres (cả hai có index một phần).
- **Sổ sự cố luôn có hạn báo cơ quan**: Điều 23 khoản 3 bắt báo khi phát hiện vi phạm — áp 72 giờ cho mọi sự cố, chặt
  hơn. Ngành tài chính (NĐ 356 Điều 8) là nghiệp vụ, không vào core. Đóng sự cố cần biên bản xác nhận vi phạm
  (`confirmation_reference`, `confirmed_at`; Luật 91 Điều 23 khoản 2 — văn bản không quy định mẫu, nên chỉ ghi số và lúc
  lập; nội dung theo các mục NĐ 356 Điều 28 khoản 1 đã có trong sổ). Sổ sự cố giữ sau khi xoá khách, job nhắc xoá hồ sơ
  đã đóng quá `keep_years_after_closed` (5 năm, tính mỗi năm 366 ngày; hạn lưu `privacy.breaches`): luật chỉ đặt 5 năm
  cho sự cố dữ liệu vị trí / sinh trắc học (NĐ 356 Điều 29 khoản 1 điểm c), áp chung cho mọi sự cố cho đơn giản và đủ
  cho thanh tra (Luật Điều 3 khoản 3: lưu trong thời gian phù hợp mục đích).
- **Báo công khai chưa xong nghĩa vụ báo chủ thể**: sau `method: public` vẫn phải ghi một lần `individual`
  (`privacy_breach.subjects_individually_notified_at`, migration `m0010_breach_individual_notice`); chưa có thì không
  đóng được sự cố (`privacy.breach_notification_pending`). Lần báo đầu (đúng hạn) giữ nguyên; báo từng người trước thì
  không nhận báo công khai sau. Không có hạn cố định cho lần từng người ("ngay khi điều kiện kỹ thuật cho phép") nên
  không nhắc theo hạn, chỉ chặn đóng.
  Căn cứ (do AI rà 16/12/2026; đọc bản ký số gốc, trang 29 — datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf):
  NĐ 356/2025/NĐ-CP Điều 29 khoản 3 điểm a, b — không báo kịp tất cả chủ thể vì lý do kỹ thuật / khẩn cấp thì phải
  thông báo công khai VÀ gửi thông báo cho chủ thể ngay khi điều kiện kỹ thuật cho phép; khớp bản chép.
- **Tách / gộp khách**: bản ghi `privacy` không bao giờ bỏ (gộp thì khách nhận kế tục nghĩa vụ). Mục đích không chép
  sang khách mới, đồng ý không theo khi gộp, vì đồng ý chỉ có hiệu lực với bên kiểm soát người đó biết rõ — Luật
  91/2025 Điều 9 khoản 2 điểm b.
- **Nhắc "sắp tới hạn" không sớm hơn nửa thời hạn** (`service::Due`; do AI chọn, 27/12/2026): mốc trong `vn.json` (48 giờ với yêu cầu) là
  khoảng nhắc dài nhất. Hạn phản hồi hai ngày làm việc có khi chỉ dài đúng 48 giờ (nhận Chủ nhật tới thứ Tư), nhắc theo mốc đó là nhắc ngay lúc vừa
  nhận. Một quy tắc cho mọi loại hạn; việc ghi trễ đã quá nửa hạn thì vẫn nhắc ngay.
- **Lời nhắc nêu mọi hạn có mốc từ lần nhắc đang chờ tới lúc job chạy** (`service::due_since`; do AI chọn, 27/12/2026), mỗi hạn một event. Không đoán
  một hạn: đoán thì job nghỉ lâu làm một hạn quá mà không ai được báo. Khi hạn đổi, chỉ hạn mới hay vừa đổi được nhắc bù (`reminder_after`);
  lời nhắc đang chờ mà mọi hạn nó nói tới vừa dời ra xa thì bỏ.
- **Hồ sơ theo luật là dữ liệu có ngày hiệu lực.** Ba loại (`processing_activities`, `processing_impact`,
  `transfer_impact`) trong `modules/privacy/rules/vn.json` mục `dossiers`: trường, bắt buộc hay không, căn cứ, nguồn điền
  sẵn (mục đích của chính module, `DataProcessorRegistry`, `RetentionCatalog`). Phiên bản không sửa: bản đã lập / đã nộp
  giữ nguyên, cập nhật là lập bản mới; nháp luôn theo bộ quy định đang hiệu lực. Chỉ ghi việc đã nộp, không nộp tự
  động (không gọi mạng ra ngoài). Không nhắc hạn nộp 60 ngày: core không biết ngày bắt đầu xử lý. Hạn CẬP NHẬT bản đã
  nộp thì tính khi core thấy thay đổi (`update_months` / `update_days` trong `vn.json`, `dossier_updates.rs`): khai mục
  đích mới → mốc 6 tháng kế tiếp từ lần nộp đầu; đổi bộ phận / liên lạc bảo vệ dữ liệu trong hồ sơ pháp nhân → 10
  ngày; hạn sớm hơn thắng; job nhắc (`privacy.dossier_deadline`); lập xong bản mới thì thôi. Tổ chức lại / tách gộp
  khách, đổi ngành nghề, đổi bên xử lý: core chưa thấy (kernel không phát event tách / gộp) — nhân sự tự theo dõi.
  Hồ sơ bị xoá cùng khách (không nằm trong `retained_tables`, khác sổ sự cố) là có chủ đích: văn bản không nêu thời hạn
  giữ hồ sơ sau khi thôi xử lý — chỉ đòi "luôn có sẵn để kiểm tra" khi còn xử lý.
  Căn cứ (do AI rà 11/12/2026, đối chiếu từng điều / mẫu trong `vn.json` với ba văn bản gốc ở mục "Căn cứ của module"
  — Luật bản Công báo, NĐ 356 bản ký số kèm Phụ lục, NĐ 392 bản Công báo; vbpl.vn không vào được từ máy rà): Luật
  91/2025 Điều 20 (chuyển xuyên biên giới: nộp trong 60 ngày từ ngày đầu tiên chuyển; khoản 6 miễn cơ quan nhà nước,
  dữ liệu người lao động trên đám mây, chủ thể tự chuyển), 21 (đánh giá tác động xử lý: nộp trong 60 ngày từ ngày đầu
  tiên xử lý), 22 (cập nhật), 38 khoản 2, 3 (doanh nghiệp nhỏ / khởi nghiệp được chọn không làm Điều 21–22 trong 5 năm,
  hộ kinh doanh / siêu nhỏ không làm, trừ dịch vụ xử lý dữ liệu, dữ liệu nhạy cảm, "số lượng lớn chủ thể"); NĐ 356 Điều
  41 (ngưỡng "số lượng lớn" = từ 100.000 chủ thể, tính cộng dồn — trước đây ghi nhầm là của Luật Điều 38, đã sửa), Điều
  17 khoản 3 (miễn thêm cho hồ sơ chuyển), Điều 18–19 (thành phần khoản 2, nội dung báo cáo khoản 3, nộp 60 ngày khoản 4,
  kết quả 15 ngày khoản 5, hoàn thiện 30 ngày khoản 6), Điều 20 (cập nhật 6 tháng từ lần nộp đầu / 10 ngày), Mẫu số
  09, 10 (số mục khớp `basis` từng trường), 01a/01b, 02a/02b, 03a/03b. NĐ 392/2026/NĐ-CP ngày 20/10/2026, hiệu lực
  15/11/2026 (Điều 48): Điều 43 khoản 1–3 và Điều 44 khoản 1–3 sửa khoản 4–6 của Điều 18, 19 (vẫn 60 ngày; hồ sơ xử lý
  nộp qua Cổng dịch vụ công quốc gia, hồ sơ chuyển vẫn trực tuyến / trực tiếp / bưu chính; Công an cấp tỉnh xử lý; 11
  ngày làm việc, đạt / đạt cần bổ sung / không đạt; hoàn thiện 30 ngày), Điều 45 sửa khoản 3 Điều 20 (cập nhật qua Cổng
  dịch vụ công), Điều 49 khoản 3 (hồ sơ đã tiếp nhận trước 15/11/2026 theo NĐ 356); Điều 42 (thêm khoản 2a Điều 17:
  phối hợp Bộ Quốc phòng), Điều 46–47 (giấy chứng nhận dịch vụ xử lý dữ liệu) không chạm hồ sơ của module — nên
  `vn.json` có bản 15/11/2026, cùng thời hạn yêu cầu / sự cố. Bản trước ghi nhầm số khoản của NĐ 392 ("Điều 43 khoản
  6", "khoản 4") — là ghi sai nên sửa tại chỗ cả hai bản, không thêm phiên bản.
  Vênh: Luật Điều 21 khoản 1, 3 chỉ bắt bên kiểm soát / kiểm soát và xử lý nộp, bên xử lý lập theo thoả thuận; NĐ 356
  Điều 19 khoản 1, 4 (cả bản sửa của NĐ 392) bắt cả bên xử lý lập và nộp — giữ theo nghị định (chặt hơn, văn bản hướng
  dẫn có hiệu lực mới nhất).
  Giới hạn: luật không đặt nghĩa vụ chung lập "sổ hoạt động xử lý" (chỉ NĐ 356 Điều 8 khoản 1 cho tài chính, ngân hàng:
  ghi nhật ký; đã đọc bản gốc) — sổ ở đây gom các mục Mẫu số 10 Phần A mục II, không nộp. Không có thời hạn lưu hồ sơ trong văn bản
  ("luôn có sẵn để kiểm tra"). Nghị quyết 22/2026/NQ-CP (phân cấp tạm cho Công an tỉnh) chỉ đọc qua bản chép có chú
  thích; Thông tư hướng dẫn mẫu của Bộ Công an chưa tìm thấy. File đính kèm (hợp đồng, sơ đồ) ghi tên / số, không lưu.
- **Hồ sơ pháp nhân của khách (`privacy_controller`)**: mỗi khách một dòng (tên, mã số, địa chỉ, người đại diện, liên lạc,
  bộ phận phụ trách bảo vệ dữ liệu cá nhân) — đúng các mục "bên kiểm soát" của NĐ 356/2025 Điều 18 khoản 3 điểm a, b và
  Điều 19 khoản 3 điểm a, b (Mẫu 09, 10); không thêm trường của ngành nào. Kernel chưa có chỗ lưu (cài đặt khách chỉ là cặp
  khoá / giá trị khai theo module, không có thông tin pháp nhân), nên module giữ bảng riêng. Dùng lại `privacy.dossiers.read`
  / `privacy.dossiers.manage` thay vì permission mới: dữ liệu này chỉ để lập hồ sơ, người lập hồ sơ nào cũng cần cả hai, thêm
  permission chỉ buộc khách cấp thêm một quyền cho cùng một người. Điền sẵn CHÉP nội dung vào hồ sơ lúc tạo (không tham
  chiếu): bản đã lập / đã nộp giữ nguyên, phiên bản mới chép bản trước. Gộp khách: không chuyển (khách nhận giữ hồ sơ của
  mình; chuyển sẽ đụng chỉ mục duy nhất).
- **Quyền**: mọi `privacy.*` của nhân sự không `scoped`, grant ở nút gốc — dữ liệu này của cả khách. Không gia hạn khi
  đã quá hạn, không ghi lùi lần báo, không bỏ `special_data` khi hạn báo chủ thể đã qua mà chưa báo — chặn đường lách hạn.
- **Khoá tài khoản vì người lạ có thể đã giữ (lý do `locked_out` của `auth.access_revoked`) vô hiệu các đồng ý đang có hiệu lực
  ghi từ trước lúc khoá**: sổ đồng ý thêm dòng rút kênh `voided` (người ghi: hệ thống), không xoá dòng nào; đồng ý ghi sau
  lúc khoá giữ nguyên. Vì: đồng ý chỉ có giá trị khi chính chủ thể đưa ra, biết rõ nội dung (Luật 91/2025/QH15 Điều 9
  khoản 1, 2, đã có ở mục căn cứ); lý do khác (`disabled`, `sessions_revoked`…) không phải dấu hiệu người lạ.
  Làm trong chính transaction khoá tài khoản (`unstable::accounts::AccountLockOut`, `privacy` công bố, `auth` gọi), không qua event: event chỉ
  mang giờ của máy ghi nó, so với giờ của máy khác thì có thể ngược thứ tự ghi. Ngoại lệ này cho luật "việc phụ đi qua event" chỉ dùng khi
  thứ tự so với lần khoá quyết định kết quả. Đồng ý của cha mẹ / người giám hộ không đi qua tài khoản nên giữ.

### Quyền theo trường
- **Che ở service.** Trường dữ liệu cá nhân mang `x-data-class` (`personal`, `sensitive`, `financial`) trong OpenAPI;
  thiếu `<module>.read_personal` (hay `read_financial`) thì SERVICE trả bản che bằng hàm che duy nhất của
  `autoxide_kernel::privacy`, nên REST và MCP như nhau; chính chủ luôn thấy dữ liệu của mình.
- **Không che lặng lẽ**: có quyền mà khách đòi xác nhận lại thì 401 `step_up_required`. Lọc / sắp / tìm theo trường đã
  phân loại đòi cùng quyền, vì thứ tự và kết quả lọc làm lộ giá trị.
- **Đọc `sensitive` không che ghi event** `kernel.sensitive_data_read`; ghi hỏng thì đọc hỏng. Đo 05/12/2026 thêm
  ~0,2–0,5 ms/lần trên cả hai database — giữ.
- **Tên hiển thị của NHÂN SỰ không che** (đồng nghiệp cần tên để làm việc cùng), nên tên hiển thị không bao giờ là
  email. Duyệt thành viên SCIM đòi quyền đọc email vì người duyệt bảo lãnh email.
- **Event mang dữ liệu cá nhân** khai `EventInfo::personal(…)`: bên nhận ngoài module (webhook, audit) đòi thêm quyền
  đó; không bao giờ qua luồng thời gian thực. Bản xuất cho chính chủ không che (cố ý).
- **Căn cứ của quyền theo trường.**
  Căn cứ (do AI rà 17/12/2026; đọc Luật 91/2025/QH15 bản Công báo số 971+972 và NĐ 356/2025/NĐ-CP bản ký số
  datafiles.chinhphu.vn/cpp/files/vbpq/2026/01/356-nd.signed.pdf): NĐ 356 Điều 4 khoản 2 (dữ liệu nhạy cảm: phân quyền
  giới hạn truy cập, quy trình xử lý, biện pháp bảo mật); Luật 91 Điều 3 khoản 4 (biện pháp kỹ thuật bảo vệ), Điều 30
  khoản 3 (phân quyền truy cập), Điều 31 khoản 4 điểm a (sinh trắc học: hạn chế truy cập). Ghi nhật ký mọi lần xử lý
  chỉ bắt buộc với tài chính, ngân hàng, thông tin tín dụng (NĐ 356 Điều 8 khoản 1); event đọc dữ liệu nhạy cảm ở đây
  là chọn chặt hơn.

### Lưu, nơi lưu, bên xử lý
- **Hạn lưu theo module** qua `Manifest::retention()` — mặc định thận trọng, không phải số của luật.
- **Sổ bên xử lý** (`DataProcessors`, nộp lúc chạy vì tài khoản nhà cung cấp và SMTP riêng là cài đặt từng khách).
  `country` = nước của công ty nhận, hay nơi đặt máy chủ khi khác nước; `None` = chưa biết, tính như nước ngoài theo
  cách hiểu chặt NĐ 356 Điều 17 khoản 1. Đã khai: `mail`, `files` (ổ đĩa của máy chủ không phải bên nhận; Amazon S3
  không đặt nước thì tính `US`), `webhooks`. Module cài `SmsSender` / push phải nộp. Dịch vụ của người vận hành (OTLP,
  log, sao lưu) không vào sổ của khách.
- **Xuất / xoá dữ liệu** người dùng tự bấm chạy ngay, không duyệt.

## Vận hành và hiệu năng

### Cấu hình
- **Tên biến**: chuẩn ngành nếu có (`DATABASE_URL`), còn lại tiền tố `AUTOXIDE_` — kể cả khi tên chuẩn có mặc định
  ngược ý (`AUTOXIDE_OTEL_METRICS` thay `OTEL_*_EXPORTER` vốn mặc định bật).
- **Mặc định dùng được** cho mọi biến trừ secret; không đặt gì thì chạy SQLite. Lỗi cấu hình gom báo một lượt, không lộ
  secret, thoát mã 2.
- **Không có biến "chế độ"** kiểu `APP_ENV`: mỗi hành vi một biến. Log và thông báo CLI viết tiếng Anh.
- **Secret đọc được từ file:** biến secret `<TÊN>` có `<TÊN>_FILE` trỏ tới file chứa giá trị (`DATABASE_URL_FILE`,
  `AUTOXIDE_SECRET_KEY_FILE`…), cho Docker / Kubernetes secret; `ConfigReader` là chỗ duy nhất đọc.

### Log, số đo, trace
- **`/metrics` chỉ phục vụ trên `AUTOXIDE_HTTP_METRICS_ADDRESS`** (port riêng), không bao giờ trên port API, vì không có
  xác thực: bật `AUTOXIDE_HTTP_METRICS` mà thiếu địa chỉ thì `serve` và `doctor` từ chối. Nhãn số đo
  không dùng ID khách / tổ chức / người (gate `metric-labels`).
- **TLS: rustls với provider `aws-lc-rs`, một provider duy nhất** (rà 20/12/2026): mọi thư viện TLS bật `aws-lc-rs`;
  `deny.toml` cấm feature `ring` của rustls; `AWS_LC_SYS_USE_SYSTEM=0` (`.cargo/config.toml`) không link AWS-LC hệ thống.
  Vì: provider `ring` của rustls deprecated (không có trao đổi khoá hậu lượng tử); `aws-lc-rs` là mặc định của rustls,
  đặt X25519MLKEM768 đầu; trên các target phát hành dựng bằng `cc`, không cần CMake hay NASM. Crate `ring` vẫn dùng thẳng.
  Giới hạn: không bật FIPS — feature `fips` thêm `aws-lc-fips-sys` (CMake + Go); test `security::tls` khẳng định
  `fips()` là `false`.
- **Trace OTLP qua `http://` hay `https://`**: kiểm chứng chỉ bằng kho của hệ điều hành; client của bộ xuất không theo
  redirect, để header OTLP (thường mang API key) chỉ tới đúng collector.
  Giới hạn: mỗi lần gửi tối đa 10 giây tới khi nhận header phản hồi (mặc định của OpenTelemetry), quá 10 giây từ lần
  gửi đầu thì không retry nữa (một lô ~20 giây); đặt bằng code nên `OTEL_EXPORTER_OTLP_TIMEOUT` không có tác dụng.
  Chưa có test bắt tay TLS thật tới collector (repo không sinh chứng chỉ test, kho của hệ điều hành không thay được
  trong test).
- **Metrics và log qua OTLP** mặc định tắt; metrics qua cầu nối tự viết (không thêm crate), log qua
  `opentelemetry-appender-tracing`.
- **Nhật ký request theo khách** (`kernel_request_log`): không thân / header xác thực / query. Mặc định bỏ lần đọc thành
  công khi database của khách là SQLite (`AUTOXIDE_REQUEST_LOG_READS=auto`), vì trên SQLite mỗi dòng nhật ký xếp hàng
  chung một bên ghi với lệnh ghi thật; lần đọc của người vào qua uỷ quyền, lần cấp hỗ trợ hay "xem như" vẫn ghi (mục
  "Nhật ký request theo đường vào").
- **Phạm vi nhật ký hệ thống (luật):** `kernel_request_log` là nhật ký chẩn đoán API (14 ngày mặc định, tối đa 365), không
  phải "nhật ký hệ thống" theo luật. Thứ luật đòi giữ ≥ 12 tháng là bản ghi đăng nhập / đăng xuất (tài khoản, thời gian,
  IP, cổng nguồn) và nhật ký xử lý thông tin đăng tải: audit giữ phần đó (≥ 12 tháng); cổng nguồn chỉ proxy biết, nên
  `docs/OPERATIONS.md` ("Keeping logs") bảo người vận hành giữ log truy cập của reverse proxy và log stderr ≥ 12 tháng.
  Căn cứ: NĐ 333/2026/NĐ-CP (Công báo số 499 ngày 04/09/2026; hiệu lực 19/08/2026) Điều 16 khoản 6 điểm b, c; Điều 20
  khoản 3. Do AI rà 17/12/2026: đọc toàn văn bản Công báo ký số (congbaocdn.chinhphu.vn, số 499/2026); chưa thấy văn bản
  sửa đổi / thay thế.
- **Định danh tiến trình trong OTLP:** `service.instance.id` là UUIDv7 mới mỗi lần chạy (sinh ở `crates/app`, đưa vào
  `OtlpExport::start`), vì nhiều pod gửi số đo cộng dồn cùng resource sẽ đè nhau. JSON log tự thêm `trace_id` / `span_id`
  khi nằm trong span OpenTelemetry (đọc context OpenTelemetry của thread, không dùng `Span::current()`: trong lúc `tracing`
  gọi lớp ghi log nó trả về rỗng).
- **Số đo tiến trình** (`process_*`, `autoxide_build_info`) tự đọc `/proc/self` trên Linux (không thêm thư viện), làm mới
  mỗi 5 giây; `process_cpu_seconds_total` là gauge (bộ đếm của `metrics` chỉ nhận số nguyên, làm tròn giây thì `rate()`
  nhảy bậc).
- **Dọn bản sao lưu của `upgrade`:** chỉ khi người vận hành đặt `--keep N`; chỉ xoá thư mục `upgrade-…` có `backup.json` trong
  `backups/`, chỉ sau khi mọi database đã nâng, không đi với `--backup-dir`. `compose.yml` mẫu dùng `--keep 3`.
- **`cargo autoxide new`** tải `Cargo.lock` của đúng tag từ GitHub raw (lệnh `curl`, không thêm thư viện HTTP; `--core-path`
  chép lock của bản checkout) rồi chạy `cargo update --workspace`: repo mới bắt đầu từ bộ phiên bản thư viện mà bản phát
  hành đã được test. Không tải lock vào `template.bundle`: mỗi lần đổi lock (Dependabot) sẽ buộc regen. Không tải được
  thì cảnh báo và để cargo tự giải.

### Giám sát
- **Số liệu tồn đọng xuyên khách** (`/kernel/ops/backlog`) chỉ cho nhân sự khách nền tảng, vì gồm mọi khách trên database.
- **Cảnh báo và dashboard** viết tay ở `deploy/`, mỗi cảnh báo có `action`; sổ tay sự cố ở `docs/RUNBOOK.md`.

### Chẩn đoán, tắt máy, nền tảng
- **Lệnh nào cũng làm việc cho cả bản cài** (do AI chọn, 28/12/2026): `AUTOXIDE_WORKER_PLACEMENTS` chỉ chia job và event giữa các máy chủ, chỉ `serve` theo nó
  (`Settings::for_command`). Vì: `doctor` hay `keys rotate-kek` chạy trên máy chỉ nhận vài placement mà bỏ qua im lặng phần còn lại là báo "ổn" cho thứ chưa xem.
- **`autoxide doctor`** thấy mọi khách trên mọi placement, như lúc máy chủ chạy; không đổi dữ liệu thật, không gọi dịch vụ tốn tiền; bản database ngoài danh sách, SQLite
  thiếu QPSG, backup quá cũ chỉ cảnh báo.
- **jemalloc ở binary `autoxide`** (`crates/app/src/main.rs`; Windows MSVC không có); kernel và module không chọn bộ cấp
  phát — binary của người viết module tự chọn.
  Vì: bộ cấp phát glibc tranh lock giữa các thread: đo `auth/me` 64 kết nối, SQLite 2 175 → 4 519 request/s, Postgres
  1 983 → 3 698 (`docs/BENCHMARKS.md`).
- **Không gộp middleware `from_fn` hay bớt span tracing** khi chưa đo được lợi: cả chồng chỉ ~0,1 ms CPU mỗi request.
- **Nền tảng hỗ trợ**: `docs/COMPATIBILITY.md`.
- **SQLite build với `SQLITE_ENABLE_QPSG`** và chạy `PRAGMA optimize`, vì thiếu chúng SQLite biên dịch lại câu và chọn
  sai index. `optimize` chạy lúc mở / đóng kết nối ghi VÀ mỗi giờ trong lượt dọn của worker (`job/worker/upkeep.rs`),
  vì kết nối ghi mở suốt đời tiến trình: bảng lớn lên khi đang chạy cũng có thống kê. Đo 17/12/2026: câu con chia sẻ
  của danh sách (165k chia sẻ một khách) 27,8 → 4,9 ms; lần `optimize` đầu 19 ms, sau đó gần 0.
- **Lệnh quản trị của module** qua `StartContext::task` (`autoxide task <module>.<lệnh>`), chỉ gọi service.
- **Thư mục dữ liệu SQLite tạo mới là `0700`, file SQLite tạo mới là `0600`** (unix; file cũ rộng hơn được siết lại, không thể thì cảnh báo), và unit systemd mẫu
  đặt `UMask=0077` (`docs/DEPLOY.md`), để file `-wal` / `-shm` và bản backup cùng kín. Vì: database chứa hash mật khẩu,
  secret mã hoá.

### Backup và khôi phục
- **Job `kernel.backup`** backup mọi database vào nơi lưu file chung; mặc định không chép file (sao bucket ra nơi khác).
  Không có endpoint HTTP chạy backup.
- **Backup theo lịch nhường request** (chủ dự án 14/12/2026): tiến trình vừa khởi động hoãn job (`Deferred`, không tính
  lượt) `AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES` (10) + jitter ≤ 1/4, tối đa nửa chu kỳ và không quá khoảng đó tính từ lúc
  job được xếp (khởi động lại liên tục vẫn có backup); chép theo lô 100 dòng, nghỉ giữa các lô (mỗi lần ≤ 2 s) cho đủ
  `AUTOXIDE_BACKUP_SPEED_PERCENT` (không đặt: SQLite 50, Postgres 100), giới hạn giờ của job giãn theo 100/%.
  `autoxide backup` / `upgrade --backup` chép liền (`Pace::FULL`). Vì: backup chen lưu lượng thật làm giảm thông lượng ghi
  lúc máy chủ vừa lên. Đo: SQLite mất vì CPU của lượt chép (nghỉ 50% gỡ được); Postgres mất vì snapshot mở giữ `xmin`
  (một snapshot rảnh cũng giảm ngang), nghỉ chỉ kéo dài nó — nên Postgres chép liền.
  Giới hạn: vẫn một snapshot (nhất quán như cũ), không keyset; trên Postgres lúc backup chạy vẫn giảm thông lượng ghi
  dòng nóng; đặt % < 100 thì câu đọc mở lâu hơn (`statement_timeout` của role có thể cắt bảng lớn).
- **RPO / RTO** chỉ ghi ở `docs/OPERATIONS.md`; diễn tập khôi phục là test e2e trong gate trên cả hai database.

### HTTP
- **Cache**: request có `Authorization` / `Cookie` không bao giờ `public`.
- **Nén trong app** (gzip, brotli mức 1), ETag giữ mạnh; tắt bằng `AUTOXIDE_HTTP_COMPRESSION=false` khi proxy đã nén.

### Hiệu năng truy vấn
- **Không N+1**: đường nóng giữ bằng test "cùng số câu khi số bản ghi tăng" (`test.statements(…)` hay
  `app.statements(…)`, cùng một log) và `LOADTEST_ONLY=queries scripts/loadtest.sh`; tra theo lô thay vì từng ID. Số đo
  ở `docs/BENCHMARKS.md`. Bộ đếm chỉ gắn ở `Database` testkit mở (`TestDatabase::connect`, `TestApp`), qua hàm gọi lại
  có sẵn của SeaORM: binary thật không gắn nên không tốn gì; không thêm cờ hay đếm trong kernel.
- **Ghi nhiều dòng** bằng `INSERT` nhiều dòng, lô 200, để giữ transaction ghi ngắn.
- **Index**: không thêm index chưa đo được lợi; không dùng index chỉ một database có. Xác thực mỗi request giữ câu đọc
  tuần tự (song song đo thấy chậm hơn).
- **Bộ phát event và worker** mỗi giây hỏi một câu `EXISTS` gộp mỗi database rồi chỉ đọc bảng có việc; không giãn nhịp,
  không LISTEN/NOTIFY.
- **Đo trên dữ liệu lớn:** `scripts/bench-seed.sh large` — mỗi module gieo bảng của mình (`autoxide task
  <module>.bench_seed`, feature `bench-seed`), theo lô 1 000 dòng / transaction, cùng cách trên hai database; hàng triệu
  dòng ở bảng lớn tự nhiên, thêm 3 khách hàng xóm ¼ dữ liệu. Số dòng và số đo: `docs/BENCHMARKS.md` (Datasets).
  Vì: số đo trên database gần trống không thấy quét bảng, N+1 hay câu tăng theo cỡ dữ liệu.
  Giới hạn: chỉ có khi bật feature (bản phát hành không có); mở khách theo tên bằng lý do xuyên khách
  `<module>.bench_seed` khai trong manifest; từ chối khi khách đã có dữ liệu (ngưỡng: `auth` 1 người dùng — admin vừa
  tạo, `audit` 1 000 dòng của lần cài, `organizations` chỉ nút gốc, module khác bảng chính trống).
- **CI đo tải (`load.yml`)** gieo `large` ở `BENCH_SCALE=10` (cỡ đầy đủ 11–12 GB, 13–37 phút, không vừa runner) một lần,
  đo `LOADTEST_ONLY=modules`; đỏ khi p95 > gốc × 1.5 + 2 ms sau một lần đo lại trên cùng database. Không chặn PR.

## Quy trình, gate, lộ trình

Quy trình gate / nhánh / gộp / CI ba mức / phát hành: skill `ship` (nguồn duy nhất). Dưới đây chỉ điều skill đó không nêu.

### Nhánh, merge, giao việc
- **Gộp liên tục.** Phiên điều phối đọc diff, gọi kiểm độc lập khi cần, gộp từng việc ngay khi đọc xong, không chờ cả
  chuỗi (chủ dự án).
- **Vào `main` chỉ qua PR** có auto-merge (merge commit), ruleset "Protect main" bắt check `ci-ok`; không push thẳng
  `main` (chủ dự án). Cách chốt lô: skill `ship`.
- **File sinh** (`docs/openapi.json`, `docs/mcp-tools.json`, `.env.example`, SDK) khai `merge=generated`: không gộp tay,
  sinh lại một lần lúc gộp.
- **Effort khi giao việc:** trung bình, kể cả việc cơ học; cao cho bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly
  khách, đồng thời, migration và mọi lần kiểm độc lập (chủ dự án).
- **Giữ phiên con sống:** giao chuỗi 3–5 việc liên tiếp cùng module / cụm module bằng tin nhắn; đóng khi hết chuỗi hay
  đầy ngữ cảnh. Mỗi lời giao vẫn tự đủ bối cảnh (chủ dự án).
- **Lời giao bảo phiên con tự** `git fetch origin develop && git checkout -b <nhánh> origin/develop`, vì nhánh `develop`
  tạo kèm phiên từng đứng im (chủ dự án).
- **Phạm vi phiên module:** cần sửa `crates/kernel` / `crates/testkit` thì dừng, báo; điều phối giao việc kernel riêng,
  gộp trước. Lời giao nêu cả điều KHÔNG làm; phình phạm vi thì dừng báo (chủ dự án).
- **Kiểm độc lập** bắt buộc cho xác thực / phân quyền / bảo mật, tiền, thuế, chứng từ, dữ liệu cá nhân, cách ly khách,
  migration xoá dữ liệu: agent khác chỉ đọc code, nhận hợp đồng và bất biến (không nhận kết luận tác giả), cố dựng phản
  ví dụ; lỗi chặn sửa rồi kiểm lại. Còn lại (kernel thường, test, tài liệu, CI) dựa CI xanh (chủ dự án).
- **Đĩa:** mỗi worktree biên dịch ~25–30 GB; tính cả đĩa khi chọn số agent (chủ dự án). Phiên song song không sửa cùng
  file. Không ngồi chờ test: chạy nền, trong lúc chờ không sửa file gate đang đọc.

### Gate trên máy
- **Gate nhanh `GATE_LOCAL=on`** so với mốc xanh gần nhất (`refs/autoxide/quick-green`, chưa có thì `origin/main`), dùng
  nextest khi có; **`off`**: clippy bỏ khi không chạm Rust, `tsc` chạy khi cần (chủ dự án).
- **Bỏ bước khi chỉ sửa tài liệu** (`scripts/rust-free-paths.txt`), vì commit chỉ-tài-liệu từng mất ~20 phút clippy.
  Đúng nhờ luật `rust-free-paths`: danh sách không chứa đầu vào của fmt / api-diff / deny (`SKIPPED_STEP_INPUTS`), file
  Rust đọc lúc chạy khai ở `READERS` (`xtask/src/affected/readers.rs`).
- **Bỏ `stable-signatures`** (chỉ gate nhanh; gate đầy đủ, `--pr`, CI luôn chạy) khi chỉ chạm crate ngoài cây phụ thuộc
  của kernel / testkit / `autoxide` / `autoxide-files` / `autoxide-notifications` / `autoxide-address` / xtask (phần ổn định không được nhắc kiểu của module khác), hay
  khi file `.rs` thường của kernel / testkit / `autoxide` / host chỉ đổi thân hàm / comment: "khung" (token trừ
  comment, thân `fn`) ở mốc và hiện tại bằng nhau (`xtask/src/stable_signatures/skeleton.rs`) (chủ dự án chấp nhận,
  14/12/2026; phạm vi thêm `autoxide-files` 21/12/2026).
  Vì: bước 231 s mỗi gate nhanh sửa kernel. Giới hạn: bảo thủ — file gốc (`lib.rs`, `mod.rs`, `main.rs`, `build.rs`,
  `unstable.rs`, `host.rs`), file mới / xoá, không phải `.rs`, proc-macro, xtask, thân hàm chứa `impl` / `macro_rules`
  / lời gọi macro ngoài danh sách macro biểu thức (macro sinh được item), `{` trong `<…>` của chữ ký → chạy; lời gọi
  macro cấp item nằm nguyên trong khung. Sót gì thì CI bắt.
- **Bỏ `cargo clippy -p autoxide`** (chỉ gate nhanh; gate đầy đủ, `--pr`, CI job `lint` luôn chạy) khi
  `cargo xtask release-clippy --needed-since` in `false`: bản dựng binary không thấy token nào đổi so với mốc — chỉ đổi
  comment thường / khoảng trắng, mã trong `cfg` sai ở bản binary (`cfg(test)`, `feature = "testing"`), file không vào bản
  binary. Lý lẽ: `xtask/src/release_clippy.rs`. Vì: bước ~155 s mỗi gate nhanh.
  Giới hạn: đổi mã thật (kể cả module) luôn chạy — so tên theo item sau feature đã thử và không chứng minh được an toàn
  (kiểm độc lập: lint theo chỗ dùng, bí danh, hình dạng kiểu lan qua chữ ký). Giả định mốc xanh ở bước này.
- **Gate chạy `regen --check --test-build`**: binary của bản build test (`cargo test --no-run --workspace`, đúng lệnh
  `test-affected` / `test-all`) nên bước test dùng lại artifact; `regen` và `regen --check` gõ tay vẫn dựng bản phát hành
  `-p autoxide`. Vì: bản riêng khác bộ feature, biên dịch lại gần như cả cây (~230 s mỗi gate nhanh sửa kernel).
  Giới hạn: feature dev THÊM vào output thì đỏ; output chỉ bản phát hành có (`cfg(not(feature = "testing"))`) thì gate
  không thấy, như các bài test so file sinh — hiện không có (so bảy output hai bản giống từng byte, 14/12/2026). Chỉ
  xtask / cli đổi trên `target/` lạnh thì bước này dựng cả bộ test workspace.
  Không thu hẹp clippy theo crate: có thể sót lỗi ở crate phụ thuộc vào crate vừa sửa.
- **Chỉ sửa mô tả PR** thì sửa qua API, không push (chủ dự án).
- **Tài nguyên:** gate chạy `renice -n 10`, `CARGO_INCREMENTAL=0`; `target/` vượt `GATE_TARGET_MAX_GB` (40) thì dọn.
  Vì 40: bản của gate và bản incremental cùng tồn tại đo 25 GB sau một vòng (tới ~31 GB); nâng cao hơn thì phần gate
  dựng thêm sau lúc kiểm trần có thể làm đầy đĩa máy cloud (~55 GB trống).
- **Incremental cho lệnh gõ tay ở phiên cloud** (chủ dự án, 22/12/2026): `scripts/cloud-setup.sh` đặt
  `CARGO_INCREMENTAL=1` qua `CLAUDE_ENV_FILE`; `gate.sh` và CI giữ `0`.
  Vì (máy 4 nhân, commit 5581566e), đổi thân một hàm kernel: dựng test cả workspace 449–584 → 110 giây; test một module
  162–191 → 40 giây; check kernel 155 → 29 giây.
  Giới hạn: `target/` thêm ~20 GB (tới ~31 GB); lần dựng đầu chậm hơn (701 so với 514 giây); thêm hàm `pub` vào kiểu cả
  repo dùng (vd `Error`) thì không nhanh hơn; không dùng chung với gate (gate vẫn dựng lại một lần, ~8 phút).
- **Dựng nền đầu phiên cloud** (`prebuild_steps` trong `scripts/cloud-setup.sh`): clippy rồi bản build test của cả
  workspace với `CARGO_INCREMENTAL=1`, sau đó clippy với `0` cho gate. Vì: crate của workspace dựng với hai giá trị là hai
  bản riêng, nên dựng nền chỉ bằng `0` thì lệnh gõ tay đầu tiên vẫn dựng lại kernel và mọi module.
- **Cây mã sạch:** gate chặn file mới chưa theo dõi (không gitignore) sinh ra lúc chạy — test không ghi vào cây mã nguồn.
- **gitleaks** quét lịch sử tới HEAD, thay đổi chưa commit và file untracked; image ghim digest ở `.github/gitleaks/Dockerfile`
  (gate và CI đọc cùng dòng).
  Ngoại lệ cho một khoá mẫu trong lịch sử của `relocation/erased_meanwhile.rs` khớp đúng một chuỗi ở đúng file đó.
  Vì: chuỗi vô hại, đã thay trong code, mà nhánh đã push thì không viết lại lịch sử. Ngoại lệ có `paths` phải kèm
  `targetRules` và `condition = "AND"`, không thì cả file thôi được quét. Test cần `AUTOXIDE_SECRET_KEY` thì dùng câu
  đọc được (`a-configured-secret-…`), không dùng chuỗi trông như khoá.
- **Các mảnh** `./gate.sh --pr`, `--only lint|build|sqlite|postgres|example`, `--archive`, `--shard k/n` cộng lại đúng bằng gate đầy đủ.

### CI (GitHub Actions)
- **Ba mức** (chủ dự án, 10/12/2026): nội dung từng mức ở skill `ship`. Thêm: mức 1 bỏ cả test nâng cấp, MCP OAuth,
  `stable-signatures`, MSRV; mức 2 thêm DCO, semver khi đổi API công khai hay PR phát hành, và test nâng cấp khi PR
  chạm dạng dữ liệu đã lưu (chủ dự án, 17/12/2026; mẫu `pr_touches` / `declares_records` của job `plan`); mức 3 có MSRV,
  MCP OAuth, test nâng cấp (luôn chạy), và giữ đủ để `auto-release` dùng CI xanh của đúng commit. Chạy tay mặc định chỉ SQLite.
  Vì: các job bỏ ở bản nhanh chỉ cần trước phát hành (`scripts/ci-full-run.sh`); chỉ dời lúc kiểm Postgres, không bỏ
  yêu cầu chạy trên cả hai database.
- **Dựng thử image chỉ ở lượt đêm** (và chạy tay), không trên PR hay push (chủ dự án, 25/12/2026): job `image-build` của
  `ci.yml` dựng Dockerfile rồi đi hết Quickstart của README (`scripts/quickstart-check.sh`). Vì: không bản phát hành nào
  đăng image nữa, job ~25 phút. Giới hạn: Dockerfile hỏng lộ ra sau tối đa một ngày, có thể sau khi tag đã gắn.
- **Không nhãn `full-ci`:** PR luôn mức 2; kiểm đủ một nhánh thì chạy tay `databases` = `all`.
- **Chọn test:** PR chỉ test crate bị sửa + crate phụ thuộc (`cargo xtask test-filter`, không doc-test); push `main` chạy
  mọi test kèm doc-test. Danh sách test lạ thì đỏ (fail-closed).
- **Build một lần, shard chạy:** archive nextest (`--only build`), shard tải về chạy; thư viện ngoài build `opt-level = 0`
  (`GATE_DEPS_OPT_LEVEL`) vì build ngắn bù được test chậm hơn; sccache (fail-open) và mold.
- **Archive CI không giữ bảng dòng debuginfo** (`GATE_DEBUG`, mặc định `0` trên GitHub Actions): archive nhỏ hơn ~29%
  (748 → 534 MiB, run 49178441334 so với 49178508479) nên mỗi shard tải nhanh hơn; panic vẫn báo file:dòng, chỉ backtrace
  mất số dòng. Thời gian bước build chưa chứng minh được là nhanh hơn (nhiễu giữa các run lớn hơn mức chênh).
- **Chạy tay không huỷ lẫn nhau:** nhóm `concurrency` của lần chạy tay có thêm `run_id`, để đo nhiều cấu hình cùng lúc.
- **PR không chạm Rust** bỏ clippy, build, test ở mức bước (`scripts/rust-changed.sh`); nghi ngờ thì chạy.
- **Job `plan`** quyết một lần job nào chạy; bỏ job bằng `if:` để không xin máy; không lọc bằng `paths:` ở trigger vì
  check bị kẹt. Check gộp (`ci-ok`…) chạy `always()`; bị huỷ vì có commit mới thì thoát 0 kèm notice.
- **Diễn tập khôi phục** (`restore_drill*`) ở PR chỉ chạy khi chạm sao lưu / khôi phục / lưu file / migration / file build
  chung (`xtask/src/affected/drills.rs`); push `main` luôn chạy.
- **CodeQL** chạy ở PR, bỏ code chỉ dùng cho test (`paths-ignore`; khối `#[cfg(test)]` trong file code bỏ khỏi SARIF bằng
  `scripts/codeql-drop-test-results.py`, không chắc thì giữ). PR không chạm Rust tải SARIF rỗng cho Rust (chủ dự án).
- **Workflow theo lịch** (`property.yml`, `audit.yml`, `fuzz.yml`, lần chạy đêm của `ci.yml`) đỏ thì tự mở issue, xanh lại thì đóng.
- **Cache** `rust-cache` chỉ `main` ghi; `cancel-in-progress` cho PR và `develop`.
- **Một job đỏ thì huỷ cả lần chạy** (chủ dự án, 17/12/2026; `ci.yml`): job rời không tự kéo nhau, nên có MỘT job canh
  `cancel-on-failure` (không checkout, không chạy code repo) hỏi API jobs của chính lần chạy mỗi 30 giây, thấy job nào
  `failure` thì `gh run cancel`; dừng khi `ci-ok` xong. Nó là job DUY NHẤT có `actions: write`: bước huỷ gắn vào từng job
  (chạy build script / test của PR) bị loại vì token đó gọi được workflow_dispatch, re-run, xoá run và artifact. Thấy cả job
  con của `gate.yml` (`gate / …`) và từng phần tử ma trận, nên không đụng `gate.yml`, và job mới tự được
  canh. Bỏ qua job tổng hợp (`gate (…)`, `ci-ok`, semver, `nightly-report`). Ma trận bỏ `fail-fast: false`.
  Vì: bản đủ trên `main` rất lâu, chờ hết mới thấy lỗi thì phí máy và thời gian. Run tự huỷ vẫn ĐỎ: job canh không nằm
  trong `needs` của `ci-ok`; `superseded()` của `gate`, `semver`, `ci-ok` chỉ cho xanh khi đầu PR / `develop` đã là commit
  khác, nên huỷ mà đầu nhánh vẫn là commit này thì đỏ, và push `main` không bao giờ được coi là bị thay. Run bị huỷ có kết
  luận `cancelled`, không `success`, nên `plan` (lần xanh gần nhất) và `auto-release` không dùng nó.
  Hệ quả: chỉ thấy lỗi đầu tiên (trong 30 giây có thể thấy vài job); "re-run failed jobs" chạy lại cả job bị huỷ và job
  canh (nó thoát đỏ sau khi huỷ); chiếm một runner suốt lần chạy (chỉ ngủ giữa các lần hỏi); PR từ fork có token chỉ đọc
  nên không huỷ được (cảnh báo, run chạy hết như trước).
- **Cache của đo tải** (`load.yml`): `rust-cache` ghi ở lần chạy theo lịch và chạy tay (workflow không phát hành gì, chỉ
  tải `results.jsonl`); lấy lại `~/.cargo/bin` nên `oha` không cài lại. Đo run 49276600851 (lạnh) → 49280843455 (ấm): job
  sqlite 1472 → 1203 s, postgres 1363 → 1131 s (build bản phát hành −120–150 s, `cargo install oha` ~120 s → 0).
  Vì: phần lớn build là crate của workspace (LTO thin, 1 codegen unit), cache chỉ cứu phần thư viện ngoài.
  Giới hạn: không thêm cache vào workflow chạy trên tag (docs-site): zizmor báo cache-poisoning.
- **mold không có tác dụng** với toolchain ghim: từ Rust 1.90 `x86_64-unknown-linux-gnu` mặc định `-fuse-ld=lld`, và bước link
  một chương trình test của kernel chỉ ~0,7 s với cả lld lẫn mold (đo máy cloud). Bước cần thời gian là rustc (frontend), không phải linker.
- **Chuỗi cung ứng:** mọi `uses:` ghim SHA kèm comment phiên bản; công cụ cài qua `taiki-e/install-action` ghi phiên bản;
  image nền ghim digest; `permissions: contents: read`, `persist-credentials: false`, ngữ cảnh vào `run:` qua `env:`,
  không `pull_request_target`; zizmor + actionlint.
- **Dependabot:** cargo, npm, github-actions, docker, docker-compose; mỗi loại một nhóm; cooldown 7 ngày (trừ security
  updates); bỏ qua `p256` ≥ 0.14 tới khi `webauthn_rp` nâng theo (chủ dự án).
- **Link tài liệu** kiểm bằng luật `doc-links` (`xtask/src/doc_links.rs`, tự viết), không gọi mạng để gate không đỏ vì
  trang ngoài chập chờn.
- **Dấu xung đột merge** (`<<<<<<< `, `>>>>>>> ` sót trong file văn bản git theo dõi) kiểm bằng luật `conflict-markers`
  (`xtask/src/conflict_markers.rs`), chạy trong `cargo xtask check`.
- **Chỉ chạy khi repo công khai** (`if: !github.event.repository.private`), vì runner repo riêng tư tính phí.

### Phát hành
- **Tự phát hành:** `auto-release.yml` thấy CI push `main` xanh, `version` mới và mục `## [X.Y.Z]` trong CHANGELOG thì tạo
  tag, trang ghi chú rồi gọi `docs-site.yml` (chủ dự án). Tag đã có trên chính commit đó mà thiếu trang thì tạo nốt trang; tag
  đẩy tay (vá dòng cũ) cũng được tạo trang. Đỏ chứ không xanh im lặng khi: tag thiếu trang nằm ở commit khác, tag đẩy tay
  thiếu mục trong CHANGELOG, commit không còn trên `main`. Chỉ bản chính thức cao nhất nhận nhãn `latest` (`doctor` đọc `/releases/latest`).
- **Phiên bản:** SemVer, một số cho cả workspace, `0.x` tới khi chủ dự án tuyên bố ổn định; bản thử chỉ `X.Y.Z-rc.N`
  (pre-release, không bao giờ `latest`); mở rc và lên bản ổn định do chủ dự án quyết.
- **Đánh số lại từ `0.0.1`:** không hỗ trợ nâng cấp từ các bản `v0.1.0`–`v0.21.0` đã xoá (chủ dự án, 09/12/2026).
- **Giấy phép bên thứ ba:** `THIRD-PARTY-LICENSES.html` (`cargo-about`, cùng danh sách với `deny.toml`) nằm trong image do
  Dockerfile dựng; SDK không có dependency lúc chạy.
- **Test nâng cấp** từ bản trước (`cargo xtask upgrade-test`, binary dựng từ tag cũ; `previous` / `oldest` × hai database) chạy
  ở CI bản đủ, ở PR vào `main` khi PR chạm dạng dữ liệu đã lưu (chủ dự án, 17/12/2026; cả `previous` / `oldest` trên hai
  database, như mức 3; push `develop` không chạy) và trước phát hành, ngoài gate. Job `gate`/`ci-ok` coi `upgrade` bị bỏ
  qua là đạt, đỏ thì ci-ok đỏ (`upgrade` nằm trong `needs` của `ci-ok`).
- **Binary của bản cũ dựng từ tag**, một cách cho mọi bản kể cả bản từng có image (chủ dự án, 25/12/2026): job
  `upgrade-binary` dựng bằng toolchain của chính tag đó và giữ trong cache Actions theo tên tag và commit của nó, nên
  mỗi bản chỉ dựng một lần; mất cache thì tự dựng lại. `--version` của binary phải khớp tag; không tìm thấy bản cũ thì đỏ. Giới hạn: lần đầu sau mỗi bản phát hành chậm thêm một lần dựng (~25 phút).
- **Test nâng cấp của một module** (không cần binary cũ, chạy cùng test thường trên hai database):
  `TestDatabase::run_upgrade(module, released, seed, check)`. `released` là tên migration của bản đã phát hành do test
  ghi tay (module repo ngoài không có bảng `migration-releases.json`); lùi bằng đúng hàm của `autoxide rollback --to`,
  so schema với lúc dựng (phải khớp hẳn), rồi nâng lại và `check` lần hai, nên `down` hỏng trên dữ liệu thật cũng lộ.
  Bước `h…` của kernel: `rollback` hỏi chung cho mọi module, nên lúc dựng cũng bỏ bước `h…` mà module có và `released`
  chưa có trên cả bảng phụ của kernel — hai chiều dùng một vị từ.
- **Website tài liệu:** mdBook từ Markdown có sẵn (tiếng Anh), mỗi tag một thư mục + `/latest/`, nhánh `gh-pages`; bật
  Pages là việc của chủ dự án.

### Test và build
- **Mẫu database cho test:** testkit chép database mẫu đã migrate; `TEST_DATABASE_TEMPLATE=off` tắt,
  `TestAppBuilder::empty_database()` khi cần migrate từ trống.
- **Test không phụ thuộc lúc chạy** (do AI chọn, 27/12/2026): luật theo ngày, giờ thì thử ở mọi mốc hay sai (`TestDatabase::run_at` với
  `edge_instants()`: các thứ trong tuần, nửa đêm UTC và Việt Nam, cuối tháng, cuối năm, ngày nhuận); rà cả bộ test bằng
  `scripts/test-at.sh "<giờ UTC>" --workspace` (libfaketime, chỉ SQLite). Không dời riêng đồng hồ của testkit cho cả bộ: đã thử, 73 bài đỏ chỉ vì
  lệch với giờ SQLite tự lấy và giờ trong UUIDv7. Luật `test-needle` của `cargo xtask check` chặn khẳng định "không chứa" với chuỗi ngắn toàn chữ số hex: một UUID
  ngẫu nhiên có thể chứa nó. Không khẳng định thời gian thật (`elapsed()`) ở mức mili giây.
- **Mọi response trong test kiểm với OpenAPI** (`TestRequest::send`); `.unchecked()` chỉ cho test cố ý lệch.
- **Stack 8 MiB** cho thread test (`RUST_MIN_STACK`) và thread tokio của binary: request qua ~20 lớp middleware, bản
  debug tốn sát 2 MiB nên e2e từng tràn stack ngẫu nhiên. Không vá từng test bằng `Box::pin`.
- **Postgres trong test:** tối đa 16 test cùng lúc, `max_connections` 800 (`gate.sh`, `gate.yml`, `cloud-setup.sh` cùng một số).
  Đo 25/12/2026 trên PostgreSQL 16, 4 nhân: 45 bài e2e tách / gộp khách, 16 bài cùng lúc, đỉnh 513 kết nối tới 49 database;
  trần 300 cũ từng hết chỗ trên CI. Thêm nhóm bài nặng hơn thì đo lại (`pg_stat_activity`), không thêm retry.
- **Profile release** `overflow-checks = true` (tràn số thành lỗi 500 thay vì sai lặng lẽ), `lto = "thin"`,
  `codegen-units = 1`, không `panic = "abort"`; dev: thư viện ngoài `opt-level = 1` (`argon2`, `blake2` = 3).
- **Khuôn module ngoài** (`examples/external-module`, `cargo autoxide new`) build mọi thư viện kể cả core `opt-level = 0`
  (`argon2`, `blake2` = 3), vì lần đầu biên dịch cả core: đo 4 lõi, lần chạy đầu 1094 s → 664 s, test chỉ chậm 1,7 → 3,0 s.
  `check.sh` có `cargo build --workspace` để `cargo run` sau đó không biên dịch lại core (11/12/2026).
- **Một bộ feature cho mọi lệnh cargo.** `crates/features` (không có mã, kernel phụ thuộc nó) bật hợp các feature của thư
  viện ngoài, nên `-p <crate>` dùng lại bản đã dựng của `--workspace`; phần của `xtask` / `crates/cli` nằm ở
  `[workspace.dependencies]` và `crates/cli/Cargo.toml`. Chỉ ghi feature binary phát hành đã bật sẵn, nên binary không
  đổi. Feature test của crate trong repo thì bật ở `[dev-dependencies]` của crate cần nó. Luật `feature-set` của `cargo
  xtask check` giữ cho đủ và báo dòng thừa.
  Vì: `feature-unification` của cargo chỉ có ở nightly; cargo-hakari làm cùng việc nhưng thêm một công cụ phải cài và
  file sinh tự động, trong khi ở đây chỉ khoảng 20 dòng.
  Giới hạn: binary phát hành, `cargo autoxide check` và clippy `-p autoxide` vẫn dựng kernel cùng module một lần riêng, vì
  chúng cố ý không có feature `testing`.
- **Thử phá:** `proptest` (256 ca trong gate, 20 000 ca hằng đêm ở `property.yml`) — đích nhận dữ liệu ngoài không panic,
  sửa một byte thì từ chối, mã hoá rồi đọc lại nguyên vẹn; tiền không âm, không tràn. `cargo-fuzz` chạy hằng tuần
  (`fuzz.yml`, `fuzz/README.md`), không chặn PR.
- **Độ phủ API:** `cargo xtask coverage-api` đếm endpoint / tool MCP được test gọi thành công; chặn ở lần chạy đủ mọi test
  khi biến repo `API_COVERAGE_GATE=true` (bật khi đạt 100%). Chỉ đo trên SQLite vì test nào cũng chạy cả hai database.
- **Test nguồn chậm** tự đặt `AUTOXIDE_SOURCE_TIMEOUT_MS` ngắn — không dùng vòng hỏi lại.
- **Độ phủ phân quyền** (`e2e/access.rs`): mọi operation không công khai trả 401 khi thiếu token, 403 khi thiếu quyền;
  tool MCP phải `.requires(…)` hay `.for_any_signed_in()`.

### Luật kiểm trong `cargo xtask`
- **`api-diff`** so hợp đồng `/api/v1` (kể cả extension `x-…` của operation), webhook gửi đi, tool MCP, event
  (`docs/events.json`) và CLI (`docs/cli.json`) với tag gần nhất; `0.x` chỉ báo, từ `1.x` chặn (ngoại lệ
  `xtask/api-breaking-allow.json`). Hợp đồng `experimental` chỉ cảnh báo vì ngoài cam kết tương thích.
- **Hợp đồng CLI** `docs/cli.json` sinh từ khai báo clap, không danh sách viết tay; chữ mô tả không thuộc hợp đồng. Mã
  thoát khai một chỗ: `EXIT_CODES` (`crates/app/src/commands/mod.rs`).
- **Định dạng file sao lưu / xuất khách có số phiên bản;** bộ đọc nhận 1..hiện tại, số lớn hơn thì báo lỗi. Số chỉ tăng
  khi bộ đọc cũ không đọc được nữa; bố cục là hợp đồng, bảng / cột bên trong thì không. Mỗi định dạng có file mẫu
  (`crates/app/fixtures/backup-v<N>/`, `crates/kernel/fixtures/tenant-export-v<N>.jsonl`) đọc lại trên cả hai database; từ
  `1.x` không sửa file mẫu. Khi `0.x`, `backup-v1` được làm lại khi migration chưa phát hành đổi tên (test `backup_format`).
- **`semver`** (`cargo-semver-checks`) chỉ cho kernel, testkit, `autoxide`, `autoxide-files`, `autoxide-notifications`, `autoxide-address`; `0.x` cảnh báo, `1.x` chặn.
- **`stable-signatures`:** chữ ký mục trong `xtask/stable-surface.txt` không lộ kiểu thư viện bọc
  (`crates/cli/wrapped-libraries.txt`) hay kiểu chỉ có qua `unstable::`; đường công khai ngoài danh sách là vi phạm
  (không baseline).
- **Luật bảo mật `tenant-scope` / `mcp-principal`:** không có danh sách miễn; chỗ cố ý ghi chú thích có lý do tại chỗ
  (`// tenant-scope: …`, `// mcp-principal: …`). Luật độ dài file, hợp đồng tool MCP, chữ ký ổn định cũng không có danh
  sách miễn; danh sách "chỉ giảm" về 0 thì gỡ cả file lẫn code đọc nó.
- **`toolchain`:** `rust-toolchain.toml` gốc, của `examples/external-module` và `RUST_VERSION` của Dockerfile phải khớp.
- **SDK TypeScript:** `cargo xtask sdk` (bộ sinh Rust) sinh `schema.ts`, `client.ts` viết tay không phụ thuộc; gate
  không cần Node; cam kết TypeScript ≥ 5.0.
- **SDK Python:** cùng lệnh sinh `schema.py` (`TypedDict`) và `operations.py`; `client.py` viết tay, chỉ thư viện chuẩn,
  đồng bộ — client async cần thư viện ngoài, chưa đáng. Python ≥ 3.11 (3.10 hết hỗ trợ 10/2026; 3.11 có `NotRequired` và
  `TypedDict` generic). Kiểm mypy `--strict`, `unittest` 3.11 và 3.14. Cài từ tag git, không đăng PyPI.
- **Hướng dẫn `docs/guides/`:** ví dụ `curl` chạy như test, ví dụ TypeScript kiểm bằng `tsc`, bảng tool của `mcp.md`
  so với code.
- Tìm code bằng `grep` / `rg`; không dùng CodeGraph.

### Hợp đồng và tương thích
- **Chính sách** ở `docs/COMPATIBILITY.md`: `0.x` đổi tự do; từ `1.x` không phá `/api/v1` (endpoint mới + deprecation
  sunset ≥ 6 tháng), mã lỗi không đổi / không dùng lại, biến cấu hình đổi tên giữ tên cũ ≥ 1 minor và 6 tháng
  (`Setting::renamed_from`), migration đã phát hành không sửa, Rust API phá chỉ ở major (`#[deprecated]` trước ≥ 1 minor),
  event / webhook / tool chỉ thêm trường (chủ dự án).
- **Hỗ trợ dài hạn** (từ `1.x`): minor mới nhất nhận mọi bản sửa; minor trước vá bảo mật 3 tháng; minor cuối của major
  trước 6 tháng; vá ngược qua `release/X.Y`. Khi `0.x` chỉ bản mới nhất được vá. Mục tiêu, không SLA.

### Môi trường phát triển
- **Rust** edition 2024, toolchain ghim 1.100.1 (máy dev, CI, Docker cùng bản); MSRV `1.99`, nâng khi code cần.
- **Phân tích song song trong một crate** (`--jobs-frontend` của rustc) để sẵn mà tắt: chỗ bật duy nhất là
  `.cargo/config.toml`. Vì: ở 1.100.1 cờ còn đòi `-Z unstable-options`. Khi nâng toolchain mà cờ đã lên stable thì bật và
  đo lại (thử mở khoá: dựng lạnh nhanh hơn 25–30%, vòng ấm không lợi, RAM đỉnh thêm 0,1 GB).
- **Máy cloud:** `scripts/cloud-setup.sh` là nguồn duy nhất cài toolchain và công cụ gate (binary dựng sẵn, ghim phiên
  bản + SHA-256, khớp CI); gọi từ setup script môi trường và hook SessionStart.
- **`.devcontainer`:** docker compose với `postgres:19-alpine`, gọi `cloud-setup.sh --warm`.
- **Docker:** multi-stage với cargo-chef, chạy `debian:trixie-slim` không root (uid 10001), dữ liệu ở volume
  `/var/lib/autoxide/data`; `compose.yml` có service `upgrade` chạy trước `app` (`serve` không tự migrate), chỉ mở cổng
  trên `127.0.0.1`.
- **License** `MIT OR Apache-2.0`, bản quyền thuộc thuongtamduy (một chủ sở hữu, chủ dự án 04/12/2026; email git cũ gộp
  bằng `.mailmap`); Code of Conduct là Contributor Covenant 3.0; không viết lại lịch sử git (chủ dự án).

### Lộ trình
- **Không có lộ trình:** sau khi xong core chưa định hướng phát triển (chủ dự án, 10/12/2026). Lộ trình, danh sách việc,
  đặc tả bước, báo cáo rà soát không nằm trên repo công khai ở bất kỳ nhánh nào; việc giao qua tin nhắn, chi tiết điểm yếu
  bảo mật chỉ đi qua tin nhắn.
- **Plugin WebAssembly** (đường không viết code) chưa làm, không có mốc (chủ dự án).
- **Không SDK Swift / Kotlin / Dart;** app native tự sinh client từ `docs/openapi.json` (chủ dự án).

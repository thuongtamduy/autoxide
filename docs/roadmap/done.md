# Lộ trình — các bước đã xong (0–38, 40)

Chuyển nguyên văn từ `docs/ROADMAP.md` để lộ trình chỉ còn việc đang mở. Lịch sử từng bước
xem `CHANGELOG.md` và `docs/DECISIONS.md`.

## 0. Khung dự án

- [x] Workspace Cargo, cấu hình lint chung (cấm `unsafe`, cấm `unwrap` ngoài test)
- [x] Khai `license = "MIT OR Apache-2.0"` cho mọi crate
- [x] `README.md` (tiếng Anh) + `README.vi.md`: dự án là gì, cách chạy, license
- [x] Ghim phiên bản thư viện nền; xác nhận chúng tương thích với nhau
- [x] `gate.sh`: fmt, clippy, test SQLite, test Postgres (Docker)
- [x] Kiểm ranh giới module tự động trong gate

## 1. Nền

- [x] Cấu hình từ env, kiểm lúc khởi động
- [x] Kết nối database: tách đọc / ghi, WAL trên SQLite
- [x] Migration theo module (up, down, status)
- [x] Kiểm trong gate: tên bảng mang tiền tố module, không foreign key xuyên module
- [x] Hợp đồng module + đăng ký ở một chỗ (khi có module đầu tiên: thêm `"modules/*"`
      vào `members` của `Cargo.toml` gốc)
- [x] Kiểu lỗi chung, envelope trả về, pagination theo UUIDv7
- [x] HTTP: `/api/v1`, request id, timeout, giới hạn body, CORS, graceful shutdown
- [x] OpenAPI sinh từ code + kiểm không lệch trong gate
- [x] Health check (`/health/live`, `/health/ready`)
- [x] Log, metrics (`/metrics`), tracing
- [x] CLI: `serve`, `migrate` (`serve` từ chối chạy khi còn migration chưa áp dụng)

## 2. Đăng nhập, role và permission

- [x] Người dùng, hash mật khẩu Argon2id
- [x] Đăng nhập: access token sống ngắn + refresh token rotation, phát hiện reuse
- [x] Role và permission; module tự khai báo permission của mình
- [x] Rate limiting; login throttling
- [x] CLI tạo người dùng đầu tiên
- [x] Tạo người dùng: quản trị viên tạo; tự đăng ký bật tắt bằng cấu hình (mặc định tắt)
- [x] API key cho máy và AI agent: tạo, thu hồi, giới hạn theo permission

## 3. MFA

- [x] TOTP: bật, xác nhận, tắt
- [x] Recovery code dùng một lần
- [x] Đăng nhập hai bước khi đã bật MFA

## 4. Event và audit log

- [x] Event ghi cùng transaction rồi mới phát
- [x] Audit log chỉ thêm: ai, làm gì, bản ghi nào, lúc nào, trước / sau
- [x] API xem audit log (có permission riêng)

## 5. Job queue

- [x] Job lưu trong database; claim job an toàn khi nhiều worker (test đồng thời)
- [x] Retry có backoff, dead-letter queue
- [x] Lịch chạy định kỳ (job đầu tiên: dọn dòng hết hạn của `auth_login_throttle`,
      `auth_refresh_token`, `auth_mfa_challenge`, và event đã giao xong trong các bảng
      `<module>_events`)
- [x] Process role: `api`, `worker`, hoặc cả hai

## 6. i18n và idempotency

- [x] Thông báo lỗi và hệ thống theo i18n key (vi, en), chọn theo header; mặc định tiếng Anh
      (`code` của lỗi là i18n key, câu tiếng Anh mặc định đã nằm ở chỗ tạo lỗi;
      việc còn lại: bản dịch vi tra theo `code`, chọn ngôn ngữ theo header, và gate kiểm mọi
      `code` đều có bản dịch)
- [x] Idempotency key cho lệnh ghi (test gửi trùng đồng thời)
- [x] Đánh dấu endpoint deprecated

## 7. Email

Đặt sau job queue vì mail gửi qua job để có retry.

- [x] Gửi mail qua SMTP sau một trait; khi chưa cấu hình SMTP thì ghi mail ra file (cho dev và test)
- [x] Mẫu mail theo i18n key (vi, en)
- [x] Đặt lại mật khẩu: token dùng một lần, có hạn, không lộ việc email có tồn tại hay không
- [x] Người dùng tự đổi mật khẩu của mình (cần nhập mật khẩu cũ); quản trị viên đặt mật khẩu
      cho tài khoản tạo không kèm mật khẩu (service `set_password` đã có)
- [x] Xác minh email khi tạo tài khoản và khi đổi email

## 8. Lưu file

- [x] Trait chung; cài đặt ổ đĩa cục bộ và S3
- [x] Tải lên, tải xuống, xoá; metadata trong database
- [x] Giới hạn kích thước và loại file

## 9. MCP endpoint

Cho AI agent gọi chức năng của hệ thống như công cụ (Model Context Protocol).

- [x] Endpoint MCP qua HTTP, xác thực bằng API key hoặc access token
- [x] Module tự khai báo tool của mình qua hợp đồng module (như route và permission)
- [x] Mỗi tool gắn permission; chỉ liệt kê và cho gọi tool mà người gọi có permission
- [x] Tool gọi vào service layer (cùng logic với REST); lệnh ghi đi qua audit log
- [x] Tool của core: ít nhất đọc thông tin người gọi và danh mục permission
- [x] Test bằng một MCP client thật trên cả hai database

## 10. Module mẫu

- [x] Một module nghiệp vụ nhỏ dùng đủ: migration, permission, service, REST, OpenAPI,
      event, audit, MCP tool — làm khuôn cho module về sau
- [x] Hướng dẫn viết module (tiếng Anh + tiếng Việt)

## 11. Công cụ và deploy

- [x] Lệnh CLI chép dữ liệu giữa SQLite và Postgres
- [x] Bộ đo hiệu năng (đọc, list, ghi, ghi đồng thời) trên cả hai database, có số gốc để so về sau
- [x] Dockerfile multi-stage + `compose.yml` (ứng dụng + Postgres)
- [x] Backup và restore
- [x] CI: gate đầy đủ (đã gồm `cargo-deny`) trên Postgres tối thiểu và mới nhất; quét
      secret bằng gitleaks
- [x] Thử gỡ ngoại lệ RUSTSEC-2026-0459 trong `deny.toml` — chưa gỡ được
- [x] Hướng dẫn cài đặt và deploy (tiếng Anh + tiếng Việt), đủ để người lạ tự làm theo

## 12. Passkey (mở sau core, chủ dự án chọn ngày 11/11/2026)

Đăng nhập bằng passkey (WebAuthn: vân tay, Face ID, khoá bảo mật) bên cạnh mật khẩu + TOTP.

- [x] Người dùng đã đăng nhập thêm, xem, xoá passkey của mình
- [x] Đăng nhập bằng passkey không cần email (discoverable credential), cấp token như đăng nhập thường
- [x] Trạng thái nghi thức lưu trong database (nhiều máy chủ chạy song song được), dùng một lần, có hạn
- [x] Cấu hình RP ID và origin; không cấu hình thì tính năng tắt, báo lỗi rõ
- [x] Test bằng authenticator phần mềm trên cả hai database, kể cả dùng đồng thời một nghi thức

## 13. Củng cố core (chủ dự án giao ngày 11/11/2026, agent quyết cách làm)

Kiểm lại phần đã có:

- [x] ~~CI chạy xanh trên GitHub~~ — chủ dự án tắt CI trên GitHub; `./gate.sh` cục bộ là gate duy nhất
- [x] Rà soát bảo mật toàn repo bằng một lượt đọc độc lập; sửa mọi lỗi tìm thấy
- [x] Rà soát bảo mật lần hai cho phần thêm sau đó (media, content, webhook, AI, luồng giữa các module); sửa mọi lỗi tìm thấy
- [x] Rà soát bảo mật forms, newsletter, comments và nền chung cho dữ liệu người lạ; sửa mọi lỗi tìm thấy
- [x] Thử tải dài hạn: không rò bộ nhớ, không rò kết nối database (docs/BENCHMARKS.md)

Hệ thống tài khoản:

- [x] Quản lý phiên đăng nhập: người dùng xem và đăng xuất từng thiết bị; quản trị viên thu hồi mọi phiên của một người
- [x] Xoá tài khoản (event cho mọi module dọn dữ liệu của người đó) và xuất dữ liệu cá nhân
- [x] Tìm người dùng theo email hoặc tên

Phát hành và nâng cấp:

- [x] Số phiên bản, `CHANGELOG`, bản phát hành trên GitHub (làm tay theo `docs/RELEASING.md`; `v0.2.0`)
- [x] ~~CI build và đăng image Docker lên GitHub Container Registry~~ — thay bằng build image cục bộ khi phát hành
- [x] Dependabot đề xuất nâng cấp; kiểm lỗ hổng thư viện bằng `cargo deny check` trong gate (lịch hằng ngày trên GitHub đã tắt)

Tích hợp:

- [x] Webhook: gửi event ra hệ thống bên ngoài, có chữ ký, thử lại, theo dõi được

## 14. Hoàn thiện hợp đồng API (chủ dự án giao ngày 12/11/2026)

Sau lượt kiểm hợp đồng API của chủ dự án. Đã sửa ngay: `docs/openapi.json` không
hợp lệ (`$ref` tới `Order` không tồn tại), mô tả tool MCP lọt tiếng Việt; gate kiểm cả hai.

- [x] Kết quả tool MCP dạng danh sách không lồng `data` hai lần — cùng hình dạng với REST
- [x] Tool MCP cho phần còn thiếu: file, audit log, role, API key (cùng service, cùng permission với REST)
- [x] Khai header `Idempotency-Key` và `Accept-Language` trên từng endpoint trong OpenAPI, để SDK sinh tự động có sẵn tham số
- [x] Kiểm dữ liệu báo mọi lỗi trong một lần (email sai và tên rỗng cùng báo), đúng như tài liệu hứa
- [x] Tạo mới (201) trả header `Location`; OpenAPI có mục `servers`
- [x] Chống ghi đè khi hai người cùng sửa: `ETag` / `If-Match` cho các endpoint sửa

## 15. Nền chung cho media và nội dung (core)

Thứ `media` và `content` cùng cần, viết trung lập với nghiệp vụ để module nào cũng dùng được. Bước này và bước 16 làm trên `main` dưới tên "bước 15: thư viện media"; tách
lại thành 15 và 16 khi gộp nhánh đề bài của `content`.

- [x] Danh sách lọc theo trường và sắp xếp theo trường khác thời gian tạo (tên, kích thước…)
      bằng keyset pagination, không `OFFSET`; tìm theo chữ dùng chung
- [x] Tìm được tiếng Việt không dấu ("da lat" ra "Đà Lạt"), như nhau trên SQLite và Postgres
- [x] Endpoint đọc công khai (`Option<Principal>`); rate limiting vẫn áp
- [x] Cache: `ETag` + `If-None-Match` → `304`, `Cache-Control` do endpoint đặt
- [x] Chống ghi đè: `ETag` + `If-Match` → `412` (bước 14); `If-Match` bắt buộc → `428`
- [x] `Storage` đọc theo khoảng byte và liệt kê theo tiền tố, có cài đặt mặc định

## 16. Module `media` — thư viện media (chủ dự án giao ngày 12/11/2026)

Module `media`: ảnh, video, âm thanh, tài liệu trong thư mục lồng nhau, cho website và module
`content` dùng lại. `files` giữ nguyên.

- [x] Tải lên: kiểm kích thước, loại được phép, loại thật theo chữ ký đầu file; kích thước ảnh; SHA-256; báo item trùng
- [x] Danh sách lọc theo thư mục, loại, `visibility`, thùng rác, tên; sắp theo thời gian, tên, kích thước
- [x] Sửa thông tin và thay nội dung giữ ID, bắt buộc `If-Match`
- [x] Tải nội dung: công khai hay cần quyền; `inline` chỉ cho ảnh raster; `Range`, `HEAD`, 304; cache theo phiên bản
- [x] Thư mục lồng nhau: tạo, đổi tên, chuyển, xoá khi trống
- [x] Thùng rác: vào, khôi phục, xoá hẳn (permission riêng); job xoá quá hạn và dọn nội dung mồ côi
- [x] Event cho mọi thay đổi (vào audit log); tool MCP; trait `Media` cho module khác
- [x] Backup / restore mang theo `media`; hướng dẫn dùng (tiếng Anh + tiếng Việt)

Bổ sung (chủ dự án giao thêm ngày 12/11/2026):

- [x] Ảnh thu nhỏ làm bằng job nền, lấy bằng `?w=`
- [x] Nhãn song song với thư mục; quản lý nhãn
- [x] Tải lên qua MCP (base64, tối đa 1 MiB)

Bổ sung:

- [x] `alt` theo ngôn ngữ: bảng `media_alt_translations`, item trả `alts`, `PUT` / `DELETE
      /{id}/alts/{locale}`, tool `set_alt`, ngôn ngữ theo `AUTOXIDE_MEDIA_ALT_LOCALES`, `Media::find_many_in`
      lùi về `alt` mặc định; `content` tra ảnh công khai theo ngôn ngữ của bài; test trên cả hai database

## 17. Module `content` — nội dung (chủ dự án chọn ngày 12/11/2026)

Chỉ nội dung và những gì liên quan đến nội dung; không thương mại điện tử. Làm sau `media`. Giao diện (trang quản trị, website) là repo riêng — bước này chỉ làm API.
Đề bài đầy đủ: `docs/prompts/step-17-content.md`;
khảo sát: `docs/research/content.md`.

- [x] Bài viết và trang chung một mô hình: tiêu đề, slug, tóm tắt, thân bài JSON (máy chủ kiểm
      theo danh sách node được phép, chặn link độc), ảnh đại diện và ảnh trong bài (ID của
      `media`, kiểm qua `api` của `media`); số chữ, thời gian đọc, văn bản thuần để tìm kiếm
- [x] Nháp tách khỏi bản công khai; đăng, gỡ, lưu trữ; hẹn giờ đăng và gỡ qua job queue (ghim
      một revision)
- [x] Lịch sử phiên bản: xem và khôi phục
- [x] Trang có cấp cha con, đường dẫn lồng nhau, chuyển trang sang nhánh khác
- [x] Đường dẫn do backend tính; endpoint `resolve`; tự tạo chuyển hướng khi đường dẫn công khai
      đổi (cả cây con), chuyển hướng làm tay, 410 cho nội dung đã gỡ
- [x] Danh mục (cha con) và thẻ; tác giả là hồ sơ của `content`, một bài nhiều tác giả
- [x] Menu điều hướng nhiều tầng, theo ngôn ngữ, trỏ tới ID nội dung hoặc URL
- [x] Đa ngôn ngữ (vi, en): mỗi bản dịch một bản ghi, slug riêng, liên kết với nhau
- [x] SEO: meta title, meta description, ảnh chia sẻ, canonical, `noindex`; dữ liệu cho sitemap
      (kèm bản dịch cho hreflang) và feed
- [x] Xem trước bản nháp bằng token ký, có hạn
- [x] Permission: đọc nháp, viết, đăng, quản lý; người đọc công khai chỉ thấy bản đã đăng
      (endpoint công khai, tìm kiếm và cache của bước 15); `If-Match` bắt buộc
- [x] Event và audit cho mọi thay đổi, đủ dữ liệu để website làm mới cache qua webhook; tool MCP
      gọi cùng service; dọn và xuất dữ liệu cá nhân
- [x] Đăng ký trong `crates/app/src/modules.rs`; test trên cả hai database (kể cả test đồng
      thời); hướng dẫn dùng (tiếng Anh + tiếng Việt)

## 18. Tính năng AI (chủ dự án giao ngày 12/11/2026)

Tầng kết nối AI trung lập (nhiều nhà cung cấp, mặc định tắt), quyền cho AI agent, gợi ý SEO và
alt text, dịch bài, tìm theo ý nghĩa. Đề bài: [`docs/prompts/ai.md`](prompts/ai.md); khảo sát:
[`docs/research/ai.md`](research/ai.md).

- [x] Quyền cho agent: `content.delete` tách riêng, `content.write_own`, `content.publish_own`, xin
      duyệt, `ai_generated` / `ai_reviewed`, rate limiting theo API key
- [x] Tầng kết nối: trait `TextModel` / `Embedder` ở kernel, module `ai` (adapter `anthropic` và
      `openai`, client embedding, hạn mức token mỗi ngày, metrics, `/ai/status`, `autoxide ai check`)
- [x] Kiểm SEO không dùng AI; gợi ý SEO bằng AI (chỉ gợi ý, không ghi)
- [x] Gợi ý alt text cho ảnh của `media` (ảnh riêng tư chỉ gửi khi bật)
- [x] Dịch bài bằng AI vào nháp: tách mẩu có thẻ giữ chỗ, không ghi đè bản người đã sửa, báo bản dịch đã cũ
- [x] Tìm theo ý nghĩa kết hợp tìm theo chữ (RRF), chạy như nhau trên hai database; endpoint công
      khai tắt mặc định; số đo 10.000 và 100.000 đoạn
- [x] Test trên cả hai database (kể cả đồng thời, máy chủ AI giả); hướng dẫn `docs/AI.md` + `docs/AI.vi.md`

## 19. Nền chung cho dữ liệu người đọc gửi lên (core, chủ dự án giao ngày 12/11/2026)

Đề bài: `docs/prompts/forms-newsletter-comments.md`,
giai đoạn 0; khảo sát: `docs/research/forms-newsletter-comments.md`.
Mỗi mục một commit, gate xanh trên cả hai database.

- [x] Khoá ký của kernel (`AUTOXIDE_SECRET_KEY`, dẫn khoá theo mục đích; không cấu hình thì sinh
      một lần và lưu trong database)
- [x] `ClientInfo` dùng chung (IP đã giải, user agent, `Origin`, `Referer`);
      `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT`
- [x] Băm IP (gộp tiền tố rồi HMAC; dạng `bucket` theo ngày và `fingerprint`)
- [x] `Throttle` lưu trong database, dùng chung; `auth` chuyển sang dùng
- [x] Token dùng một lần trong kernel; `auth` chuyển sang dùng, hành vi không đổi
- [x] Chống spam hai pha: nhận / cách ly / từ chối; trường bẫy, token form ký, giới hạn theo IP
      và email băm, phát hiện trùng; nonce của token form làm idempotency cho người lạ
- [x] ALTCHA v2 tự viết (mặc định tắt)
- [x] `Mail` / `Mailer`: `reply_to`, header theo danh sách cho phép, lỗi vĩnh viễn / tạm thời,
      khoá chống trùng; event thất bại vĩnh viễn
- [x] `Actor` cho người lạ trên outbox
- [x] `ResourceDirectory` trung lập; `content` đăng ký resolver
- [x] `AUTOXIDE_HTTP_PUBLIC_URL`
- [x] Hợp đồng chung cho ba module: `docs/prompts/reader-input-contract.md`

## 20. Module `forms` — biểu mẫu (chủ dự án giao ngày 12/11/2026)

- [x] Định nghĩa form có phiên bản, trường theo danh sách đóng, nhãn theo ngôn ngữ
- [x] Nhận bài gửi công khai qua chống spam; máy chủ kiểm mọi trường, báo mọi lỗi một lần
- [x] Hộp thư quản trị, email báo quản trị viên, xuất CSV (chặn CSV injection)
- [x] Xoá và xuất theo email; tự xoá theo thời hạn; event không mang câu trả lời; tool MCP
- [x] Đăng ký trong `crates/app/src/modules.rs`; test trên cả hai database; hướng dẫn (EN + VI)

## 21. Module `newsletter` — bản tin email (chủ dự án giao ngày 12/11/2026)

- [x] Danh sách, người đăng ký, xác nhận hai bước (`POST`, không `GET`)
- [x] Huỷ đăng ký một chạm (RFC 8058) và trang chọn danh sách bằng token
- [x] Chiến dịch: nháp, hẹn giờ, gửi theo lô có giới hạn tốc độ, tạm dừng, tiếp tục, huỷ; không
      gửi trùng khi chạy lại
- [x] Danh sách chặn, endpoint bounce chung; thư quảng cáo theo cấu hình
- [x] Tự tạo bản tin khi `content` đăng bài (tuỳ chọn); tool MCP
- [x] Đăng ký trong `crates/app/src/modules.rs`; test trên cả hai database; hướng dẫn (EN + VI)

## 22. Module `comments` — bình luận (chủ dự án giao ngày 12/11/2026)

- [x] Bình luận theo đích bất kỳ, hai cấp; người dùng đăng nhập hoặc khách
- [x] Kiểm duyệt theo pipeline cố định; báo cáo vi phạm; cấm theo người dùng / email / IP băm
- [x] Sửa trong thời hạn (token sửa cho khách), xoá mềm giữ luồng, đếm, mở / đóng đích
- [x] Báo email khi có trả lời (chọn nhận, email đã xác minh); giữ dữ liệu theo thời hạn
- [x] Dữ liệu cá nhân; tool MCP
- [x] Đăng ký trong `crates/app/src/modules.rs`; test trên cả hai database; hướng dẫn (EN + VI)

Bổ sung (cho hỏi đáp sản phẩm của thiết kế giao diện 2):

- [x] Hỏi đáp trên `comments`: event vòng đời do module sở hữu đích khai (`Module::resource_events`, thay
      danh sách viết cứng), nhãn tác giả `seller` / `verified_buyer` qua bộ tính nhãn của kernel (tính lúc
      ghi, lưu cùng bình luận), loại đích chỉ cho tài khoản đã xác thực (điểm nối `PostingVerifier`, NĐ
      147/2024), tìm `q` đúng dấu xếp trước (`fetch_page_tiers`), số câu hỏi tách khỏi số bình luận, tool
      MCP `unanswered` / `answer`; test trên cả hai database

## 23. Đóng các giới hạn còn để lại (chủ dự án giao ngày 12/11/2026)

- [x] `comments`: tên viết trọn chữ Kirin / Hy Lạp trông như tên Latin không qua được danh sách
      tên dành riêng và luật không trùng tên (so theo dạng "khung" của chữ)
- [x] Địa chỉ client: tin proxy theo dải địa chỉ (`AUTOXIDE_HTTP_TRUSTED_PROXIES`), header chỉ
      được đọc khi kết nối đến từ proxy tin cậy
- [x] Dấu IP riêng cho từng module (không nối được người gửi giữa các module); cảnh báo lúc khởi
      động khi khoá ký nằm trong database
- [x] `newsletter`: đăng ký công khai trả lời trong cùng một khoảng thời gian dù địa chỉ ở trạng
      thái nào (việc ghi và gửi mail chạy trong job)

## 24. Sổ module cho màn hình quản lý module (chủ dự án giao ngày 12/11/2026)

Giao diện quản trị ở repo riêng; bước này chỉ làm API trong core.

- [x] `GET /api/v1/kernel/modules` và `GET /api/v1/kernel/modules/{name}` (kèm trạng thái
      migration); permission `kernel.modules.read`; tool MCP; test trên cả hai database

## 25. Rà soát bảo mật và hiệu năng toàn core (chủ dự án giao ngày 12/11/2026)

- [x] Rà soát độc lập (bốn vùng: HTTP / MCP / quyền; `auth`; lưu trữ, job, event, webhook, mail;
      hiệu năng đường nóng và index)
- [x] Kiểm lại từng phát hiện với code; sửa kèm test chạy trên cả hai database; ghi quyết định

## 26. Đóng các việc để lại của bước 25 (agent quyết)

- [x] Lệnh CLI gỡ xác thực hai bước của một tài khoản (admin duy nhất mất thiết bị)
- [x] `files`: job dọn nội dung mồ côi trong nơi lưu (như `media`)
- [x] `autoxide jobs retry` một job `webhooks.send` đã hỏng thì gửi lại thật
- [x] Đặt lại mật khẩu: trả lời trong cùng khoảng thời gian dù email có hay không (việc chạy trong job)
- [x] Đo tải (`scripts/loadtest.sh`) rồi tối ưu xác thực mỗi request nếu đo được lợi — đo: không lợi, không làm

## 27. Cửa cho người viết module, core sẵn sàng thành framework (chủ dự án giao ngày 13/11/2026)

Mượn cái hay của framework khác ([`docs/research/frameworks.md`](research/frameworks.md)).

- [x] `TestApp` trong `autoxide-testkit`: dựng module như binary trên `TestDatabase`, gọi REST và
      MCP với quyền tuỳ chọn; `notes` dùng nó; hướng dẫn (EN + VI)
- [x] Các module còn lại chuyển sang `TestApp` (một cách làm cho mỗi việc)
- [x] `cargo xtask new-module <tên>`: sinh module mới từ khuôn `notes`, qua được gate
- [x] `Module::checks` + `autoxide doctor`: kiểm cấu hình, database, migration và kiểm của module
- [x] `Module::tasks` + `autoxide task`: lệnh quản trị do module khai
- [x] Hợp đồng ổn định: danh sách public dependency, `#[non_exhaustive]` cho kiểu sẽ lớn thêm,
      chính sách deprecate API Rust; hướng dẫn viết module ở repo riêng (EN + VI)
- [x] Hàm tạo / builder cho các kiểu module đang dựng bằng literal, rồi `#[non_exhaustive]`

## 28. Dọn cấu trúc (chủ dự án giao ngày 13/11/2026)

Từ lượt rà soát kiến trúc cùng ngày: bỏ code lặp, giữ luật handler, module lớn dễ tìm.

- [x] Kiểm email một chỗ: `autoxide_kernel::email` cho `forms`, `comments`, `newsletter`; `auth`
      dùng chung phần chuẩn hoá
- [x] `content`: handler không đọc database (`describe`, `preview_entry` vào service); `cargo xtask
      check` chặn handler gọi database
- [x] `content`: gom file theo nhóm, tách `tests.rs` thành thư mục
- [x] Quy ước bố cục module (theo lớp hay theo tính năng) trong hướng dẫn viết module (EN + VI)
- [x] `kernel`: tách bộ đăng ký `Modules` khỏi `module.rs`
- [x] `crates/app`: test đầu-cuối `media_e2e` ra khỏi chỗ code của binary

## 29. Nền cho nghiệp vụ tiền (chủ dự án giao ngày 13/11/2026)

Từ lượt rà soát cùng ngày: core đã có transaction nguyên tử, event cùng transaction, idempotency
key (24 giờ), ETag / `If-Match`, job không chạy trùng, audit log chỉ thêm — nhưng chưa đủ cho
nghiệp vụ có tiền (số dư, giao dịch, phân bổ). Mọi mục thuộc core, trung lập với ngành, chạy và
có test trên cả SQLite và Postgres; test đồng thời cho mọi thứ ghi đồng thời.

- [x] Kiểm tràn số nguyên ở bản release: `[profile.release] overflow-checks = true` trong
      `Cargo.toml` gốc (hiện không khai, nên bản build thật cộng tràn `i64` sẽ âm thầm quay
      vòng). Đo lại bằng `scripts/loadtest.sh` trước và sau, ghi số đo vào quyết định
- [x] `autoxide_kernel::money`: kiểu `Money` = số nguyên `i64` đơn vị nhỏ nhất + mã tiền tệ
      ISO 4217 (kèm số chữ số thập phân của mã). Cộng, trừ, nhân với số nguyên có kiểm tràn và
      trả `Error`; cấm phép tính giữa hai loại tiền; chia / phân bổ theo tỉ lệ không mất đơn vị
      nào (100 chia 3 → 34, 33, 33); JSON và OpenAPI với `amount` là chuỗi số nguyên (client
      JavaScript làm tròn sai số lớn hơn 2⁵³) và `currency`; cách lưu chuẩn là hai cột
      `<tên>_minor` (`BIGINT`) và `<tên>_currency`
- [x] Cập nhật có điều kiện và khoá dòng thành công cụ chung của kernel, thay mẹo "chạm dòng"
      đang viết tay ở `auth` (`user/service.rs`, `role/service.rs`, `session/service.rs`),
      `forms` (`public.rs`), `comments` và `content` (`content_tree_locks`): hàm khoá một dòng tới
      hết transaction, và cách chuẩn để trừ số dư (`UPDATE … SET balance = balance - x WHERE id = ?
      AND balance >= x`, kiểm số dòng bị đổi). Test: nhiều request trừ cùng lúc trên cả hai
      database, số dư không bao giờ âm, tổng không lệch
- [x] Thử lại transaction khi xung đột tạm thời: một hàm của `Database` chạy lại transaction ghi
      có giới hạn số lần khi gặp deadlock hay xung đột (Postgres `40001`, `40P01`; SQLite bận),
      lỗi khác trả ngay. Tài liệu nói rõ phần việc bên trong phải chịu được chạy lại. Test cả
      hai nhánh
- [x] Audit log chống sửa: mỗi dòng của `audit_entry` mang mã băm của nội dung và của dòng trước
      (chuỗi băm); `autoxide doctor` kiểm chuỗi còn nguyên và báo dòng đầu tiên bị sửa. Giải
      quyết cùng việc xoá dữ liệu cá nhân (`modules/audit/src/recorder.rs` xử lý `USER_DELETED`):
      băm phần không chứa dữ liệu cá nhân, hoặc cách khác giữ được chuỗi. Có migration cho dữ
      liệu cũ
- [x] Chống trùng lệnh ở tầng nghiệp vụ: quy ước mã tham chiếu do client đặt (`reference`), duy
      nhất theo người gọi, lưu vĩnh viễn cùng bản ghi; gửi lại cùng mã thì trả kết quả cũ, cùng
      mã mà nội dung khác thì 409/422 — không dựa riêng vào idempotency key HTTP (hết hạn sau 24
      giờ). Helper trong kernel nếu đủ chung
- [x] Hướng dẫn "Nghiệp vụ có tiền" trong hướng dẫn viết module (EN + VI): dùng `Money`, thứ tự
      khoá dòng chống deadlock, cập nhật có điều kiện, thử lại khi xung đột, mã tham chiếu, event
      cùng transaction, không sửa hay xoá giao dịch mà ghi giao dịch đảo; module `notes` hay một
      test mẫu minh hoạ

Chờ chủ dự án quyết — KHÔNG làm khi chưa có quyết định ghi trong `docs/DECISIONS.md`:

- Thư viện số thập phân (vd `rust_decimal`) để tính lãi, tỉ giá, thuế với quy tắc làm tròn rõ
  ràng; chỉ dùng để tính, vẫn lưu bằng số nguyên. Thêm thư viện thì ghi `STACK.md`.
- Module sổ cái kép (`ledger`: mỗi giao dịch có bút toán nợ và có cân nhau, chỉ thêm, số dư suy ra
  từ bút toán): module nghiệp vụ mới, `CLAUDE.md` chỉ cho dựng module chủ dự án đã giao.

## 30. Ra mắt công khai (chủ dự án giao ngày 13/11/2026)

Đặc tả: `docs/steps/30-public-launch.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Đưa Autoxide tới tay người lạ: repo công khai, CI và phát hành tự động, image Docker có chứng
thực, file của một dự án mã nguồn mở, ảnh nhẹ, deploy không gián đoạn, cài được chỉ bằng README.
Không đụng code của bước 29 (trừ `media` và `kernel/src/http/health.rs`), nên làm ngay được.
Tài liệu cho người ngoài viết tiếng Anh kèm bản tiếng Việt cùng nội dung.

Nhóm A — CI và phát hành (phần cần repo công khai ở bước 50):

- [x] Agent xác nhận gitleaks quét toàn lịch sử mọi nhánh xanh và không file nào chứa tên máy chủ,
      IP, đường dẫn riêng hay thông tin cá nhân (13/11/2026); email cá nhân trong metadata commit:
      chủ dự án chọn giữ nguyên
- [x] Ba workflow có lại trigger tự chạy (`ci.yml` push lên `main` và pull request, `audit.yml`
      theo lịch, `release.yml` theo tag `vX.Y.Z`), bỏ ghi chú "TẮT tự chạy"; mọi job chỉ
      chạy khi repo công khai, riêng tư thì bỏ qua không tốn phí
- [x] `release.yml` đăng image `ghcr.io/<owner>/autoxide:X.Y.Z` và `:X.Y` cho `linux/amd64` và
      `linux/arm64` (máy build gốc, không giả lập) bằng `GITHUB_TOKEN`, kèm chứng thực nguồn gốc
      build và SBOM đã ký; `docs/DEPLOY.md` (EN + VI) có lệnh kiểm chứng thực; `docs/RELEASING.md`
      có hai đường: workflow khi công khai, phát hành từ máy khi còn riêng tư

Nhóm B — file của dự án mã nguồn mở:

- [x] `SECURITY.md` (EN + VI): phiên bản còn được vá, cách báo lỗ hổng riêng tư (bật "Private
      vulnerability reporting" của GitHub — chủ dự án bấm), thời gian phản hồi dự kiến, những gì
      không tính là lỗ hổng; README trỏ tới nó
- [x] `CONTRIBUTING.md` (EN + VI) cho người đóng góp là người: dựng môi trường, hai mức gate, luật quan trọng nhất tóm từ `CLAUDE.md` (hai database, ranh giới module, lỗi có
      `code`, test), cách viết commit và PR, license của phần đóng góp (MIT OR Apache-2.0, như
      repo); trỏ `CLAUDE.md` cho người dùng AI agent
- [x] Quy tắc ứng xử (`CODE_OF_CONDUCT.md`, theo Contributor Covenant bản mới nhất) với địa chỉ
      liên hệ do chủ dự án đặt; mẫu issue (báo lỗi: phiên bản, database, cách tái hiện; đề xuất) và
      mẫu PR (đã chạy `./gate.sh`, đã sửa EN + VI, đã thêm CHANGELOG) trong `.github/`
- [x] `cargo xtask check` hay test giữ các file trên không mất và hai bản EN / VI không lệch
      tiêu đề mục (cách làm như kiểm bản dịch i18n), để agent phiên sau không quên sửa một bên

Nhóm C — sản phẩm:

- [x] `media`: bản nhỏ WebP bên cạnh JPEG / PNG. Chọn bộ mã hoá sau khi kiểm thư viện đúng phiên
      bản ghim (kiểu nén mất dữ liệu cho ảnh chụp, có alpha cho ảnh trong suốt); website nhận được
      WebP qua API công khai (`PublicMedia`, `body_media`, `srcset`) mà client cũ không hỏng; ảnh đã
      có làm lại bằng `autoxide task media.refresh_variants`; đo dung lượng và thời gian mã hoá
      trên ảnh thử, ghi kết quả; hướng dẫn `docs/MEDIA.md` (EN + VI)
- [x] Deploy không gián đoạn: nhận tín hiệu dừng thì `/health/ready` trả 503 trong một khoảng
      cấu hình được (biến mới qua `Setting`, sinh lại `.env.example`) trước khi ngừng nhận kết nối,
      `/health/live` vẫn 200; rồi mới tới `AUTOXIDE_HTTP_SHUTDOWN_SECONDS`. Test; `docs/DEPLOY.md`
      (EN + VI)
- [x] Thử cài như người lạ: máy hay container sạch, làm đúng README tiếng Anh theo đường build từ
      mã nguồn (cả SQLite và Postgres), ghi mọi chỗ vấp rồi sửa README / `docs/DEPLOY.md` (EN + VI
      cùng commit). Thử bằng image đã đăng: bước 50

## 31. Hợp đồng API và chống hồi quy (chủ dự án giao ngày 13/11/2026)

Đặc tả: [`docs/steps/31-api-contract.md`](../steps/31-api-contract.md) — đọc cùng [`docs/steps/README.md`](../steps/README.md).

Người viết giao diện (repo riêng), nhà phát triển ngoài và AI agent dùng API không gọi sai;
hợp đồng, tài liệu và database của bản cũ không bao giờ âm thầm lệch khỏi code. Bước này sửa
`xtask`, `testkit`, `gate.sh`, tài liệu và thêm thư mục SDK — làm ngay được; riêng test nâng cấp
cần image Docker của bản cũ (bước 30). Test chạy trên cả SQLite và Postgres; thư viện chỉ cho test
khai ở `[dev-dependencies]`.

Nhóm A — hợp đồng và người gọi API:

- [x] Gate chặn thay đổi phá vỡ của `/api/v1`: so `docs/openapi.json` với bản ở tag phát
      hành gần nhất (`git show vX.Y.Z:docs/openapi.json`) và báo đỏ khi xoá endpoint hay method,
      thêm tham số hay trường bắt buộc vào request, xoá trường hay đổi kiểu trong response, bỏ
      giá trị của enum. Endpoint đã khai deprecated và quá ngày `sunset` thì được bỏ. Viết bằng
      Rust trong `xtask` (thêm lệnh), có test cho từng loại thay đổi; thông báo nói rõ chỗ nào
      phá và cách làm đúng (endpoint mới + deprecate endpoint cũ)
- [x] SDK TypeScript sinh từ `docs/openapi.json` (trong repo, không đăng npm), đủ kiểu cho
      request, response, lỗi `Problem` và pagination; gate kiểm SDK khớp hợp đồng như cách test
      đang kiểm `openapi.json`. Gate không bắt người lạ cài Node: nếu công cụ sinh cần Node thì chạy
      qua image Docker ghim phiên bản (như gitleaks) hoặc chỉ kiểm trong CI — chọn và ghi quyết định
- [x] Hướng dẫn theo tình huống (EN + VI, thư mục mới trong `docs/`): website đọc bài và ảnh
      (`srcset`, `body_media`, ETag / 304, cache), đăng nhập và làm mới token, API key cho máy,
      gọi lại an toàn bằng `Idempotency-Key`, pagination, đọc lỗi (`code`, `errors`, `Retry-After`).
      Mỗi tình huống có ví dụ `curl` và TypeScript dùng SDK
- [x] Hướng dẫn nối AI agent qua MCP (EN + VI), mở rộng đoạn ngắn trong README: tạo API key quyền
      tối thiểu cho agent, cấu hình Claude Code và client MCP khác, danh sách tool theo module và
      permission cần, giới hạn (rate limit theo API key, bản nháp chờ duyệt)
- [x] Ví dụ trong tài liệu được test: các ví dụ của hai mục trên chạy thật trên app dựng bằng
      `TestApp` trong gate (hay một lệnh `xtask` gate gọi), để tài liệu không lệch code
- [x] Hợp đồng tool MCP: `docs/mcp-tools.json` sinh từ code, `api-diff` chặn thay đổi phá vỡ của tool
      (bỏ tool, thêm tham số bắt buộc, `read_only` thành ghi…), tool cũ khai deprecated như endpoint
- [x] `cargo semver-checks` cho kernel và testkit trong quy trình phát hành: báo cáo khi còn `0.x`, chặn
      từ `1.0` hay khi công bố framework

Nhóm B — chống hồi quy:

- [x] Test nâng cấp từ bản phát hành trước: dựng database bằng image Docker của bản trước, ghi dữ
      liệu mẫu qua API của nó, rồi chạy bản hiện tại trên database đó (migration, đọc lại dữ liệu,
      vài lệnh ghi) — trên cả SQLite và Postgres; chạy trong CI và trước mỗi lần phát hành
      (`cargo xtask upgrade-test`)
- [x] Migration thật của mọi module chạy vòng up → down → up trên database trống và trên database
      có dữ liệu, trên cả hai database (hiện chỉ có test cơ chế bằng bảng mẫu,
      `crates/kernel/tests/migration.rs`)
- [x] Property test cho các bộ kiểm đầu vào: thân bài ProseMirror (`content`), slug, email
      (`autoxide_kernel::email`), con trỏ pagination, CSV chống injection, chữ và link của bình
      luận (chống XSS) — sinh đầu vào ngẫu nhiên, không panic, giữ bất biến; thêm thư viện thì ghi
      `STACK.md`
- [x] Response thật khớp hợp đồng: test HTTP qua `TestApp` kiểm mỗi response (thân và mã) khớp
      schema của endpoint đó trong `docs/openapi.json`, để tài liệu không hứa điều code không làm
- [x] Hợp đồng quyền đọc được bằng máy (đặc tả 54 mục P1): mỗi operation OpenAPI có
      `x-permissions` hay `x-public`, sinh từ một khai báo cạnh handler; `Permission` có mức rủi ro
      (`read` / `write` / `destructive` / `sensitive_data` / `money`)
- [x] Test độ phủ phân quyền trong gate: mọi operation không công khai trả 401 khi không token và
      403 khi token không có quyền; operation thiếu khai báo quyền làm gate đỏ; tool MCP `read_only` chỉ
      đòi quyền mức `read`

## 32. Dọn bố cục và việc để lại (agent đề xuất ngày 13/11/2026)

Đặc tả: `docs/steps/32-layout-cleanup.md` — đọc cùng [`docs/steps/README.md`](../steps/README.md).

Bước 29 đã merge — làm được ngay; riêng dời file của `media` làm sau khi WebP (bước 30) merge vì
cùng sửa module đó. Làm nhóm A trước: nhóm B sửa đúng
các module nhóm A dời file. Mỗi mục có test trên cả hai database và dòng CHANGELOG.

Nhóm A — bố cục:

- [x] Áp quy ước "File layout" của hướng dẫn viết module cho `newsletter`, `comments`, `media`,
      `forms`: phần service chia theo tính năng, test dài thành thư mục `tests/`; không đổi hành vi,
      đếm số test trước và sau phải bằng nhau
- [x] `kernel`: gom các file nằm phẳng trong `src/` thành nhóm (vd hợp đồng cho module: `ai`,
      `mail`, `storage`, `search`, `privacy`…), giữ nguyên đường dẫn công khai bằng `pub use` để
      module ở repo riêng không phải sửa

Nhóm B — việc nhật ký quyết định đã ghi "để sau":

- [x] `auth`: đổi email thì gửi thêm mail báo tới địa chỉ cũ (kèm cách báo "không phải tôi" — vd
      khoá phiên và đặt lại mật khẩu), để chủ tài khoản biết khi tài khoản bị chiếm (đã ghi để sau
      ở mục về xác minh email trong `docs/DECISIONS.md`); mail qua job, không làm chậm request
- [x] `auth`: quản trị viên xem và gỡ passkey của người khác (permission riêng, ghi event cho
      audit), và lệnh CLI gỡ passkey của một tài khoản cho khi admin duy nhất mất thiết bị —
      `autoxide user reset-mfa` hiện chỉ tắt TOTP, không gỡ passkey
- [x] `forms`: xuất CSV lớn bằng job ghi file vào `Storage`, trả link tải có hạn; xuất đồng bộ hiện
      tại giữ cho số bài nhỏ (cách xuất đang có: `modules/forms/src/submissions/csv.rs`)
- [x] `comments`: Markdown giới hạn (đậm, nghiêng, link, trích dẫn, code) với bộ lọc HTML chống
      XSS — thêm thư viện thì đo và ghi `STACK.md`; giữ test XSS sẵn có; chữ thường cũ hiển thị như cũ

AVIF cho ảnh thu nhỏ: đã chuyển sang bước 39, đo trước rồi mới quyết.

## 33. Nền đa khách: khách hàng, vị trí dữ liệu, mặt điều khiển

Đặc tả: `docs/steps/33-tenancy.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Thiết kế: `docs/research/business-foundation.md`, trụ 1. Bắt đầu SAU bước 31 và nhóm A của bước 32.
Làm theo ba nhóm A (nền kernel), B (chuyển 13 module, mỗi module một commit), C (vận hành) của đặc tả;
một người làm tuần tự. Mọi mục chạy và có test trên cả SQLite và Postgres, ở cả chế độ `single` và nhiều khách. Ở chế độ
`single`, `/api/v1` không đổi (gate chặn thay đổi phá vỡ của bước 31 kiểm) và bản cài cũ nâng cấp
được: migration gán mọi dữ liệu có sẵn cho khách mặc định, test nâng cấp của bước 31 phải xanh.

- [x] Mặt điều khiển: sổ khách hàng (trạng thái, khách cha), vị trí dữ liệu (`shared` /
      `dedicated`, database nào), tên miền → khách / nút; chế độ `single` mặc định (một khách,
      mặt điều khiển và dữ liệu chung một database, không cấu hình gì thêm)
- [x] Ngữ cảnh khách hàng cho mọi request: suy từ tên miền, API key, access token, header của nhân
      sự nền tảng; sổ kết nối database theo khách (mở lười, có giới hạn); extractor cho handler,
      tool MCP; thiếu ngữ cảnh ở route cần khách thì lỗi rõ
- [x] Phân loại bảng: mặt điều khiển hay cấp khách hàng; mọi bảng cấp khách hàng của 14 module có
      `tenant_id` (migration mới), khoá unique và index bắt đầu bằng nó; testkit và `cargo xtask
      check` chặn bảng cấp khách hàng thiếu `tenant_id`; sổ đối tượng nhận khách ở `resolve`,
      `resolve_many`, `children` và cache menu công khai của `menus` theo khách
- [x] Mọi truy vấn của service lọc theo khách qua một công cụ của kernel; testkit có bài **rò rỉ
      giữa khách** chạy cho mọi module (ghi ở khách A, đọc bằng người của khách B: không thấy gì)
- [x] Job, event, outbox, lịch chạy theo từng database; worker và bộ phát event duyệt mọi database
      được giao; `autoxide migrate up --all` cho cả đội database; dời một khách `shared` ↔ `dedicated`
      bằng chép dữ liệu (mở rộng `autoxide copy`)
- [x] Đo đường nóng trước và sau (`scripts/loadtest.sh`); hướng dẫn viết module (EN + VI) có quy
      tắc phân loại bảng và lọc theo khách
- [x] Mã hoá dữ liệu nhạy cảm khi lưu (dời từ bước 37 — kho secret theo khách cần nó):
      secret TOTP của MFA (hiện lưu chữ thường trong `auth`), secret ký webhook và mọi secret module cần đọc lại được — mã hoá bằng khoá nằm ngoài
      database (dẫn xuất từ `AUTOXIDE_SECRET_KEY`), có số phiên bản khoá để xoay khoá; một công cụ
      dùng chung trong `kernel`, thuật toán chuẩn (AEAD) qua thư viện đã kiểm; migration mã hoá dữ
      liệu cũ; bản backup không còn chứa các secret này ở dạng đọc được. Khi `AUTOXIDE_SECRET_KEY`
      chưa đặt thì khoá gốc nằm trong database (`kernel/src/security/secret.rs`), mã hoá không bảo vệ được
      bản backup: `autoxide doctor` và log lúc khởi động nói rõ điều đó. Ghi quyết định
- [x] Cấu hình và secret theo khách: thông tin kết nối đối tác của từng khách (cổng thanh
      toán, SMTP, hoá đơn điện tử, khoá AI) lưu mã hoá bằng cơ chế trên; module đọc qua một trait
      của kernel, không đọc biến môi trường cho thứ thuộc về khách
- [x] Mọi thứ ngoài bảng cũng theo khách: khoá file lưu trữ có tiền tố khách (khách
      `dedicated` được bucket riêng); cache trong bộ nhớ (vd cache tìm theo ý nghĩa của `content`),
      rate limiting, login throttling, idempotency key, con trỏ pagination có khách trong khoá;
      token và URL đã ký mang khách, dùng ở khách khác thì bị từ chối
- [x] Tên miền riêng của khách: xác minh quyền sở hữu bằng bản ghi DNS TXT, trạng thái tên
      miền, endpoint "có phục vụ tên miền này không" cho reverse proxy cấp chứng chỉ TLS tự động
      (vd Caddy on-demand TLS); tài liệu deploy (EN + VI)
- [x] Kiểm lại hằng ngày tên miền đã xác minh: bản ghi TXT mất 3 lần liên tiếp thì `failed` (cột đếm lần trượt,
      migration mới)
- [x] An toàn khi nhiều database: mỗi database ghi phiên bản migration của nó; database
      chưa migrate xong thì chỉ các khách trên nó nhận lỗi `tenant_maintenance` (503), các khách khác
      chạy bình thường; `migrate --all` chạy lại được từ chỗ dừng; worker chia lượt công bằng giữa
      các khách trong database chung (một khách không chiếm hết job queue)
- [x] Đối chiếu thiết kế 2: cấu hình nghiệp vụ của module theo khách (`Module::tenant_settings`
      cho `comments`, `forms`, `content`, `media`); `GET /kernel/tenants` có lọc và `expand`; API job di chuyển
      database chỉ cho nhân sự nền tảng, dry-run mặc định; tách "tạm khoá" (chặn mọi route) khỏi "chỉ đọc"
- [x] Đối chiếu đợt 2: gắn tên miền với nút; cấu hình kết nối đối tác theo nhóm `connection` với
      tên thống nhất

## 34. Tổ chức, quyền theo độ sâu, danh tính

Đặc tả: `docs/steps/34-organizations-identity.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Thiết kế: trụ 2. Bắt đầu SAU bước 33.

- [x] Cây tổ chức trong khách hàng: loại nút tự đặt, độ sâu có giới hạn, bảng tổ tiên – con cháu, dời nút (khoá
      dòng), vòng đời nút (chờ duyệt, hoạt động, tạm khoá, lưu trữ — khoá một nút thì cả nhánh ngừng ghi)
- [x] Thành viên và quyền có độ sâu `own` / `unit` / `subtree` / `tenant`: `Principal` mang quyền theo nút, công
      cụ lọc theo nhánh cho service, dữ liệu nghiệp vụ mang `org_id` (`notes` làm ví dụ), membership kể cả kế
      thừa (`memberships?inherited=true`); testkit có bài rò rỉ giữa hai nhánh anh em
- [x] Nội dung theo website và nút: `org_id` cho `content`, `media` (`forms` tuỳ chọn), quyền của chúng
      theo độ sâu; đọc công khai lọc theo website (tên miền → nút), menu và ngôn ngữ bật theo website; bộ lọc
      quản trị `owner_org`, `site`; `menus` cũng có `org_id`, `?site=` ở menu công khai và ngôn ngữ của website

- [x] Cài đặt kế thừa theo cây (múi giờ, tiền tệ, ngôn ngữ, hồ sơ thuế, chính sách) và khuôn mẫu để module áp
      cùng cách cho dữ liệu của mình (vd giá: chuỗi đặt, cửa hàng ghi đè); hồ sơ thuế, chính sách là cài
      đặt do module thuế / thương mại khai khi có
- [x] Ngôn ngữ bật theo website (cần cài đặt kế thừa ở mục trên): `content`, `menus` lấy danh sách ngôn ngữ của
      nút website thay cho cấu hình chung; đường dẫn công khai duy nhất theo website (hai cửa hàng cùng có `/about`);
      tìm theo ý nghĩa công khai lọc theo website
- [x] Đơn vị hành chính VN (module nền `address`) sau sáp nhập: tỉnh → xã / phường / đặc khu, 34 tỉnh,
      3.321 xã (QĐ 19/2025/QĐ-TTg, từ 01/7/2025), không cấp huyện, không đối chiếu địa chỉ cũ; dữ liệu chung
      (mặt điều khiển), nguồn chính thức, ghi nguồn, ngày; đơn vị có mã, tên, loại, mã cấp trên, hiệu lực từ–tới; bộ dữ liệu
      đóng gói ở `modules/address/data/vn-2025`
- [x] Dùng `address`: cập nhật bằng task khi nhà nước đổi (không sửa code); kiểu `Address` trong `api` (quốc
      gia, mã tỉnh, mã xã, dòng, kèm tên lúc ghi), kiểm xã thuộc đúng tỉnh, dùng cho nút, KYC, hồ sơ pháp lý
      (37), sổ địa chỉ người mua (44); endpoint công khai tỉnh, xã theo tỉnh, tìm không dấu, ETag / cache
- [x] Hồ sơ công khai của nút: tên hiển thị, `Address`, giờ mở cửa theo ngày và ngày đặc biệt, nhận hàng
      tại quầy, ảnh, tên miền gắn với nút; ghi qua `PATCH …/public-profile`; endpoint công khai cửa hàng theo
      tên miền (chỉ nút "hiện công khai"), ETag / cache — cho "cửa hàng gần bạn", chọn nơi nhận hàng; loại
      cửa hàng công khai trong sổ đối tượng để menu của website trỏ tới
- [x] Danh tính hai lớp: nhân sự là tài khoản toàn nền tảng (mặt điều khiển), một người làm cho nhiều khách /
      nút; người mua là tài khoản theo từng khách; API key gắn với khách và nút. Nâng cấp: tài khoản, role và
      API key có sẵn thành nhân sự của khách mặc định, giữ quyền cũ: tài khoản giữ theo từng khách, một người
      làm cho nhiều khách qua uỷ quyền / quyền vào hỗ trợ (header `Autoxide-Tenant`)
- [x] Tài khoản: xác nhận lại danh tính `POST /auth/me/reauth` thay `current_password`; ngôn ngữ, múi giờ ưa
      thích và tự đổi tên hiển thị qua `PATCH /auth/me`; bắt buộc MFA theo role; `last_login_at`
- [x] Uỷ quyền theo cây khách hàng: role ở khách cha có hiệu lực ở các khách con khi được cấp; vào ngữ cảnh
      khách con bằng cùng API; audit ghi ở cả hai phía
- [x] Đăng nhập bằng link qua email (không cần mật khẩu): token dùng một lần, hết hạn ngắn, gắn thiết bị yêu cầu
      khi được; MFA vẫn áp dụng; trả lời như nhau về thời gian dù email có hay không; tắt mặc
      định, bật bằng cấu hình
- [x] Mời người dùng qua email: quản trị viên mời kèm role định sẵn, người được mời đặt mật khẩu (hay passkey)
      qua link dùng một lần; lời mời hết hạn, thu hồi được, có event cho audit; lệnh CLI tương ứng
- [x] Nhân sự nền tảng vào dữ liệu của khách: chỉ khi có quyền vào cấp có thời hạn, ghi lý do; mọi lần
      vào ghi audit mà quản trị của khách xem được (Luật BVDLCN 2025); khách tắt được quyền vào hỗ trợ và tự thu
      hồi lần cấp còn hạn, trừ yêu cầu của cơ quan có thẩm quyền (có audit)
- [x] Tạo tài khoản từ số điện thoại đã xác thực: chuyển sang bước 45 (đặc tả 34 ghi "làm ở bước 45")

## 35. Gói, quyền dùng tính năng, hạn mức, thuê bao

Đặc tả: `docs/steps/35-plans-subscriptions.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Thiết kế: trụ 3. Bắt đầu SAU bước 34; mục tính tiền chờ `PaymentGateway` của bước 36, mục cấp phát
chờ KYC của bước 37 — làm hai mục đó sau cùng. Giá, kỳ thanh toán, hạn mức là dữ liệu, không phải code.

- [x] Module khai tính năng (`Module::features`) và hạn mức (`Module::limits`), mặc định rỗng; gói = tập module + tính năng + hạn mức + giá theo kỳ; dùng thử, gói thêm, ghi đè
      riêng cho từng khách; API và tool MCP quản trị gói
- [x] Kernel cưỡng chế theo khách: module chưa bật thì route, tool MCP, job, event của nó bị chặn
      (`module_not_enabled`); `has_feature`; hạn mức giữ chỗ / trả lại nguyên tử; số đo dùng ghi
      lại cho tính tiền; test đồng thời trên cả hai database
- [x] Vòng đời thuê bao: dùng thử → đang dùng → quá hạn (ân hạn) → tạm khoá (chỉ đọc) → huỷ (cho
      xuất dữ liệu) → xoá sau thời hạn lưu; thu hồi module giữ dữ liệu theo chính sách lưu; gia hạn
      và nhắc nợ bằng job
- [x] Tính tiền thuê bao SaaS: hoá đơn theo kỳ, đánh số tuần tự, thu qua `PaymentGateway` (bước 36)
      bằng tài khoản của nhà vận hành nền tảng (kỳ mở → `dyn Invoices`, `POST /billing-periods/{id}/pay`
      → `dyn Ledger::create_payment`, nghe `ledger.payment_succeeded` → kỳ đã trả)
- [x] Cấp phát: khách tự đăng ký (kèm KYC khi gói yêu cầu, bước 37) → tạo khách → chọn vị trí dữ
      liệu theo gói → migrate → dữ liệu mẫu → mời quản trị; lệnh CLI và API tương ứng — phần nhân sự vận
      hành: `POST /plans/provisionings`, `autoxide tenant create --plan`; khách tự đăng ký + KYC:
      `POST /plans/signups`, `POST /plans/signups/confirm`, `GET /plans/signups/{id}?token=`, định danh qua `compliance`
- [x] Đối chiếu thiết kế 2: xuất toàn bộ dữ liệu một khách bằng job khi huỷ thuê bao; `suspend` thuê bao
      cho nhân sự nền tảng; hạn mức nút đếm mọi nút trừ gốc, hạn mức theo loại nút khai riêng; thông báo
      của nền tảng tới quản trị mọi khách — đã làm: `suspend`, hạn mức nút trừ gốc, bộ lọc
      `subscription_status` / `near_limit`, xuất dữ liệu khách bằng job; thông báo nền tảng `POST /notifications/platform-notices`
      (job theo lô, in-app + email tới mọi quản trị viên), `plans` báo quản trị viên khi thuê bao quá hạn / tạm khoá / sắp chạm hạn mức
- [x] Xoá hẳn khách khi thuê bao `deleted`: `POST /kernel/tenants/{id}/erase`, bảng giữ lại khai ở
      `Module::retained_tables` (phần kế toán của bước 36); `plans` xoá khách khi hết thời hạn lưu
- [x] Hạn mức theo loại nút (`organizations.units.<loại>`, A-3.12): hạn mức chia phần `Limit::per`

## 36. Tiền, sổ cái, thuế, chứng từ

Đặc tả: `docs/steps/36-money-ledger-tax.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Thiết kế: trụ 4. Bắt đầu SAU bước 34 (làm song song với 35 được; mục tính tiền của 35 dùng cổng
thanh toán của bước này). Core không bao giờ tự giữ tiền.

- [x] Số thập phân `rust_decimal` cho tính toán (ghi `STACK.md`), quy tắc làm tròn theo từng chỗ
      dùng, chuyển qua lại với `Money` không mất đơn vị
- [x] Module `ledger`: tài khoản theo khách / nút / người bán, bút toán nợ = có, chỉ thêm, đảo
      bút toán để sửa, số dư suy từ bút toán, khoá dòng khi ghi đồng thời; test đồng thời trên cả
      hai database (kèm kỳ tháng, khoá sổ, chuỗi băm, doctor `ledger.chain` / `ledger.balances`)
- [x] Trait `PaymentGateway`, `PayoutGateway` trong kernel (như `TextModel`); nhận webhook của đối
      tác: kiểm chữ ký, ghi nguyên văn, xử lý qua job, không trùng (mã tham chiếu); đối soát
      định kỳ sổ cái với sao kê đối tác; một bộ cài đặt giả cho test (`PayoutGateway` đi cùng
      mục chi trả)
- [x] Ba chế độ dòng tiền theo khách / sàn: tự thu, thu hộ qua đối tác, chia tại cổng — mỗi chế độ
      sinh đúng bút toán (phải trả người bán, phí, thuế khấu trừ, tạm giữ tới hết hạn đổi trả):
      `Ledger::settle`, `ledger_holds`, chi trả qua `PayoutGateway`; đối tác chi hộ thật chưa có (chỉ bản giả)
- [x] Engine thuế: nhóm hàng hoá, biểu thuế theo vùng thuế với ngày hiệu lực, giá gồm / chưa gồm
      thuế, hồ sơ thuế người bán, thuế khấu trừ thay; ảnh chụp thuế suất trên từng dòng chứng từ;
      gói dữ liệu "vn" (GTGT, mức giảm tạm thời, thuế tiêu thụ đặc biệt, tỉ lệ khấu trừ hộ kinh
      doanh) cập nhật bằng CLI / API; `autoxide doctor` cảnh báo thuế suất sắp hết hạn
- [x] Chứng từ: đánh số tuần tự không nhảy số theo phạm vi (khách / người bán / năm / ký hiệu), an
      toàn đồng thời; trait `EInvoiceProvider` cho hoá đơn điện tử; phát hành thay người bán khi
      được uỷ quyền (module `invoices`)
- [x] Lưu trữ và khoá sổ kế toán: chứng từ, sổ cái, hoá đơn giữ ít nhất 10 năm (Luật Kế
      toán 88/2015, Điều 41; NĐ 174/2016) — xoá khách hay yêu cầu xoá dữ liệu cá nhân thì phần kế
      toán được giữ lại (lưu trữ / xuất ra), phần còn lại xoá; khoá sổ theo kỳ (kỳ đã khoá không
      nhận bút toán, sửa bằng bút toán ở kỳ mở) — khoá sổ và giữ bảng `ledger_*`; bản lưu trữ
      `POST /invoices/archives` ngoài thư mục khách, job `invoices.purge_expired` ẩn danh người mua / xoá chứng từ
      quá hạn của khách đã xoá, không chạm chứng từ còn hạn (cần đối chiếu văn bản gốc)
- [x] Hoá đơn khởi tạo từ máy tính tiền: `EInvoiceProvider` hỗ trợ cả loại này cho bán lẻ
      tại quầy (NĐ 123/2020 sửa bởi NĐ 70/2025: hộ kinh doanh doanh thu từ 1 tỷ đồng / năm từ
      01/6/2025; ngưỡng theo lộ trình — để dạng dữ liệu, cần đối chiếu văn bản mới nhất)
- [x] Chuyển khoản VietQR tự khớp: sinh mã QR theo chuẩn VietQR với nội dung mang mã tham
      chiếu, nhận biến động số dư qua trait `BankFeed` (ngân hàng hay dịch vụ đọc sao kê), khớp tự
      động theo mã và số tiền, sai lệch vào hàng chờ xử lý tay; tiền vào thẳng tài khoản của người
      bán / khách (chế độ tự thu); nguồn biến động thật (ngân hàng, Casso / SePay…) cần hợp
      đồng và khoá, hiện chỉ có `FakeBankFeed`
- [x] Tỉ giá có ngày hiệu lực theo cặp tiền (nhập tay hay lấy từ nguồn qua trait); chứng từ ngoại tệ
      lưu ảnh chụp tỉ giá; báo cáo gộp nhiều tiền tệ (bước 38) dùng bảng này: `ledger_fx_rates`,
      `Ledger::exchange_rate`, `ExchangeRateSource` (chỉ bản giả), bút toán và chứng từ ngoại tệ giữ tỉ giá
- [x] Mẫu in chứng từ (hoá đơn bán lẻ, phiếu giao hàng, phiếu nhập, phiếu thu): mẫu theo khách và
      i18n, xuất HTML và PDF — chọn thư viện sau khi kiểm, ghi `STACK.md` — chọn `minijinja` (PDF bố
      cục cố định bằng `krilla`, `Invoices::render`)
- [x] Xuất dữ liệu kế toán: sổ nhật ký chung và chứng từ theo kỳ ra CSV / Excel theo định dạng nhập
      của phần mềm kế toán phổ biến, để kế toán của khách không nhập lại tay: `generic_journal`,
      `vn_double_entry`, `generic_documents`; mẫu nhập riêng của MISA / Fast chưa đối chiếu được (cần kiểm)
- [x] Đối chiếu thiết kế 2: một bộ tên tài khoản, một cơ chế tạm giữ (`ledger_holds`), một
      hạn thanh toán cho cả VietQR; `cod_remittance` (COD không về tài khoản nhà vận hành sàn); mã số thuế 12
      số (TT 86/2024 — cần đối chiếu); `GET /ledger/entries?source_module&source_id`; phí sàn tách GTGT,
      khấu trừ thay chỉ cho hộ / cá nhân (NĐ 117/2025 — cần đối chiếu)
- [x] Đối chiếu đợt 2: `sealed_at` và số đếm niêm phong theo kỳ; `Ledger::balances` theo nhiều đối tượng (công
      nợ nhà cung cấp)

## 37. Tuân thủ pháp luật Việt Nam

Đặc tả: `docs/steps/37-compliance.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Thiết kế: trụ 5 và mục 4 (đăng ký Bộ Công Thương). Bắt đầu SAU bước 34. Mỗi mục ghi căn cứ pháp lý
trong quyết định của nó; quy định hay đổi để dạng dữ liệu có ngày hiệu lực.

- [x] Định danh (KYC): hồ sơ cá nhân / tổ chức, `IdentityVerifier` (VNeID qua nhà cung cấp, eKYC), trạng thái,
      hạn, `needs_info`, lưu tối thiểu (kết quả, mã tham chiếu; hạn chế ảnh giấy tờ, sinh trắc học); người bán,
      livestream, tiếp thị liên kết chưa xác thực bị chặn bán / phát (Luật TMĐT 122/2025 Điều 17, từ 01/7/2026)
      — module `compliance`: `dyn KycGate`, quy tắc `kyc.required_activities` là dữ liệu có ngày hiệu lực;
      nhà cung cấp thật (VNeID / eKYC) là module riêng cắm `IdentityVerifier`, hiện chỉ có bản giả
- [x] Hồ sơ pháp lý website và logo Bộ Công Thương: hồ sơ chủ sở hữu theo khách và theo người bán; loại website
      theo tên miền (bán hàng → thông báo, logo xanh; sàn / trung gian → đăng ký, logo đỏ); danh sách kiểm là dữ
      liệu có phiên bản, API và `autoxide doctor` báo thứ còn thiếu: `/legal-profiles`, `/websites`, trang gắn
      website, quy tắc `moit.checklist.sales|platform`, `ComplianceFacts` / `LegalProfiles`, `compliance.moit_readiness`
- [x] Bộ hồ sơ Bộ Công Thương: xuất bộ hồ sơ (dữ liệu tờ khai, nháp đề án, quy chế); lưu trạng thái và đoạn mã
      logo, endpoint công khai trả về cho giao diện; đối chiếu "bán trước khi thông báo website" bị cấm hay bị
      phạt rồi mới chọn chặn hay nhãn (A-3.5): `/websites/{id}/dossier`, `/websites/{id}/status` (đoạn mã logo
      đọc chặt, dựng lại), `/public/badge`, `/public/owner`: nhãn, không chặn (cần đối chiếu văn bản gốc)
- [x] Trang bắt buộc có mẫu (`content`): thông tin chủ sở hữu, chính sách dữ liệu cá nhân, đổi trả, vận chuyển,
      thanh toán, kiểm hàng, giải quyết khiếu nại, điều khoản; sàn thêm quy chế, mẫu hợp đồng với người bán,
      thông tin người bán trên trang sản phẩm (EN + VI, ghi rõ cần người có chuyên môn pháp lý duyệt)
: `GET /content/templates`, `POST /content/templates/{key}/drafts` (biến từ `LegalProfiles` của
      `compliance`, bộ dựng mẫu của kernel, chỉ vào text node), `content::api::PublishedEntries` (chưa có bên dùng)
- [x] Báo vi phạm sở hữu trí tuệ / hàng giả: tiếp nhận → ẩn → phản hồi của người bị báo → quyết định, có hạn xử
      lý, lưu vết; kênh khiếu nại của sàn; cung cấp thông tin người bán khi cơ quan có thẩm quyền yêu cầu (có
      audit): `/cases` (+ `/restrict`, `/restore`, `/decision`, `/close`), `/respondent/cases`, `/public/reports`,
      `/public/cases/{id}`, `/disclosures`; quy tắc `cases.deadlines` (ngày làm việc), lịch `compliance.case_deadlines`; ẩn đích qua
      hợp đồng kernel `autoxide_kernel::moderation` (`content` trả 451, `comments` ẩn); chưa gửi thư cho bên bị phản ánh
- [x] Xác thực tài khoản đăng nội dung (NĐ 147/2024): cờ "đã xác thực số điện thoại / định danh", khách bật cho
      bình luận, đánh giá, livestream; mã một lần qua `SmsSender` (SMS brandname) + bản giả; đăng ký
      `PostingVerifier` cho `comments` (`AUTOXIDE_COMMENTS_VERIFIED_ONLY_TYPES`) dùng trạng thái thật
: `/me/verification`, `/me/phone-verifications` (+ `/confirm`), `DELETE /me/phone`, `PostingGate` /
      `AccountVerification`, mức định danh đọc từ KYC; chưa có bộ nối SMS brandname thật (chỉ bản giả)
- [x] Dữ liệu cá nhân (Luật 91/2025, NĐ 356/2025): sổ căn cứ xử lý / đồng ý theo mục đích; thời hạn lưu theo
      loại dữ liệu; nơi lưu theo khách (chọn lưu tại VN); sự cố có mốc 72 giờ từ khi phát hiện trong sổ tay vận
      hành, kèm bản nháp thông báo; sổ yêu cầu của chủ thể qua kênh khác, hạn là dữ liệu (cần đối chiếu)
: `/purposes`, `/retention` (`Module::retention` + `RetentionCatalog` ở kernel), `/processing-register`,
      `/residency` (cột kernel, `autoxide placement country`, `tenant_residency_violation` khi đặt / dời), `/incidents`
      (nhắc 15 phút, bản nháp), `/subject-requests` (+ `/fulfil`); xoá tài khoản xoá số điện thoại, bản xuất có phần
      `compliance`; `audit`, `webhooks`, `newsletter` cũng khai `Module::retention` (18/11)
- [x] Văn bản pháp lý có phiên bản (Luật Giao dịch điện tử 20/2023): điều khoản, chính sách dữ liệu cá
      nhân, quy chế sàn, hợp đồng người bán, điều kiện giao dịch chung — số phiên bản, ngày hiệu lực; ai chấp
      nhận bản nào, lúc nào, kênh nào; chấp nhận lại khi cần; số người chấp nhận theo phiên bản — `compliance`
: bản đã đăng không đổi, SHA-256 của bản chấp nhận, `dyn AcceptanceGate`
- [x] Bảo vệ người tiêu dùng (Luật 19/2023/QH15 + NĐ 55/2024, từ 01/7/2024): nền tảng không chặn, không
      ẩn đánh giá trái quy định; minh bạch điều kiện giao dịch chung; kênh tiếp nhận và hạn xử lý khiếu nại của
      người tiêu dùng — cần đối chiếu văn bản gốc từng điều: `ModerationPolicy` + `moderation.hide_reasons`,
      `/public/moderation-reasons`, `/public/complaints` (gửi + kênh), vụ việc `consumer_complaint`; bước 45 dùng cho đánh giá
- [x] Gắn nhãn nội dung do AI tạo (Luật Trí tuệ nhân tạo 134/2025/QH15, từ 01/3/2026, và nghị định hướng
      dẫn — cần đối chiếu): nội dung tạo hay sửa từ gợi ý AI mang `ai_assisted`, API trả về để giao diện gắn
      nhãn khi công khai: `content` `ai_assisted` (bỏ nhãn cần `content.publish`), `media` `alt_ai_assisted`, trả ở
      API quản trị, xem trước, công khai và MCP
- [x] Module nền `notifications`: kênh email, SMS, Zalo ZNS (trait), web push, đẩy di động, trong ứng
      dụng; mẫu theo i18n và theo khách; tuỳ chọn nhận của người dùng; hộp thư, nhật ký gửi, REST + MCP — bộ gửi ZNS,
      web push (VAPID) và đẩy di động (FCM / APNs) mới có trait ở kernel và bản giả ở testkit (bộ nối thật cần khoá của
      nhà cung cấp — hỏi chủ dự án khi làm); `newsletter` trên sổ đồng ý chung và mẫu động: mục dưới;
      (thấp) báo cáo đã lưu và lịch gửi qua email (A-b10) dời sang bước 51 / 38 vì cần phần xuất chung
- [x] Tách tin giao dịch và tin quảng cáo (NĐ 91/2020 — cần đối chiếu bản thay thế đang dự thảo): tin quảng cáo
      chỉ gửi khi đã đồng ý trước (kiểm lại ngay trước khi gửi), rút đồng ý là huỷ tin đang chờ; khung giờ gửi và nhãn
      `QC` là quy tắc có ngày hiệu lực (`notifications.send_windows`, `notifications.marketing_labels`); chỉ một tin
      mời đăng ký đầu tiên; email quảng cáo có `List-Unsubscribe` và link rút đồng ý
- [x] Mẫu mail, thông báo khách tự soạn: bộ dựng mẫu an toàn ở kernel (biến, điều kiện, vòng lặp, giới
      hạn chạy, luôn thoát HTML, kiểm biến theo schema khi lưu); mail HTML khung MJML có thương hiệu khách + bản
      chữ thuần; nháp / xuất bản / quay lại, xem trước, gửi thử tới chính người gọi; `newsletter` cá nhân hoá
      — bộ dựng mẫu ở kernel: `/templates/{kind}/{channel}/{locale}/draft|publish|versions|rollback|published|
      preview|test-send`, `/kinds/{kind}/schema`, `/branding`, khung MJML (`mrml`) cho mọi email: `newsletter` trên sổ
      đồng ý chung (`ledger_state`, lịch `newsletter.backfill_consents`, hỏi sổ mỗi lô), chiến dịch `format = template`
- [x] Mã theo dõi quảng cáo và đồng ý cookie: nhà cung cấp cho sẵn (GA4, GTM, Google Ads, Meta, TikTok,
      Zalo), khách chỉ điền mã ID; banner đồng ý theo nhóm, từ chối dễ như đồng ý, không tải gì trước khi đồng ý;
      bằng chứng đồng ý ẩn danh; nhà cung cấp tự vào danh sách bên nhận dữ liệu; tải sau, không chặn hiển thị
: `/tracking-tags`, `/cookie-settings/{org_id}`, `/public/consent-config` (chỉ trả mã của nhóm đã đồng ý),
      `/public/cookie-consents`; gắn vào `/public/site` khi bước 67 có `SiteExtensions`
- [x] Kênh đẩy cho ứng dụng di động: trait `MobilePushSender` (Firebase / Apple là module riêng, cần
      khoá — dừng lại hỏi), token thiết bị mã hoá, cùng luật đồng ý và khung giờ như web push:
      `GET|POST /me/device-tokens`, `DELETE /me/device-tokens/{id}`, tool `list_my_devices`, token mất / bị từ chối xoá
      ngay, lỗi 10 lần liên tiếp xoá; chưa có bộ nối FCM / APNs thật (cần khoá của nhà cung cấp)

## 38. Cây khách hàng xuyên database và báo cáo gộp

Đặc tả: `docs/steps/38-cross-database-reporting.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Thiết kế: trụ 2, phần xuyên database. Bắt đầu SAU bước 34 và 36 (báo cáo gộp cần số liệu tiền).

- [x] Kho báo cáo gộp: event của các khách con đổ về khách cha (hay một database báo cáo) gần thời
      gian thực, mang `tenant_id`, `org_id`; báo cáo gộp nhiều cửa hàng, nhiều tiền tệ; người có quyền
      ở cha mới xem — xong (18/11): kernel `report` + `Module::facts`, module
      `reporting` (rút ở database nguồn, lịch đẩy lên kho ở database của khách gốc, cộng dồn ngày, dọn),
      `invoices` / `ledger` khai số liệu, `/api/v1/reporting/*` + tool MCP, phạm vi theo cây khách và cây tổ chức,
      quy đổi theo tỉ giá của người xem; test cha / con khác database trên cả hai database
- [x] Cha thao tác trên con: vào ngữ cảnh con bằng cùng API (uỷ quyền của bước 34); job phân phối dữ
      liệu cha → con (vd danh mục, bảng giá) gọi service của con, chạy lại được, không trùng — xong (18/11): test đầu-cuối uỷ quyền vào con có database riêng (audit hai phía, thu hồi);
      kernel `tenancy::distribution` (`Distributor`, `DistributionApply`, `distribution_migration`) với module mẫu
- [x] Tách một nhánh tổ chức thành khách riêng (database riêng) và gộp ngược lại, giữ ID và lịch sử;
      test trên cả hai database — xong (18/11): kernel `tenancy::relocate` (chính sách theo
      bảng `Module::relocation` cho mọi module, kế hoạch / dry-run với xung đột tham chiếu và unique, chép có lọc + đổi
      `tenant_id` giữ khoá chính, trạng thái chạy lại được, chuyển mặt điều khiển, dọn, file theo khách), audit ghi lại vào
      chuỗi của đích, `reporting.rehome`, CLI `autoxide tenant split|merge|relocation-status`; test khứ hồi so mọi bảng
- [x] Đối chiếu thiết kế 2: tách / gộp khách qua API chỉ cho nhân sự nền tảng, khách chỉ gửi yêu cầu — xong
      (18/11): `POST /api/v1/kernel/relocations` (dry-run mặc định, job) +
      `GET …/{id}`; khách gửi `POST /api/v1/kernel/tenant/relocation-requests`, yêu cầu vào hộp việc của nhân sự nền tảng
- [x] Khách thử nghiệm (sandbox): sao cấu hình không sao dữ liệu cá nhân, đối tác buộc dùng bộ giả, mail
      chỉ tới nhân viên, `noindex`, tự hết hạn; đẩy trang / theme / mẫu / luật sang khách thật thành bản nháp
      — xong (19/11): phần nền (18/11: cột `kernel_tenants`, tạo / gia hạn / xoá / hết hạn,
      hạn mức, uỷ quyền vào sandbox, header `Autoxide-Sandbox` + `noindex`); cách ly xong (19/11,
kernel bọc hợp đồng đối tác lúc công bố → bộ giả, mail chỉ tới nhân viên,
      webhook theo `kernel.sandbox.webhook_urls`, hộp thư giả `kernel_sandbox_messages` + REST / MCP); sao / đẩy xong
      (19/11: `Module::sandbox_copy` / `promotable`, bảng nối `kernel_sandbox_links`,
      sao cài đặt / role / trang / mẫu thông báo, `POST …/sandboxes/{id}/promote` thành bản nháp); tài liệu
      `docs/guides/sandbox.md` (+ `.vi`) và mục sandbox của `docs/MODULE_GUIDE.md` (+ `.vi`)
- [x] Nhóm nút ngoài cây cho báo cáo: nhóm tự do của `organizations`, nhóm không cấp quyền — xong (18/11): bảng, REST `/api/v1/organizations/groups…`, tool MCP, event, `OrgGroups`; `reporting` nhận
      `group_ids` / `group_by=group`, giao với phạm vi, `excluded_org_count`

## 40. Năng lực còn thiếu của core (agent đề xuất; số cũ 34)

Đặc tả: `docs/steps/40-core-capabilities.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

So với những gì một lõi backend hiện đại thường có sẵn, core còn thiếu sáu năng lực chung, không
gắn với ngành nào. Header bảo mật và MCP đầy đủ hơn không phụ thuộc nền đa khách: làm được ngay.
Bốn mục còn lại (OIDC, tải thẳng lên S3, SSE, rate limit) bắt đầu SAU bước 34 vì phải theo khách hàng
và tổ chức. Endpoint mới có OpenAPI và tool MCP
tương ứng; thêm thư viện thì kiểm đúng phiên bản và ghi `STACK.md`; mọi mục chạy và có test trên
cả SQLite và Postgres.

- [x] Đăng nhập qua nhà cung cấp danh tính theo OpenID Connect (Google, Microsoft, GitHub qua
      OAuth 2.0, và một nhà cung cấp OIDC bất kỳ khai bằng cấu hình): PKCE, kiểm `state` / `nonce`,
      kiểm chữ ký `id_token` qua JWKS; liên kết với tài khoản sẵn có theo email đã xác minh, không
      tự gộp khi email chưa xác minh; MFA của Autoxide vẫn áp dụng; tắt mặc định, bật bằng cấu hình —
      `auth_oidc_provider` theo khách (quản trị `/auth/oidc-providers`, `auth.oidc.manage`), `/auth/oidc/{slug}/start` +
      `/callback`, `/auth/me/identities…`; `id_token` kiểm bằng `ring` (RS256) + `p256` (ES256), JWKS cache + tải lại khi
      `kid` lạ tối đa mỗi phút; SSRF qua `autoxide_kernel::net`; `AUTOXIDE_AUTH_OIDC`
- [x] Tải file lớn thẳng lên nơi lưu: khi nơi lưu là S3, cấp link tải lên ký sẵn có hạn và giới hạn
      cỡ / loại, rồi một lệnh xác nhận kiểm file (cỡ, loại thật, hash) trước khi ghi bản ghi; nơi
      lưu là ổ đĩa thì đi qua máy chủ như cũ. Một trait trong `Storage`, `files` và `media` dùng
      chung; file tải lên mà không xác nhận được dọn bằng job — `Storage::{presign_upload, head}`,
      `autoxide_kernel::upload` (`<module>_uploads`), `POST /files/uploads` + `/complete`, `/media/uploads` + `/complete`,
      4 tool MCP, job dọn mỗi giờ; ký `content-type` + checksum (không ký được `content-length`), xác nhận luôn đọc lại;
      loại thật kiểm ở `media`, `files` giữ loại khai như tải qua máy chủ
- [x] Header bảo mật chung cho mọi response của API (`X-Content-Type-Options: nosniff`,
      `Referrer-Policy`, `X-Frame-Options` hay `frame-ancestors`, HSTS khi cấu hình chạy sau
      HTTPS, CSP chặt cho trang tài liệu API): một lớp trong `kernel/src/http/`, cấu hình được,
      có test; hai endpoint trả file đang tự đặt header thì dùng chung lớp này
- [x] Đẩy event theo thời gian thực bằng Server-Sent Events — stream event do module phát, KHÔNG
      tự đẩy mọi thay đổi của bảng ("realtime theo bảng" mà `docs/research/frameworks.md` đã không
      mượn); ghi quyết định nêu khác biệt đó. Một endpoint stream các event mà người
      gọi có permission được xem (lọc theo tên event và theo quyền đọc bản ghi), nối lại bằng
      `Last-Event-ID` không mất event trong khoảng giữ, giới hạn số kết nối; chạy đúng khi nhiều
      máy chủ (đọc từ bảng event, không chỉ từ bộ nhớ một tiến trình) — `GET /api/v1/kernel/events/stream`, `EventInfo::streamable`, `StreamHub` hỏi bảng
      event lùi `GRACE` 5 s; quyền hẹp hơn khách chỉ nhận việc của mình (event chưa có `org_id`); không có tool MCP
- [x] MCP đầy đủ hơn: resources (vd tài liệu của module, schema một loại bản ghi), prompts mẫu cho
      việc hay làm (viết nháp bài, kiểm duyệt bình luận) do module khai qua `Module`, kèm cài đặt
      mặc định rỗng; một trang mô tả cho agent tự khám phá API (vd `/llms.txt` trỏ tới
      OpenAPI, MCP và hướng dẫn), sinh từ code để không lệch — `Module::{mcp_resources, prompts,
      description}`, lọc theo permission như tool; resource của kernel / `content` / `comments`, prompt
      `content.draft_post`, `comments.moderate_queue`; `/llms.txt` + `autoxide://kernel/llms.txt`
- [x] Rate limit đúng khi chạy nhiều máy chủ: giới hạn theo API key (và tuỳ chọn theo địa chỉ) đếm
      chung qua database như `throttle` hay một cách khác chạy trên cả hai database; đo
      chi phí mỗi request trước và sau; giữ đếm trong bộ nhớ làm mặc định nếu đo thấy đắt, ghi
      quyết định — `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` (bảng `kernel_throttle`, `Throttle::take` theo
      lô burst / 4, khoá theo khách); đo: tới −11% req/s, +22% p95 → `memory` vẫn mặc định; IP vẫn trong
      bộ nhớ
- [x] Bộ máy tìm kiếm thay được: trait `SearchBackend`, mặc định chạy trong database (bảng
      `kernel_search_docs`, đúng dấu xếp trước), backend ngoài (Meilisearch, Typesense…) cắm vào không sửa
      module; module khai loại tài liệu tìm được; lọc theo khách và nút trong backend; lệnh dựng lại chỉ mục —
      `autoxide_kernel::search::{SearchBackend, SearchIndex, DatabaseSearch}`, `context.search_documents` /
      `search_backend`, job `kernel.search_sync` xếp cùng transaction, `autoxide task kernel.reindex`,
      `AUTOXIDE_SEARCH_BACKEND`; tìm xuyên phân hệ bước 51 giữ nguyên

## Chuyển từ lộ trình ngày 02/12/2026

### G1 — Phạm vi và hợp đồng 1.0

- [x] Hợp đồng `Module` một cách làm cho mỗi việc: gom 49 hàm của trait và ~50 hàm đăng ký của `StartContext` thành một
      cách khai báo (manifest hay trait con theo nhóm), mỗi khái niệm một đường đăng ký; giữ đường cũ `#[deprecated]` tới khi
      mọi module đã chuyển; gỡ `TenantContext::legacy_default`
      - [x] `Manifest` (builder, khái niệm thử nghiệm sau `Manifest::unstable`), đăng ký trong `start` (`subscribe`,
            `routes`, `tools`, `job`, `task`, `check`, `prompt`, `mcp_resource`, `client_config`, `seed_tenant`,
            `sample_data`, `sandbox_copy`), `StartContext::kernel::<H>()`; `notes` chuyển làm mẫu; luật
            `module-contract-legacy` (baseline 38 module) và `module-contract-mixed`; gỡ `legacy_default`

      - [x] `contribute::<dyn Trait>` thay ~20 hàm đăng ký riêng của `StartContext` (`work_source`, `personal_data`…) và
            `seed_tenant`/`sample_data`/`sandbox_copy`, hook của `relocation` — **làm trước khi chuyển cụm module đầu
            tiên**; đăng ký có khoá (`resource_type`, `badge_source`…) giữ lệnh riêng,
            getter và hàm đăng ký cũ đếm bằng luật `start-context-legacy`
      - [x] Gỡ hàm cũ của trait `Module` và getter / hàm đăng ký cũ của `StartContext` (trước 1.0 gỡ thẳng, không
            `#[deprecated]`): (1) kernel đọc `manifest()` và phần đăng ký trong `start` (`Loaded`); (2) module nội bộ
            `kernel` / `antispam` và mọi module thử chuyển sang manifest — phần đăng ký của `kernel` cần mọi module đã
            khởi động đi qua `StartContext::when_storage_known`; (3) trait chỉ còn `manifest` (bắt buộc), `configure`,
            `start`, `dormant`; gỡ bộ chuyển, `Manifest::legacy`, trường `declared`, kiểm "trộn", getter / hàm đăng ký
            cũ (công khai), `Relocation::on_switch`, luật `module-contract-legacy` / `module-contract-mixed` /
            `start-context-legacy`. Kèm: `StartContext::routes` lần hai trùng route / webhook → lỗi khởi động;
            `Routes::merge` giữ webhook; `Manifest::migrations` nhận closure; đóng góp một-mỗi-module hai lần → lỗi.
            OpenAPI / bảng tool MCP không đổi (`regen --check`); kiểm độc lập bước 1 và module `kernel`
- [x] Hai hạng hợp đồng: kernel tách lõi ổn định khỏi phần thử nghiệm (hoá đơn điện tử, ZNS, thoại, khối trang, phân tích,
      `bench_seed`… sau feature hay mô-đun `unstable`); module gắn nhãn hạng; `docs/COMPATIBILITY.md` (EN + VI) nói rõ hạng
      nào được cam kết gì
      - [x] `docs/COMPATIBILITY.md` (EN + VI): ba hạng của Rust API và cam kết của từng hạng; hạng module đã có từ bước 70
            (`Stability`, `docs/MODULES.md`)
      - [x] Feature `unstable` + đường `autoxide_kernel::unstable::…`, `bench_seed` sang testkit, semver-checks chạy feature
            mặc định, luật `stable-signatures` (PR 6 của `docs/research/kernel-contract-1-0.md`) — #683; luật `stable-signatures`, `stable-signatures-unstable`,
            `module-api-tier`; địa chỉ API của bộ nối nhà cung cấp chỉ `https` (http chỉ loopback, `provider::api_base_url`)
- [x] `#[non_exhaustive]` cho enum và struct công khai sẽ còn lớn thêm (kernel, testkit, `api` của module); mọi `#[deprecated]`
      viết tiếng Anh, nêu cái thay thế
      - [x] Phần hợp đồng module: `Manifest` và `UnstableManifest` (không trường công khai, thêm trường không phá vỡ),
            `KernelHandle` niêm phong, `#[non_exhaustive]` cho `Stability`, `SelectionError`, `InactiveModule`, `DormantModule`; `#[deprecated]`
            tiếng Việt duy nhất (`legacy_default`) đã gỡ
      - [x] Phần còn lại cùng luật `exhaustive` (danh sách ngoại lệ) và `deprecated-note` (PR 6) — #682; enum quyết định
            quyền, tiền, thuế, chứng từ giữ exhaustive có chủ ý
- [x] Cách ly khách khi chạy, không chỉ lint đọc mã nguồn: lớp kết nối gắn khách (hay row-level security tuỳ chọn trên
      Postgres) chặn truy vấn thiếu `tenant_id`; khách của request chưa xác thực không lấy từ gợi ý chưa kiểm cho việc
      tính hạn mức. **Xong:** chốt chặn lúc chạy trên mọi câu của handle theo khách (bộ dựng, `sql`, cầu SeaORM), cả hai
      database, sổ bảng = mọi bảng có `tenant_id` trong schema; hạn mức chỉ nhận `SignedInTenant`

      - [ ] Truy vấn còn đi đường cũ `TenantContext::database()` (đa số module) chưa qua chốt: vào phạm vi khi cụm của
            module chuyển sang `db`; tới lúc đó lint `tenant-scope` vẫn canh
- [x] Hợp nhất hai hệ cài đặt theo khách (cài đặt khách của kernel và cài đặt theo cây của `organizations`): một hệ, kiểm
      chéo lúc lưu, có cache. **Xong:** `SettingSystem` của kernel — hai phạm vi, một cache, luật chéo `SettingRule` chạy
      trong transaction sau khoá theo khách; `organizations` cắm kho giá trị vào
- [x] Event: một module lỗi chặn các module nhận sau. `Dispatcher::deliver` (`crates/kernel/src/event/dispatcher.rs`) giao
      một event cho mọi bên đăng ký khớp tên theo thứ tự đăng ký và dừng ở bên đầu tiên trả lỗi (hay panic, hay cả lượt
      quá `DELIVERY_TIMEOUT`); cả event bị đánh dấu lỗi và thử lại với backoff từ bên đầu tiên — bên đã nhận rồi nhận lại, bên sau chưa nhận gì. Sau `MAX_ATTEMPTS` lần event thành hỏng hẳn (bên sau không bao giờ nhận), riêng
      `auth.user_deleted` thử lại mỗi giờ mãi mãi. Cân nhắc ghi trạng thái giao theo từng bên nhận (bảng con của
      outbox hay cột theo module), để thử lại chỉ bên lỗi và bên khác không phải chờ. **Xong:** bảng
      `kernel_event_deliveries` giữ lần giao của riêng bên lỗi, bên khác nhận ngay

### G2 — Không để thư viện níu chân

- [x] Sửa `docs/COMPATIBILITY.md`, `docs/MODULE_GUIDE.md` (EN + VI) theo quyết định: bỏ "thư viện đổi bản lớn thì
      Autoxide đổi bản lớn"
- [x] Quyết định thiết kế lớp của kernel cho: truy vấn và entity, route và schema API, kiểm đầu vào, migration; nêu kiểu nào
      bọc, kiểu nào để thư viện, đường chuyển (bảng bốn vùng, thứ tự bảy cụm module)
- [x] Chặn 1.0: gỡ cầu tạm `ConnectionTrait` trên handle của `db` và `TenantContext::database()` thô (02/12/2026): hai
      `impl ConnectionTrait` của `Read`/`Tx` gỡ, handle có `impl Executor` riêng (câu của kernel trên handle vẫn qua
      chốt chặn khách như trước); `fetch_page*`, `total_of`, mô-đun `rows`, `TenantContext::database()` thành nội bộ
      kernel (công khai chỉ khi bật feature `testing` cho test); baseline `raw-database` rỗng; gate `stable-signatures`
      kiểm chữ ký hạng ổn định
- [x] Chuyển nốt `invoices` (kể cả `documents.rs`), `plans` (job đối soát hạn mức), `automations`, `ledger` (kể cả
      `simulate.rs`) sang `read_latest()` — bỏ `begin_write()` + rollback chỉ để đọc (02/12/2026); chỗ đọc rồi ghi hay
      thoát sớm trong transaction ghi giữ nguyên
- [x] Chặn 1.0: `http::Validate` thôi gắn với `validator` (đã quyết: bỏ; 02/12/2026): gỡ impl chung
      `impl<T: validator::Validate> Validate for T` và `From<ValidationErrors> for Error`; kiểu của kernel derive bằng
      `#[derive(Validate)]` của kernel; email / URL kiểm bằng hàm của kernel (test so từng ca với `validator`);
      `validator` chỉ còn là dev-dependency của kernel cho các test so đó
- [x] Testkit bọc kiểu `http` của câu trả lời (02/12/2026): gỡ `TestResponse::status()` / `headers()` và
      `TestRequest::body(Body)`; thêm `header_all`, `has_header`, `header_pairs` (tên là chuỗi); `McpClientError::status`
      thành `autoxide_testkit::http::StatusCode`; mọi test trong repo chuyển sang `status_code()`; baseline
      `wrapped-libraries-dev` rỗng

### G3 — Nâng cấp một nút

- [x] Ngay: `compose.yml`, manifest Kubernetes và `AUTOXIDE_MIGRATE_ON_START` nâng cả database riêng của khách
      (`--all`); `up_all` thử mọi nơi đặt dữ liệu, lỗi một khách vẫn làm tiếp, báo lỗi từng khách
- [x] `autoxide rollback --to X.Y.Z`: ghi phiên bản binary cạnh mỗi migration đã chạy; lùi theo bản phát hành qua mọi
      module và mọi khách đúng thứ tự phụ thuộc; CI kiểm binary cũ chạy lại được sau khi lùi — lệnh qua #586 (phiên bản
      ghi ở bảng phát hành nhúng thay vì cạnh mỗi migration); test nâng cấp của CI nâng
      bằng `autoxide upgrade`, lùi bằng `rollback --to`, rồi chạy lại bản cũ và đọc lại dữ liệu
- [x] Luật an toàn migration: `cargo xtask check` cảnh báo xoá cột / bảng, đổi tên, thêm cột NOT NULL không mặc định trong
      migration mới trừ khi ghi rõ là bước thu hẹp của mở rộng–thu hẹp — luật `migration-safety` (chặn, đánh dấu
      `// migration-safety: <lý do>`)

### G4 — Chuẩn AI agent

- [x] Đăng nhập chuẩn cho MCP theo đặc tả mới nhất: máy chủ uỷ quyền OAuth 2.1 tích hợp (PKCE, Client ID Metadata
      Documents / đăng ký động), Protected Resource Metadata (RFC 9728) và `WWW-Authenticate` có `resource_metadata`,
      `/.well-known/*`; Claude, ChatGPT và các client MCP khác kết nối được không cần dán khoá — xong qua #557, #569, #599
  - [ ] **Sau 1.0**: xác thực client bằng `private_key_jwt` (#599)
- [x] Uỷ quyền cho agent: thông tin đăng nhập gắn với một người, phạm vi hẹp, có hạn, thu hồi được (token exchange RFC 8693
      hay tương đương); hạn mức và ngân sách theo từng agent; nhật ký hành động của agent ghi rõ agent nào làm thay ai —
      đổi token thành grant con; hạn mức = giới hạn tốc độ theo credential; ngân sách
      tiền theo agent chờ module tính tiền theo lời gọi
- [x] Người duyệt: rà mọi lệnh xoá, lệnh chạm tiền và lệnh không hoàn tác được để gắn `x-approval` khi agent gọi — gate
      `api-approval` / `mcp-approval`, ngoại lệ có lý do ở `xtask/approval-allow.txt`;
      lệnh của comments, files, forms, mail, media, webhooks gắn sau khi phiên chuyển module merge
- [x] Giao tiếp giữa agent (A2A): đánh giá đặc tả, thêm agent card nếu đặc tả đã ổn định; ghi quyết định — chưa thêm, điều
      kiện xét lại đã ghi rõ

### G6 — Mọi trình độ dùng được (người mới, người code bằng AI)

- [x] `autoxide demo` và một dòng `docker run`: có dữ liệu mẫu, in mật khẩu quản trị ra màn hình, bật trang xem API
- [x] Binary dựng sẵn cho Linux, macOS, Windows; cấu hình `.devcontainer` / Codespaces — #685 (workflow dùng lại được + chạy
      thử không cần tag; devcontainer có PostgreSQL). Còn: ký macOS/Windows bằng chứng
      chỉ Apple/Microsoft (cần chứng chỉ của chủ dự án), Windows aarch64, dựng thử devcontainer thật trong Codespaces
- [x] `new-module --minimal` và hướng dẫn "module đầu tiên" dưới 50 dòng, thêm từng phần sau; sổ công thức (thêm trường,
      thêm danh sách, thêm quyền, thêm việc nền, thêm tool MCP)
- [x] Rào chắn cho AI: `AGENTS.md` tiếng Anh, luật cho Cursor / Copilot ở gốc repo và trong module sinh ra, skill đi kèm;
      hướng dẫn xử lý các lỗi biên dịch thường gặp
- [x] Mỗi vi phạm của `xtask check` / `check-module` (nay `cargo autoxide check`) có một dòng "cách sửa"; lệnh kiểm môi trường cài đặt cho người phát
      triển — `xtask/src/hints.rs` (test chặn luật thiếu dòng cách sửa), `cargo xtask doctor` (công cụ, toolchain ghim,
      PostgreSQL tuỳ chọn cho test, đĩa trống; ghi trong CONTRIBUTING)
- [x] Công cụ dòng lệnh độc lập (`autoxide new`, `autoxide check`, cài bằng `cargo install`): tạo và kiểm module không cần
      tải mã nguồn core — lệnh `cargo autoxide` (crate `crates/cli`, không phụ thuộc core): `new` sinh repo từ khuôn nhúng
      (`template.bundle`, `cargo xtask regen` gói từ `examples/external-module`), `check` chạy luật module (thư viện dùng
      chung với `xtask`, thay `check-module` / `new-module --external`); `./gate.sh --only example` dựng CLI, sinh repo,
      `check`, lint + test SQLite (Postgres trên CI); cài bằng git tag tới khi đăng crates.io (`docs/RELEASING.md`)

### G7 — Chuẩn giao thức còn thiếu

- [x] Header `RateLimit` / `RateLimit-Policy` (bản nháp IETF mới nhất) và 429 kèm `Retry-After` khai trong OpenAPI cho mọi
      thao tác — bản nháp -12; chính sách `address` trên mọi response được đếm, `api-key` / `tenant` trên 429 của nó;
      `components.responses.TooManyRequests`
- [x] ETag: khác nhau khi nén khác nhau (hay dùng ETag yếu); `If-Match` nhận danh sách — hậu tố `-gzip` / `-br` cho ETag
      mạnh của bản nén (đọc lại như cùng phiên bản); danh sách so với phiên bản mới nhất được nêu
- [x] OpenAPI: bản mới nhất mà bộ sinh hỗ trợ (3.2), `info.license`, `webhooks` cho payload gửi đi, `components.responses`,
      cách xác thực API key riêng — scheme `apiKey` cạnh `bearer` trừ thao tác báo mã từ chối API key; `webhooks.event`
      (schema `WebhookEvent`, cũng là kiểu dựng thân gửi đi); payload có kiểu theo từng event chờ quyết định về phiên bản hợp đồng
- [x] Mật khẩu NIST + HSTS: chặn mật khẩu đã lộ theo NIST SP 800-63B-4; HSTS bật mặc định ở môi trường production — xong qua #600
  - [ ] **Sau 1.0** (#600): tra HIBP (k-anonymity) ngoài danh sách có sẵn; chặn từ theo ngữ cảnh (tên, email, tên cửa hàng);
        chuẩn hoá NFC trước khi hash
- [x] Image: nền distroless hay tĩnh, kiểm sức khoẻ bằng chính binary (`HEALTHCHECK`, healthcheck trong compose) —
      `gcr.io/distroless/cc-debian13:nonroot`, `autoxide healthcheck`; khai ở `compose.yml` và `compose.quickstart.yml`

### G8 — Chuẩn cộng đồng mã nguồn mở

- [x] CodeQL (Rust, JS/TS, workflow), OpenSSF Scorecard (`codeql.yml`, `scorecard.yml`); huy hiệu OpenSSF Best Practices và
      branch protection do chủ dự án làm trên web, hướng dẫn ở `docs/OPENSSF.md` (EN + VI)
- [x] Chính sách đóng góp do AI viết, DCO (`DCO`, job `dco` của CI, CODEOWNERS), commit convention,
      `SUPPORT.md`, `GOVERNANCE.md` (vai trò, quyết định, RFC, bộ nhãn), `docs/rfcs/`, `CODEOWNERS`, `contact_links` trong
      mẫu issue; chủ dự án tạo bộ nhãn trong cài đặt repo (bảng nhãn ở `GOVERNANCE.md`)
- [x] SBOM (`cargo auditable` trong Dockerfile, CycloneDX `autoxide.cdx.json` trong bản phát hành), build tái lập
      (`SOURCE_DATE_EPOCH`, `--remap-path-prefix`, tar xếp theo tên), job CI dựng bằng MSRV, mục MSRV / feature / build tái lập /
      SBOM trong `docs/COMPATIBILITY.md`
- [x] Bản tiếng Anh cho người ngoài: `docs/ROADMAP.public.md` (lộ trình công khai, tóm tắt luật đóng góp), RFC ở `docs/rfcs/`
- [x] Hệ sinh thái module: `docs/MODULE_ECOSYSTEM.md` (tên `autoxide-*`, topic `autoxide-module`, manifest
      `autoxide-module.toml` đề xuất, bảng tương thích, danh sách cộng đồng), `TRADEMARK.md` (EN + VI)
- [x] `REUSE.toml` + `LICENSES/` (job `reuse`); `fuzz/` (cargo-fuzz: con trỏ trang, header chọn khách, câu tìm kiếm, CSV,
      số thập phân / tiền, thời gian) + `fuzz.yml` chạy hằng tuần. Chưa phủ: `Idempotency-Key` và thân JSON (hàm riêng của tầng
      HTTP) — thêm khi phần phân tích đó lộ ra thành hàm công khai

### G9 — Chất lượng thành quy trình và đo bằng con số

- [x] Kiểm độc lập bắt buộc (mẫu pull request có mục kết quả kiểm)
- [x] Bất biến tiền, thuế, quyền thành property test chạy hằng đêm (rà ở `docs/quality/invariants.md`; phần còn thiếu ghi cuối file)

### G10 — Giảm tải cho agent phát triển

- [x] Gộp nhật ký quyết định (793 mục, ~22.700 dòng) thành một `docs/DECISIONS.md` chỉ ghi điều đang đúng; bỏ mã quyết
      định khỏi code và tài liệu; `CLAUDE.md` từ 412 còn ~250 dòng; trước 1.0 các luật tương thích chỉ cảnh báo
- [x] Kernel: phá vòng tham chiếu giữ `DatabaseRegistry` sống sau khi bỏ `Runtime` — pool placement không tự đóng (G3 đo
      được); rồi đổi mọi lệnh CLI sang `runtime.close()` và kiểm `TestApp` không rò kết nối. Đo: kể cả chỉ có kernel, sổ
      không được giải phóng; vòng thật nằm ở các sổ chung kernel trao cho module (`EntitlementsHandle` ↔ `plans`, khối,
      gợi ý tìm, số liệu tóm tắt, loại đối tượng, tool tự động hoá, dữ liệu cá nhân, xác minh tài khoản) và ở
      `catalog` ↔ `promotions` (`set_sale_price_source`). Sửa: ô trỏ tới trait module công bố giữ `Weak` (`Later`,
      `WeakSlot`), `Drop` của `Modules` dọn các sổ chung; `SalePriceSource` đi qua `provide` + `later`. Test
      `e2e::runtime_close` (cả hai database; Postgres đếm `pg_stat_activity`: trước sửa còn 5 kết nối tới placement)
- [x] Sau khi gộp G2 compliance: `kyc.rs` gọi thẳng `verify_signed_callback` của trait, gỡ `verify_identity_callback`
- [x] Bảo mật (kiểm độc lập G10 nêu): `GuardedIdentity::fetch` trả `Verified` giả cho mọi mã `sandbox:…`, kể cả ở khách
      thật. `IdentityVerifier::fetch` nhận `tenant`; lớp bọc chỉ trả kết quả giả khi khách là sandbox, khách thật luôn
      hỏi nhà cung cấp thật; test ở kernel và `compliance` (kiểm độc lập)

### G12 — Rà từ bên ngoài bằng phiên AI đóng vai (chủ dự án quyết ngày 26/11/2026)

- [x] LG-1 (chặn 1.0): quy tắc `moit.checklist.*`, `cases.deadlines` phiên bản mới theo NĐ 248/2026 (thay NĐ 52/2013, 85/2021
      từ 01/7/2026), chuyển tiếp tới 30/6/2027; sửa `COMPLIANCE.md` / `.vi.md` và mẫu trang
- [x] LG-2 (chặn 1.0): ngày lập hoá đơn và `tax_point` của đơn theo múi giờ người bán, không theo UTC; test mốc
      31/12/2026 – 01/01/2027 giờ Việt Nam; xong trước 31/12/2026; qua kiểm độc lập
- [x] LG-3: tài liệu nói rõ cổng KYC người bán chưa chặn đăng bán; cài `ListingGate` gọi `KycGate` là điều kiện của module
      sàn; đối chiếu trường KYC với NĐ 248 Điều 18 (từ 01/01/2027) — #597 (cổng KYC riêng), #620
- [x] LG-4: quy tắc `privacy.subject_requests` v2 theo NĐ 356/2025 Điều 5 (hạn xác nhận và hạn thực hiện, ngày làm việc)
- [x] LG-5 (phần tài liệu xong; code là dòng nợ **sau 1.0** bên dưới): dữ liệu cá nhân của trẻ em — tự khai tuổi khi đăng ký (cấu hình được), sổ đồng ý ghi người giám hộ
- [x] LG-6 (phần tài liệu xong; code là dòng nợ **sau 1.0** bên dưới): module khai bên xử lý và nước nhận dữ liệu (AI, mail, SMS, lưu trữ) vào sổ xử lý; `doctor` cảnh báo bên nhận
      ngoài Việt Nam; `docs/AI.md` thêm mục dữ liệu cá nhân
- [x] LG-7: gói thuế `vn` v2 theo NĐ 68/2026 (ngưỡng hộ kinh doanh, tỉ lệ khấu trừ); `orders` hỏi
      `TaxEngine::invoice_requirements` thay vì quyết theo kênh `pos` — #620: gói bản 4, `TaxEngine::invoice_advice`
- [x] LG-8 (phần tài liệu xong; code là dòng nợ **sau 1.0** bên dưới): tài liệu tách phần khấu trừ thay đã có và chưa có; phát `TaxWithheld`, chứng từ khấu trừ, dữ liệu tờ khai là điều
      kiện của module sàn
- [x] LG-9: huỷ hoá đơn đã gửi SePay — lỗi rõ hướng sang điều chỉnh / thay thế; xác định nghĩa vụ 04/SS sau NĐ 70/2025
- [x] LG-10: phát hiện và báo chênh lệch thuế giữa đơn và hoá đơn khi qua mốc đổi thuế suất
- [x] LG-11: hạn mức và thủ tục khuyến mại theo NĐ 239/2026 và thông tư của Bộ Công Thương (thay căn cứ NĐ 81/2018 Điều 6, 7)
- [x] LG-12: `orders` ẩn đánh giá qua `ModerationPolicy` (ánh xạ mã lý do) hoặc sửa `COMPLIANCE.md` cho khớp code
- [x] LG-13: căn cứ Luật An ninh mạng 116/2025 và nghị định hướng dẫn thay NĐ 53/2022 trong tài liệu lưu dữ liệu trong nước
- [x] LG-3/5/6/8 tài liệu: `COMPLIANCE.md` mục "Chưa làm (trước 1.0)", `AI.md` dữ liệu gửi ra nước ngoài, `TAX.md` /
      `MONEY.md` phần khấu trừ thay đã có và chưa có (EN + VI)
- [x] LG-4b: tính hạn thực hiện yêu cầu của chủ thể dữ liệu theo `fulfil_within_days` (đơn vị: ngày theo bản phân tích,
      chưa xác nhận ngày làm việc hay ngày thường; bên xử lý thứ ba) — #620: `fulfil_due_at` theo ngày thường, chưa kéo
      dài khi có bên thứ ba
- [x] LG-3b: `compliance` phát event khi hồ sơ KYC hết hạn / bị thu hồi → `catalog` dừng hàng của nút đó; quét lại hàng
      đang bán khi đổi `kernel.business_model` hay khi quy tắc bắt đầu áp dụng, gộp khách vào sàn; chuyển cửa hàng con
      đang có hàng active sang dưới người bán chưa định danh thì hàng vẫn bán (cần chặn hay quét lại) — #620: event +
      `organizations.unit_moved` + job hằng ngày `catalog.seller_kyc_sweep`
- [x] LG-3c: hồ sơ KYC thiếu mục NĐ 248 Điều 18 (ngày sinh, địa chỉ, người đại diện, nước cấp + hạn hộ chiếu ≥ 6 tháng);
      livestream / affiliate chưa hỏi `KycGate` — #620: hồ sơ có mục Điều 18, cổng chặn bán từ 01/01/2027; livestream / affiliate vẫn chưa có module để hỏi
- [x] Nhỏ LG-3: `catalog` `products.rs` có `Err(_) => vec![org]` nuốt lỗi đọc chuỗi nút (phải trả lỗi); doc
      `listing_denied` trong `errors.rs` lệch chỗ — #620
- [x] `compliance` `kyc.rs`: thân quy tắc không parse được JSON đang coi là "không bắt buộc" (fail-open) — phải báo lỗi; hồ
      sơ quá `expires_at` vẫn tính là đã định danh tới khi job hằng ngày chạy — phải kiểm hạn ngay lúc hỏi — #620
      (phần kiểm hạn lúc hỏi đã có sẵn trong `kyc_status`)
- [x] Bảo mật kernel: `set_setting` cho cài đặt cấp khách (vd `kernel.business_model`) ở mọi nhánh chỉ đòi
      `kernel.settings.manage`; cần quyền phạm vi gốc + ghi audit; chạm bảo mật nên qua kiểm độc lập — đặt / bỏ cần
      permission ở nút gốc (`require_at_root`), audit qua event `kernel.setting_changed` sẵn có
- [x] Số đơn / POS / trả hàng / bảo hành lấy năm theo UTC (#575 N4): lấy theo múi giờ người bán như LG-2 — #620

### G13 — Phát hành 1.0 (chủ dự án duyệt ngày 26/11/2026)

- [x] Chính sách hỗ trợ dài hạn: bản 1.x nhận vá bảo mật bao lâu, bản lớn trước còn được hỗ trợ bao lâu khi bản lớn mới ra,
      quy trình vá ngược; ghi vào `docs/COMPATIBILITY.md` và `SECURITY.md` (EN + VI) — quy trình vá ngược và bảng ở `COMPATIBILITY.md` / `SECURITY.md`
- [x] Trang tài liệu có phiên bản: website tài liệu chính thức (hướng dẫn, tham chiếu API sinh từ OpenAPI, MCP, docs.rs),
      có tìm kiếm, mỗi bản phát hành một bộ tài liệu, EN + VI, tự dựng khi phát hành — mdBook, `scripts/build-docs-site.py`, workflow `docs-site.yml`; **chủ dự án bật GitHub Pages (nguồn: nhánh `gh-pages`)**
- [x] Chạy nhiều máy chủ cùng lúc: test trong CI 2–3 máy chủ song song không giao trùng việc nền / event, không mất lock
      migration; tài liệu sức chứa (SQLite chịu tới đâu, khi nào chuyển Postgres, số khách mỗi máy chủ, cấu hình đề xuất)
      — `crates/kernel/tests/integration/multi_server.rs` (ba máy chủ, job + lịch + `kernel_event_deliveries` + khoá
      migration, cả hai database), `docs/CAPACITY.md`
- [x] Mục tiêu khôi phục sau sự cố: RPO / RTO ghi rõ cho từng cách triển khai; diễn tập khôi phục trong CI cả trường hợp
      nhiều khách có database riêng và kho file
      — mục "Recovery objectives" của `DEPLOY.md`, test `restore_drill_tenants.rs` cùng hai diễn tập có sẵn
- [x] Rà giấy phép thư viện: `cargo deny` chặn giấy phép không hợp MIT/Apache; danh sách giấy phép của bên thứ ba đi kèm
      mỗi bản phát hành (binary, image, SDK) — `cargo deny` (đã có) + `THIRD-PARTY-LICENSES.html` bằng cargo-about

### G14 — Vận hành và cam kết nền (chủ dự án duyệt ngày 26/11/2026)

- [x] Cam kết nền tảng: chính sách bản Postgres (các bản lớn còn được hãng hỗ trợ), bản SQLite tối thiểu, hệ điều hành và
      kiến trúc CPU cho binary và image; CI chạy ma trận các bản Postgres được hỗ trợ (ít nhất bản cũ nhất và mới nhất); ghi
      vào `docs/COMPATIBILITY.md` (EN + VI); `doctor` cảnh báo khi chạy trên bản ngoài danh sách
      — mục "Supported platforms" của `COMPATIBILITY.md`, bước `doctor` `database_version`; ma trận PostgreSQL 16 + 18 có
      sẵn ở gate
- [x] Bộ đồ nghề vận hành: sổ tay xử lý sự cố `docs/RUNBOOK.md` (EN + VI) cho các tình huống thường gặp (database đầy hay
      chậm, hàng đợi việc nền ứ, xoay khoá ký và khoá mã hoá khi lộ, thu hồi hàng loạt API key / phiên, khôi phục một khách
      từ sao lưu, khách báo mất dữ liệu); mẫu bảng theo dõi và luật cảnh báo dựng sẵn từ số đo OTLP / Prometheus của core;
      quy trình ứng phó lỗ hổng bảo mật (nhận báo, đánh giá, vá, công bố, xin mã CVE) ghi ở `SECURITY.md` — `docs/RUNBOOK.md`, thêm 3 luật cảnh báo vào `deploy/prometheus/autoxide-alerts.yml`, mục "How we handle a report" ở `SECURITY.md`
- [x] Thử hỏng có chủ đích trong CI trên cả hai database: mất kết nối database giữa transaction, đầy ổ đĩa, Postgres
      chuyển máy dự phòng / khởi động lại, tiến trình bị giết giữa việc nền, migration và sao lưu; hệ thống tự hồi phục,
      không mất hay nhân đôi event / job, không hỏng dữ liệu; kết quả ghi vào tài liệu sức chứa
      — `crates/kernel/tests/integration/faults.rs`, `crates/app/src/e2e/faults.rs`, mục "Fault tests" của
      `docs/CAPACITY.md`

### G15 — Việc theo sau v0.20.0 (đánh giá ngày 27/11/2026)

- [x] `content` tìm kiếm (theo sau #573): `.max(2)` ở `public_limits.rs` — pool đọc cỡ 1–3 vẫn bị chiếm gần hết, trái
      DEPLOY "pool trừ 2"; `Database::read_pool_size` có thể panic với `Database::detached()`; changelog thiếu
      `TenantContext::read_pool_size()`; log khi trần tự hạ — pool 2–3 cho một lượt tìm (gợi ý 0 chỗ), pool 1 một lượt;
      `read_pool_size` trả 0 khi không có pool; log một lần mỗi database
  - [ ] Câu lấy trang của danh sách có `q` và câu của gợi ý (sau `matching_ids`, còn qua SeaORM) chưa nằm trong hạn 2 s;
        test hai nhánh mới của `words.rs`

### G16 — Việc theo sau lô 4 (29/11/2026; phiên điều phối gom từ báo cáo các phiên con)

- [x] G3 còn lại: báo cáo semver nêu đúng item và cách sửa; hướng dẫn chuyển cho người viết module (phần `upgrade`,
      `doctor` báo bản mới, compose/Kubernetes, ma trận nâng cấp trong CI đã xong qua #687, #689) — mỗi dòng
      `### Breaking (Rust)` nêu item và file cũ; PR có thêm **Fix:** theo luật và link luật (`cargo xtask semver
      --hints`, `xtask/src/semver.rs`); hướng dẫn `docs/guides/upgrading-modules.md` + `.vi.md`
- [x] G7 còn lại: e2e kiểm thao tác chỉ `bearer` thật sự từ chối API key; module khai webhook cả kiểu cũ lẫn mới thì
      một bản bị ghi đè (`runtime.rs`); `StreamedDownload::range` kiểm `start < end <= size`; files `not_modified()`
      thêm `.etag()` — `crates/app/src/e2e/bearer_only.rs`
      (key thật mang mọi permission nêu ở `x-permissions`, mọi operation chỉ-bearer phải trả mã từ chối key; bài tìm ra
      approve/reject của kernel tìm bản ghi trước khi từ chối key → mã mới `kernel.approval_session_required`, trả trước
      khi tìm); webhook trùng tên giữa `routes` và `endpoints` → lỗi lúc khởi động; khoảng sai → 416
      `range_not_satisfiable`; 304 của `files` gửi lại `ETag` và `Cache-Control`. Kiểm độc lập: không lỗi bảo mật

- [x] Mutation testing: đo bộ nhớ test các nhóm khác dưới trần 8 GiB (`prlimit`, #664); `scripts/mutants-report.py` khi
      chạy tay một nhóm (`unit=…`) báo các nhóm không chạy là THIẾU SHARD và đỏ — chỉ phán nhóm đã chạy; 72 mutant sống
      của `tax` (ngưỡng đo ngày 29/11, lần chạy tay đủ hai shard) — viết thêm test để hạ ngưỡng — số đo (VmPeak / RSS, `cargo test --lib`
      dưới `prlimit`): `tax` 1,73 GiB / 405 MiB, `orders` 2,14 GiB / 468 MiB, `promotions` 2,68 GiB / 1,0 GiB, `ledger`
      2,07 GiB / 352 MiB, `kernel` 1,02 GiB / 60 MiB (ghi ở `mutants.yml`); `mutants-report.py --only <nhóm>`
      (workflow truyền input `unit`), test `scripts/test-mutants-report.py` chạy ở job `plan`; `tax` 72 → 14 mutant sống
      (test mới chỉ khẳng định hành vi đang có; 14 còn lại ghi ở `docs/quality/mutation.json`)

### G16 — Việc theo sau lô 4: hiệu năng (đo 02/12/2026, số ở `docs/BENCHMARKS.md`)

- [x] jemalloc (`tikv-jemallocator`, feature `background_threads`, chỉ ở binary; không có cho Windows MSVC): `auth/me`
      64 kết nối SQLite 2 175 → 4 519 req/s, Postgres 1 983 → 3 698. Ping kết nối chỉ khi rảnh ≥ 30 giây: list 50
      dòng Postgres +23%. Gộp lớp `from_fn` / bớt span: **không làm** — cả chồng lớp chung + span ~0,1 ms CPU mỗi request,
      chênh trong nhiễu
- [x] Tạo mới có `Idempotency-Key` xác thực người gọi hai lần → lớp idempotency xác thực qua đúng đường của extractor
      `Principal` (bộ xác thực có giới hạn API key) rồi cất kết quả; hết giờ xác thực trả 503. Kiểm độc lập: không lỗi
      chặn; sửa kèm hai lỗi cũ (403 `tenant_mismatch` bị lưu rồi phát lại; nhân sự nền tảng ở hai khách chung phạm vi khoá)
- [x] `kernel/find` trên Postgres tụt ở 50 kết nối → tối đa 2 nguồn cùng lúc, hạn chung, gói và quyền kiểm một lần:
      find 2 577 → 3 121 req/s, `auth/me` chạy cùng lúc 500 → 780 req/s (p95 38,7 → 23,8 ms). Kiểm độc lập phần quyền
- [x] SQLite: nhật ký request lấy mẫu `AUTOXIDE_REQUEST_LOG_READS` (`auto` mặc định: SQLite chỉ ghi lệnh ghi, lỗi, tool
      MCP; Postgres giữ đủ): `auth/me` SQLite 4 298 → 4 798 req/s, tạo file 1 242 → 1 373
- [x] Heap lúc rảnh: massif thấy ~75 MiB là tài liệu OpenAPI dạng cấu trúc `serve` giữ tới lúc tắt máy → bỏ sau khi
      dựng router; cùng `background_threads` của jemalloc, RSS lúc rảnh SQLite 246 → 171 MB, Postgres 240 → 165 MB
- [x] G9: `scripts/loadtest.sh` in CPU ms / request (và `LOADTEST_ONLY=find`), `load-compare.py` báo cột CPU;
      `docs/CAPACITY.md` EN+VI theo số đo thật
- [x] G9: `docs/quality/load-baseline.json` điền từ hai lần `load.yml` trên bec6e1c8 (lấy số tệ hơn; runner dao động tới 2×;
      chạy cùng lúc `main` d3c12943 chậm hơn: Postgres `auth/me` 1 187 so với 2 693 req/s), kèm `cpu_ms_per_request`
- [x] Tìm kiếm `LIKE '%…%'` quét cả bảng → chỉ mục trigram sau trait `TextIndex` cho `kernel_search_docs`: SQLite FTS5
      `trigram` (contentless, trigger), Postgres `pg_trgm` GIN; `LIKE` vẫn quyết định nên kết quả không đổi; chọn đường
      theo mẫu 1 000 dòng của chính khách. Đo 100k dòng (bản debug, sau `VACUUM ANALYZE`, có khởi động), trước → sau:
      chữ hiếm SQLite 120–140 → 2 ms, Postgres 160–200 → 3–4; không khớp SQLite 120–210 → 1, Postgres 160–330 → 2–4;
      cụm phổ biến (âm tiết Zipf ~3 000): như cũ trong nhiễu ±20% (`pho bo` Postgres 107–121 → 54–71); chữ phổ biến
      ngắn thêm ~1 ms (câu lấy mẫu, vd `đút` 0,5 → 1,2–1,7 ms). Kiểm độc lập ba lượt
- [x] List `content` (`GET /entries`, tool MCP `content.list`, xuất danh sách) trả `EntrySummaryResponse` không có
      `body`; thân bài ở `GET /entries/{id}` (phá vỡ)

### G17 — Việc theo sau PR 6 của G1 (30/11/2026; phiên điều phối gom từ ba lượt kiểm độc lập #681–#683)

- [x] CodeQL: file test `tests_*.rs` đổi thành `*_tests.rs` (17 file) — #688
- [x] Luật hạng hợp đồng còn lỏng: `stable-signatures` chưa kiểm "item khai trong mô-đun thử nghiệm không đi tới được từ
      đường ngoài `unstable::`" (danh sách cho phép: `PhoneNumber`, `TenantKind`, `TenantTableRows`) và chưa xét
      `impl Trait for …` (vd `impl From<unstable::X> for KiểuỔnĐịnh`) — `STABLE_FROM_UNSTABLE` (gồm cả hàm / biến thể
      của item); `impl Trait for` xét đối số, kiểu, hàm gắn kèm (cài trait thử nghiệm thì không xét); lượt đầu bắt
      thêm `impl DnsTxtLookup for FakeDns` (trait thử nghiệm, được bỏ qua) và hạ baseline
- [x] Module ổn định còn lộ kiểu thử nghiệm (đang nằm trong `xtask/module-api-tier-baseline.txt`): `compliance::api`
      xuất lại `ModerationPolicy`, `content::api` nhận `BlockRequest`; kernel `http::Extras::sync` nhận `SyncResource`
      không có `cfg` — gỡ khỏi baseline — `compliance::api` bỏ
      xuất lại; `content::api::SiteRequest`; `Extras::sync` (trường riêng tư) chỉ có với feature `unstable`
- [x] `serve`: một placement mất kết nối lúc khởi động chặn cả máy chủ (an toàn dữ liệu) —
      cân nhắc lối thoát theo từng placement thay vì phải khai `-tên` cho mọi module không chọn —
      `AUTOXIDE_UNCHECKED_PLACEMENTS` (đúng tên, chỉ khi không kết nối được; vẫn xem khi kết nối được), quyết định ở
      `docs/DECISIONS.md`
- [x] Bản dịch `bench_seed_refused` (testkit) chưa được nạp lúc chạy — CLI `autoxide task …` in tiếng Anh — mã chuyển
      về kernel: `task_refused` (`autoxide_kernel::task::refused`), bản dịch của kernel luôn được nạp. CLI vẫn in
      tiếng Anh như mọi lệnh CLI khác (CLI không chọn ngôn ngữ)
- [x] `organizations` `delete_type` đếm nút dùng loại rồi xoá loại mà không giữ `OrgTree::lock` → trên Postgres có thể có
      nút mang loại đã xoá (có từ trước; kiểm độc lập #686) — `delete_type`
      giữ `OrgTree::lock` như `insert_unit`; test giữ khoá giữa chừng, đỏ trên Postgres khi bỏ khoá
- [x] Chuyển module sang lớp kernel không còn theo thứ tự cụm (khảo sát
      `docs/research/clusters-4-7.md`): PR kernel K1 (tổng hợp theo nhóm) và K2 (biểu thức, upsert cộng dồn, tìm chuỗi
      nguyên văn, `TimeZone::fixed`) trước các module cần chúng — cả hai đã gộp:
      K2 trong #711, K1 (`db/grouped.rs`) qua nhánh `g2-kernel-k1-grouped`; `TimeZone::fixed` có ở `values/time/civil.rs`
- [x] Test chập chờn: `commands::backup::tests::multi_backup_all_roi_restore_placement` đỏ một lần trên Postgres khi máy
      bận (chạy riêng xanh) — gốc: hết chỗ Postgres
      (pool cỡ máy chủ ở `backup` / `restore` và chính test, ~30 kết nối một lượt) → "pool timed out"; lệnh dùng pool
      cỡ lệnh (`commands::command_pools`). 12 bản song song × 2 vòng: trước 10/24 xanh, sau 24/24
- [x] Webhook gửi từ sandbox: cờ `sandbox` trong thân đã ký (header `Autoxide-Sandbox` hiện không nằm trong phần ký) — trường `sandbox` trong
      thân; thân lưu trước bản này được thêm trường trước khi ký; tài liệu sandbox EN + VI

### 70. Core cho cộng đồng: chạy phần mình cần, mở rộng không fork, cam kết ổn định

- [x] P1 — Bật/tắt module bằng cấu hình: module tắt không route, không có trong OpenAPI phục vụ lúc chạy, không tool
      MCP, không job, không nhận event, không chạy migration trên database mới; database đã có bảng của module tắt thì
      giữ nguyên dữ liệu; bật thiếu phụ thuộc thì báo rõ phải bật thêm gì; `doctor` liệt kê module bật / tắt;
      `docs/openapi.json` trong repo vẫn sinh với mọi module; test tập tối thiểu trên cả hai database
- [x] P2 — Module viết ngoài repo, không fork: crate `autoxide` dùng được như thư viện (binary của người ngoài = module
      chính thức + module của họ, đủ lệnh CLI); `examples/external-module/` là workspace riêng, CI build và test trên
      cả hai database; hướng dẫn `docs/guides/writing-a-module.md` + `.vi.md`; phụ thuộc bằng git tag dùng được ngay;
      `cargo publish --dry-run` qua cho kernel và testkit (đăng thật ở P5):
      `autoxide::Autoxide`, `cargo xtask check-module` (luật của gate trên crate ngoài repo), `cargo xtask
      publish-check` (đóng gói + build thử mọi crate sẽ đăng; `publish = false` giữ tới khi chủ dự án bảo đăng), job
      `semver` ở PR phát hành. Còn lại cho P4 / P5: rustdoc của kernel và testkit đang viết tiếng Việt (docs.rs cần
      tiếng Anh); một hàm gộp chuỗi migration bảng phụ trợ (outbox, job) cho module mới
- [x] P3 — Hai hạng module: chính thức (giữ ổn định) và thử nghiệm (ghi rõ "có thể đổi", không bật khi không đặt cấu
      hình); danh sách và phụ thuộc ở `docs/MODULES.md` + `.vi.md`; người nâng cấp có dữ liệu của module đang tắt được
      cảnh báo rõ ở log khởi động và `doctor`, kèm đúng dòng cấu hình cần thêm
- [x] P4 — Bản 1.0 có cam kết: chính sách tương thích cho API, mã lỗi, cấu hình, migration và phần kernel mở cho module
      ngoài; `cargo-semver-checks` trong bước phát hành; dòng hỗ trợ dài hạn (vá bảo mật bao lâu) ghi ở
      `docs/RELEASING.md` và `SECURITY.md`: `docs/COMPATIBILITY.md` + `.vi.md`;
      `cargo xtask semver` kiểm cả `autoxide` và module core / official, `--changed`; job CI `semver` ở PR chạm phần
      công khai và PR phát hành (cảnh báo trước 1.0, chặn từ 1.0 — chủ dự án thêm check bắt buộc lúc phát hành 1.0);
      LTS: minor trước vá bảo mật 3 tháng, major trước 6 tháng
- [x] P6 — Rà soát bảo mật toàn bộ trước 1.0 bằng một phiên AI độc lập (chưa thuê bên ngoài);
      làm sau khi P1–P4 đã vào `main`; `SECURITY.md` ghi đúng đây là rà soát nội bộ có AI hỗ trợ, không phải kiểm toán
      của bên thứ ba — báo cáo `docs/security/review-2026-11.md`; 3 mức cao, 8 mức
      trung bình và các mức thấp rẻ đã sửa (PR #444, #450, #452, #454, #456, #461, #464, #473). Nợ bảo mật sau rà
      soát 2026-11 (mức thấp, lý do để sau ghi trong báo cáo):
  - [x] L-7: đổi mật khẩu (không phải khôi phục) giữ API key, passkey, liên kết đăng nhập ngoài — thêm lựa chọn "thu
        hồi mọi thông tin đăng nhập" hay liệt kê chúng trong câu trả lời — xong (#508):
        `revoke_other_credentials`
  - [x] L-8: luật tự động hoá theo event nhận event của mọi tổ chức trong khách — cần event mang tổ chức thống nhất
        — xong (#512): `Delivered::org_id()`, luật nút con chỉ nhận event của nhánh mình
  - [x] L-9: CSP của trang tài liệu API chỉ cho đúng gói Scalar đã ghim (cần thử lại trên trình duyệt) — xong
        (#505): đã thử trên Chromium
  - [x] L-10: giới hạn số kết nối mở (hiện để reverse proxy làm) — xong (#505):
        `AUTOXIDE_HTTP_MAX_CONNECTIONS`, quá thì chờ; kết nối im lặng đóng sau 30 giây
  - [x] I-2: giới hạn kích thước câu trả lời của nhà cung cấp do người vận hành cấu hình (AI, cổng kết nối) — xong
        (#505): `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES`
  - [x] I-5: ghim image `gitleaks` của CI bằng digest — xong (#505)
  - [ ] Phần chưa rà: SCIM, xác minh số điện thoại, định dạng file xuất / nhập / chuyển khách, đối chiếu đủ mọi tool
        MCP với REST, điểm thưởng / giới thiệu / chia thanh toán POS, `content` / `media` / `newsletter` / `analytics`
        ngoài các điểm đã thử
- [x] P8 — Luồng bán hàng mẫu chạy trọn: một bài test đi từ sản phẩm → giỏ → đơn →
      thanh toán → vận chuyển → hoá đơn điện tử → tin nhắn, qua máy chủ giả của các nhà cung cấp ở P7, trên cả hai
      database; hướng dẫn "mở một cửa hàng" `docs/guides/shop.md` + `.vi.md` làm theo được từ quickstart; chỗ vướng tìm
      ra thì sửa hoặc ghi thành mục — `crates/app/src/e2e/shop.rs`; sửa kèm: báo phí mang
      người nhận và kích thước kiện, cổng thanh toán mặc định theo khách, `provider.not_configured` là "kênh chưa bật"
  - [x] Chỗ vướng còn lại (tìm ra ở P8): người mua tự mở lại lượt thu khi lần đầu hỏng (vd thiếu `return_url` của
        MoMo) hay link hết hạn — vãng lai bằng token xem đơn (`POST /public/orders/{id}/payment-link`, header
        `Order-Token`), đã đăng nhập bằng `POST /me/orders/{id}/payment-link`; cùng logic với
        `POST /{id}/payment-link` của nhân viên, `return_url` mới tuỳ chọn, chống trùng theo `Idempotency-Key`, tối đa
        10 lần một giờ mỗi đơn. Đặt hàng khi đối tác từ chối vẫn trả 201 với `kind = none`, thêm
        `payment_actions[].error` (`code` ổn định + `message` theo ngôn ngữ người gọi)
- [x] P10 — Trải nghiệm người viết module (dev và AI agent viết module không phải chép code của core):
  - [x] Bản giả dùng chung của trait module: `autoxide_ledger::api::testing::FakeLedger` (feature `testing`) thay sáu
        bản chép tay ở test của các module thương mại; quy ước `api::testing` cho bản giả khác; theo cùng quy ước: `autoxide_notifications::api::testing::FakeNotifier` thay
        bảy bản, `autoxide_compliance::api::testing::FakeConsentLedger` thay năm bản; `autoxide_testkit::FakeMailer` thay
        bảy bản, `autoxide_address::api::testing::FakeAdministrativeUnits` thay năm bản; `autoxide_media::api::testing::FakeMedia`
        thay bảy bản; `autoxide_catalog::api::testing::FakeCatalog`
        thay năm bản
- [x] P11 — Dùng được mọi thứ đã dựng: mọi endpoint trong `docs/openapi.json` và mọi tool trong `docs/mcp-tools.json`
      được test end-to-end gọi thành công ít nhất một lần (chạy trên cả hai database); mọi hướng dẫn trong
      `docs/guides/` làm theo được đúng như viết; chỗ hỏng tìm ra thì sửa tận gốc kèm test
  - [x] Công cụ đo: testkit ghi endpoint / tool gọi thành công khi đặt `TEST_API_COVERAGE`; `cargo xtask coverage-api
        --run` báo phần chưa phủ theo module
  - [x] Hướng dẫn: mọi lệnh `curl` trong `docs/guides/` (cả khối không chạy thật) gọi endpoint có trong hợp đồng, đúng
        method, thân JSON chỉ dùng trường có thật — `e2e/guides_endpoints.rs`
  - [x] Luồng e2e theo nhóm (`crates/app/src/e2e/usable/`): nền, auth, kernel, gói, thông báo, webhook, file; thương
        mại; nội dung và AI; chăm sóc khách, đặt lịch, tự động hoá, phân tích; tuân thủ; bản nháp AI; chứng từ của đơn
        vãng lai (tra đơn bằng mã SMS qua eSMS giả). Đo 23/11: 1319/1319 endpoint, 312/312 tool (100%). Chỗ chưa có
        bộ nối thật thì phủ bằng bộ giả của testkit qua đúng trait module dùng: gọi điện (`FakeVoiceProvider`), phiên
        KYC với nhà cung cấp (`FakeIdentityVerifier`). Phễu analytics: chưa module nào khai phễu nên bản cài thật có
        danh sách phễu trống; tool `analytics.funnel` được phủ bằng phễu của test module `analytics`
- [x] P12 — Thử phá có chủ đích: fuzz / property test cho chỗ nhận dữ liệu từ ngoài, tiền và trạng thái
- [x] P13 — Chuỗi cung ứng và phát hành: ký không khoá (Sigstore qua OIDC của GitHub Actions)
      image và mọi file đính kèm — binary Linux amd64 / arm64 (chép từ image), gói SDK, SBOM — kèm chứng thực nguồn gốc
      build (SLSA) cho từng thứ, `SHA256SUMS` ký bằng cosign; hướng dẫn kiểm `docs/VERIFYING.md` + `.vi.md`; workflow
      tối thiểu quyền, mọi checkout `persist-credentials: false`, job CI `workflows` (zizmor + actionlint); Dependabot
      cho cargo, npm, github-actions, docker có nhóm và `cooldown`; giai đoạn bản thử `X.0.0-rc.N` (pre-release, image
      không `latest` / `X.Y`, bản vá dòng cũ không giành `latest`) và tiêu chí từ RC lên 1.0 ở `docs/RELEASING.md`;
      `SECURITY.md` + `.vi.md` thêm chính sách công bố phối hợp
- [x] P14 — Pentest hộp đen có uỷ quyền trên bản chạy thật (release, SQLite và PostgreSQL, nhiều khách, mọi module):
      IDOR và vượt khách, leo thang quyền, xác thực, injection, XSS, SSRF, race, DoS rẻ, lộ thông tin; báo cáo phần
      "Black-box test" của `docs/security/review-2026-11.md`. Không lỗ vượt khách hay mất tiền; đã sửa: API key tạo
      token SCIM / nhà cung cấp đăng nhập (#483), mã SMS đặt lịch không giới hạn theo địa chỉ (#487), người mua đọc
      được nhãn nội bộ (#489). Nợ mức thấp:
  - [x] P-4: tên miền khách khai mà không xác minh chặn khách khác 7 ngày — cho nhiều khách cùng chờ, ai xác minh
        trước được (đổi unique index), hoặc endpoint cho nhân sự nền tảng thu hồi — xong (#512):
        nhiều khách cùng chờ, unique index chỉ trên dòng `verified` (migration `m0040_domain_shared_claims`)
  - [x] P-5: `return_url` của thanh toán nhận mọi địa chỉ http(s) — chỉ nhận tên miền đã xác minh của khách (cần
        quyết danh sách địa chỉ hợp lệ) — xong (#508): tên miền đã xác minh (https)
        hoặc origin khai ở `ledger.payments.return_origins`
- [x] P15 — Job `semver` của CI chạy xong trong giới hạn trước `1.0.0-rc.1`: ở PR phát hành `v0.19.0` (#495) job so
      mọi crate hợp đồng với tag trước và bị huỷ sau 90 phút (`timeout-minutes`), nên `CHANGELOG.md` của 0.19.0 thiếu
      mục `### Breaking (Rust)`. Từ rc.2 job này chặn phát hành (`docs/RELEASING.md`), nên phải đo thời gian từng
      crate rồi sửa tận gốc (chia crate ra nhiều máy như gate, dùng lại build baseline, hay cache rustdoc JSON) thay vì
      chỉ nới giới hạn; xong thì chạy lại cho `v0.18.0...v0.19.0` để biết 0.19.0 có phá vỡ gì. Xong: thời gian nằm ở
      bước dựng rustdoc JSON (công cụ dựng mỗi crate trong target dir riêng); nay một target dir chung cho mọi crate và
      chia 4 máy (`--shard k/4`), job gộp giữ tên check cũ; `v0.18.0` → `v0.19.0` không có phá vỡ phía Rust

### 51. Hợp đồng cho khung quản trị và mặt tiền (thiết kế giao diện 2)

- [x] Nhúng bản ghi của module khác vào nội dung (P6): node `embed` (`kind`, `id`) của `content`, kiểm qua
      sổ đối tượng khi lưu, đọc công khai trả tiêu đề, tóm tắt, đường dẫn, ảnh của đối tượng còn
      công khai (`Resource.image` và `resolve_many` đã có). `content` không biết khái niệm sản phẩm
- [x] Tham chiếu ngược "đang dùng ở đâu": module khai tham chiếu tới đối tượng khác qua sổ đối tượng
      (bài, trang, menu, sản phẩm trỏ tới tệp media…); `GET /media/{id}/usages` và tương tự cho loại khác — xong (18/11): `GET /kernel/records/{kind}/{id}/usages`, nguồn của `content` và `menus`; module thương mại khai khi làm
- [x] Sổ điều hướng (P1): `Module::navigation` (nhóm, mục, permission, tính năng, nguồn số đếm, thứ tự); nhóm
      trùng phải khai giống nhau; menu ẩn khi module chưa bật hay thiếu permission, **khoá (vẫn hiện) khi
      thiếu tính năng của gói**; nhãn theo i18n; ETag; tool MCP
- [x] Hộp việc (P2, P10): `WorkSource` tính từ dữ liệu, không bảng việc, không "Đã xử lý"; sắp theo
      gấp, hạn; số đếm cho menu (cache có khách trong khoá); nguồn chậm không hỏng hộp; khác hộp thư của
      `notifications`; khoá ổn định, "vì sao bạn thấy", hoãn / bỏ hoãn, giao; `SetupStep` đánh dấu bước chặn bán
- [x] Tìm (P3, P9): `FinderSource` gom theo loại, không dấu vẫn tìm, chỉ nguồn người gọi có quyền, áp phạm vi
      nút; toán tử `is:`, `status:`, so sánh, phủ định; phạm vi `node | subtree | accessible`; `resolve` đổi
      mã (số đơn, mã vận đơn, ID) thành bản ghi người gọi được xem
- [x] Số liệu tóm tắt (P4): `SummaryMetric` (tiền, số đếm, tỉ lệ) theo phạm vi nút, số nặng từ bảng dẫn xuất;
      `definition` (i18n key, mặc định `None`) trả đã dịch, gate kiểm mọi số liệu khai và có bản dịch
- [x] Hoạt động (P5, P13): câu đọc được theo i18n key trên `EventInfo`, chỉ bản ghi người gọi đọc được ở nút
      của nó; dòng hoạt động và ghi chú nội bộ trên mọi bản ghi theo loại của sổ đối tượng, nhắc @
      có thông báo; một chỗ dùng chung thay cho mỗi module tự làm ghi chú — xong (17/11): `/kernel/records/{kind}/{id}/
      notes|activity`; nhắc @ phát event `kernel.record_note_added`, `notifications` gửi tin trong ứng dụng (18/11)
- [x] Schema bộ lọc mỗi danh sách công bố trong OpenAPI (máy, agent dựng chip lọc) và view đã lưu `/me/views`
      (P7): tham số, sắp xếp, cột, nhóm, mật độ; phạm vi cá nhân / nút / khách; bộ lọc nội dung `review`,
      `scheduled`, `ai_generated`, `missing_locale`, `missing_alt`
- [x] Job và hàng loạt (P8, P15, P16): job API chung (danh sách, tiến độ, file, chạy lại có audit);
      module khai hành động hàng loạt, nhận `ids[]` hoặc `filter` + `expected_count`, `Idempotency-Key`, kết
      quả từng bản ghi, tiến độ qua SSE; xuất danh sách theo bộ lọc thành CSV qua job; job xong thì báo người yêu cầu
      (`kernel.job_finished` → tin trong ứng dụng)
- [x] Giải thích quyền (P11): `POST /me/can` nhiều cặp (permission, nút), lý do `missing_permission` /
      `module_not_enabled` / `feature_not_in_plan` / `quota_exceeded` — giao diện hiện vì sao bị khoá, ai cấp
      được, nâng gói mở gì — **một phần** (17/11): `POST /me/can` với `unknown_permission`, `module_not_enabled`
      (`required_module`), `missing_permission`, cùng hàm kiểm với request thật. Còn: `feature_not_in_plan` /
      `quota_exceeded`, `upgrade_to` — xong (18/11) với `feature` / `limit` trong câu hỏi. `grantors` (ai cấp được)
      làm cùng mục "giải thích và mô phỏng" của bước 54
- [x] Agent là người dùng thật (P12): API key `agent`; `ActorKind` chung cho audit, nhật ký, event;
      lệnh rủi ro (hoàn tiền, chi trả, khoá sổ, xoá dữ liệu) agent gọi trả `202 approval_required`, yêu cầu
      duyệt có hạn, đủ duyệt / từ chối / event / tool MCP, như nhau REST và MCP; việc chờ vào hộp việc — xong
      (17/11): `x-approval: "agent"`, `/kernel/approvals`, gửi lại kèm `Autoxide-Approval`; MCP từ chối agent
      và chỉ sang REST; (18/11) yêu cầu chờ vào hộp việc của người quyết được (nguồn `kernel.approvals`), tool MCP
      `kernel.list_approvals` / `kernel.decide_approval`
- [x] Cờ theo người dùng cho trợ giúp trong giao diện (P14): `/api/v1/me/flags` (`kernel_user_flags`),
      chỉ cờ của mình, hạn mức `AUTOXIDE_USER_FLAGS_MAX`, có trong bản xuất dữ liệu, xoá khi xoá tài khoản;
      `tenant_id` thêm ở bước 33 cùng mọi bảng
- [x] Danh sách lý do theo khách (P18); cài đặt nối ra ngoài có `last_used_at`, `last_error` và thử
- [x] Trường tự định nghĩa trên bản ghi (P19): module khai đích, khách thêm trường (kiểu, nhãn, bắt buộc,
      mức hiện `internal` / `public` / `buyer_input`), giá trị nằm trên bản ghi, lọc qua bảng index của module ghi
      cùng transaction, dùng chung cho xuất / nhập / tự động hoá; hạn mức theo gói; test trên cả hai database
      — xong phần lõi (17/11): `kernel_custom_fields`, `/kernel/custom-fields`, `CustomFields::validate` / `write_index` /
      `condition`, `content.entry` (giá trị, lọc `cf.<khoá>`); (18/11) cột `cf.<khoá>` trong xuất, mức `public` chép vào
      bản công khai của bài, hạn mức `kernel.custom_fields` theo gói, tool `kernel.list_custom_fields`. Cột `cf.` khi nhập
      thuộc bước 56; trường `personal_data` áp khi có loại bản ghi gắn với một người (khách hàng, đơn — bước 41–49)
- [x] Nhãn gắn bản ghi (P20): nhãn nội bộ dùng chung mọi loại bản ghi, lọc `tags_any` / `tags_all`, gắn
      hàng loạt, gộp nhãn, event cho tự động hoá — xong (17/11); gắn / gỡ hàng loạt (18/11): `POST /kernel/tags/{id}/apply`
      (tối đa 500 bản ghi, chọn theo bộ lọc thì lấy id bằng `dry_run` của thao tác hàng loạt)
- [x] Đổi câu chữ hiển thị theo khách (P21): chỉ câu module cho đổi và không gian `ui.*`, giữ chỗ điền, không
      đổi mã lỗi và câu pháp lý, đọc qua cache không query
- [x] Khai menu, nguồn việc, nguồn tìm, số liệu cho mọi module đang có; MODULE_GUIDE (EN + VI) mục "khai phần
      của module cho giao diện"; test rò rỉ giữa hai nhánh anh em cho số đếm và kết quả tìm

### 68. Menu của website (`menus`, chủ dự án quyết ngày 14/11/2026)

- [x] Kernel mở rộng sổ đối tượng: `Resource.image`, `ResourceRef`, `resolve_many` (tra theo lô, theo
      ngôn ngữ), `has_children`, `children`; `content` đăng ký `content.term` (có cây) và tra `content.entry` theo lô
- [x] Module `menus`: menu theo `key` và ngôn ngữ; mục trỏ `url` / đối tượng / nhóm tiêu đề; tự lấy nhóm con có giới
      hạn; biểu tượng, làm nổi, nhãn có hạn, ô gợi ý; 4 tầng, 200 mục; lỗi gom một lần với mã riêng
- [x] API quản trị (`menus.read`, `menus.manage`, `If-Match` bắt buộc khi thay cây) và tool MCP dùng chung service;
      API công khai trả cây đã giải, bỏ đối tượng không còn công khai, thiếu ngôn ngữ thì dùng ngôn ngữ mặc định,
      `ETag` + cache trong bộ nhớ có thời hạn (rút tới mốc nhãn bật / tắt)
- [x] Chuyển từ menu của `content`: bốn endpoint cũ deprecated (sunset 2027-05-14), lệnh
      `menus.import_content_menus` chạy lại không nhân đôi, `menus` không đọc bảng của `content`

### 54. Phân quyền chuẩn hàng đầu (chủ dự án giao ngày 13/11/2026) — làm trước 1.0

- [x] Một hàm quyết định duy nhất, thu hồi tức thì (quyền không nằm trong token); test so khớp "lọc danh sách =
      kiểm từng bản ghi" sinh ngẫu nhiên trên cả hai database
- [x] Deny thắng allow trên role; rào quyền tối đa cho khách con, kể cả admin của
      khách con; API key chi tiết: hạn bắt buộc, dải IP, lần dùng cuối, xoay vòng, quản trị duyệt key

### 52. Trải nghiệm quản trị nâng cao — làm trước 1.0

- [x] Bàn kỹ thuật: nhật ký request theo khách (API key, đường dẫn mẫu, status, `code`, `request_id` /
      `trace_id`, có hạn lưu, không lưu thân request); lần giao webhook kèm gửi lại; event theo bản ghi đọc
      từ audit; chạy lại job trong dead-letter queue; `kernel.devtools.read` / `kernel.devtools.manage`
      - [x] `GET /webhooks/deliveries?status=`, `POST /webhooks/deliveries/{id}/redeliver` (+ tool MCP, event audit);
            `GET /kernel/devtools/events?object=` đọc từ audit; chạy lại job hỏng đã có từ P15 (`POST /kernel/jobs/{id}/retry`,
            event `kernel.job_retried` vào audit). Còn: tool MCP cho event theo bản ghi.
- [x] Nhật ký lệnh của agent: lệnh MCP ghi `mcp:<tên tool>`, không ghi tham số; lọc theo
      `actor_kind` (đủ `ActorKind`) và theo key; dòng của lệnh `202 approval_required` giữ `approval_id`
      - [x] Bảng `kernel_request_log`, ghi bất đồng bộ, `GET /kernel/devtools/requests`, tool `kernel.request_log`,
            lệnh MCP `mcp:<tool>`, `approval_id`, hạn lưu `AUTOXIDE_REQUEST_LOG_DAYS`
- [x] Hoàn tác an toàn: lưu trữ / ẩn có `restore`; lệnh ghi lớn có `dry_run` trả trước những gì sẽ đổi
      - `POST /content/entries/{id}/unarchive`; media đã có `restore`, bình luận và người đăng ký bản tin có thao tác ngược
        (`approve` / `unblock`); `dry_run` ở thao tác hàng loạt (P8), nhập menu cũ. Nhập CSV (bước 56) và đổi giá hàng loạt
        (thương mại) thêm `dry_run` khi làm tới.

### 39. Vận hành và hiệu năng (chủ dự án giao ngày 13/11/2026; số cũ 33)

Đặc tả: `docs/steps/39-operations-performance.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Khi đã có người dùng thật: biết sớm khi hệ thống kẹt, không mất dữ liệu, xử lý sự cố không phải
đoán, và chịu được dữ liệu cỡ thật. Bắt đầu SAU bước 38: backup, số đo, cảnh báo
theo từng khách hàng và từng database (nền đa khách của bước 33); sau 38 để rà index phủ cả bảng của 33–38. Làm nhóm A trước: số đo tồn đọng dùng để quan sát lúc chạy tải ở nhóm B. Mọi số đo ghi kèm máy,
ngày, cỡ dữ liệu; mọi thay đổi chạy và có test trên cả hai database; không đổi tính đúng lấy tốc độ.

Nhóm A — vận hành:

- [x] Backup tự động theo lịch: job định kỳ (qua `Schedule` của kernel) tạo bản backup như
      `autoxide backup` (`crates/app/src/commands/backup.rs`) rồi ghi vào `Storage` (ổ đĩa hay
      S3), giữ N bản gần nhất, lịch và số bản cấu hình qua `Setting` (sinh lại `.env.example`);
      bản hỏng thì ghi log lỗi và đếm bằng metric. `autoxide doctor` cảnh báo khi bản mới nhất cũ
      hơn ngưỡng. Không giữ transaction ghi trong lúc backup (dùng `Database::begin_snapshot`)
- [x] Diễn tập restore: test đầu-cuối backup → restore vào database trống → chương trình khởi
      động, dữ liệu và file khớp, trên cả hai database (cả chép chéo SQLite ↔ Postgres nếu
      `autoxide copy` hỗ trợ); `docs/DEPLOY.md` (EN + VI) có quy trình restore từng bước
- [x] Số đo tồn đọng (gauge, cập nhật định kỳ, tên có tiền tố như luật code): job đang chờ và tuổi
      của job chờ lâu nhất theo module, job trong dead-letter queue, event chưa giao và tuổi của
      event cũ nhất, kết nối database đang dùng / còn rảnh. Hiện chỉ có bộ đếm cộng dồn
      (`jobs_failed_total`, `events_failed_total`…), không thấy được hàng đợi kẹt
- [x] Dashboard và cảnh báo có sẵn: file dashboard Grafana và luật cảnh báo Prometheus trong repo
      (tỉ lệ 5xx, độ trễ p95, job chờ quá lâu, dead-letter tăng, event tồn, hết kết nối database,
      backup quá cũ), mỗi cảnh báo kèm câu "làm gì"; hướng dẫn dùng trong `docs/DEPLOY.md` (EN + VI)
- [x] Xoay khoá không gián đoạn: `AUTOXIDE_AUTH_TOKEN_SECRET` (và các khoá ký khác) nhận thêm khoá
      cũ trong một khoảng chuyển tiếp — ký bằng khoá mới, kiểm bằng cả hai — để đổi khoá (định kỳ
      hay khi bị lộ) không đăng xuất mọi người; test; quy trình trong `docs/DEPLOY.md`
- [x] Sổ tay xử lý sự cố trong `docs/DEPLOY.md` (EN + VI): hàng đợi kẹt, job trong dead-letter
      (`autoxide jobs retry`), database đầy, lộ khoá, mất admin cuối cùng (`autoxide user …`),
      nâng cấp khi nhiều máy chủ chạy hai phiên bản code cùng lúc (migration theo kiểu mở rộng
      trước, thu hẹp sau). Mỗi tình huống: dấu hiệu, lệnh kiểm, cách sửa

Nhóm B — hiệu năng ở quy mô thật (bài đo hiện có chạy trên database gần như trống, chỉ đi qua
`notes` và `auth`):

- [x] Bộ dữ liệu lớn để đo: một lệnh (vd trong `xtask` hay `scripts/`) sinh nhanh dữ liệu cỡ thật
      trên cả hai database — vd 100 nghìn bài nhiều ngôn ngữ có danh mục, thẻ, tác giả; 50 nghìn
      ảnh kèm bản nhỏ; 1 triệu bình luận; vài nghìn người dùng — chỉ ghi qua service hay đúng định
      dạng bảng của module, không dùng cho dữ liệu thật
- [x] Đo tải đường đọc công khai trên bộ dữ liệu đó, mở rộng `scripts/loadtest.sh`: một bài
      (`/public/resolve`), danh sách bài và theo danh mục (`/public/posts`, `/public/terms/…`),
      `/public/sitemap`, `/public/feed`, `/public/search`, ảnh và bản nhỏ, bình luận của bài
      (`/public/threads`, `/public/comments`). Đặt ngưỡng p95 mỗi đường, ghi vào `docs/BENCHMARKS.md` — đo 19/11/2026: lỗi thống kê SQLite đã sửa; đường còn đỏ (lọc
      theo danh mục, tìm theo từ của `content`; danh sách đầy đủ trên SQLite) ghi ở BENCHMARKS, báo phiên giữ `content`
- [x] Rà index bằng `EXPLAIN` (SQLite `EXPLAIN QUERY PLAN`, Postgres `EXPLAIN ANALYZE`) cho mọi
      truy vấn danh sách, lọc, đếm của các module trên bộ dữ liệu lớn; index thiếu thêm bằng
      migration mới (không sửa migration cũ); ghi bảng truy vấn → kế hoạch trước / sau — xong cho bốn module có dữ liệu cỡ thật (`auth`, `content`, `media`,
      `comments`): không có index thiếu thật sự, không thêm migration; module khác chưa có bộ dữ liệu mẫu.
- [x] Nén response (gzip, brotli): đo cỡ và thời gian trên JSON thật (danh sách, `openapi.json`
      hơn 1 MB), rồi quyết nén trong app (`tower-http`) hay để reverse proxy làm; không nén lại
      file đã nén (ảnh). Ghi quyết định; sửa `docs/DEPLOY.md` (EN + VI) theo — nén trong app, mức 1
- [x] Cache cho CDN: `Cache-Control`, `ETag`, `Vary` đúng cho mọi endpoint công khai; file media có
      địa chỉ mang phiên bản thì cache dài hạn (`immutable`); nội dung riêng tư hay xem trước không
      bao giờ được cache chung; hướng dẫn đặt CDN trước Autoxide trong `docs/DEPLOY.md` (EN + VI) — lớp kernel `http/cache.rs`
- [x] Tìm theo ý nghĩa khi dữ liệu lớn: đo cách duyệt hết vector hiện tại trên bộ dữ liệu lớn so
      với ngưỡng 50 ms (`docs/BENCHMARKS.md`, mục "Tìm theo ý nghĩa"); vượt ngưỡng thì
      chọn cách giảm (vector nhỏ hơn, chia nhiều nhân, hay index sau một trait) chạy được trên cả
      hai database, ghi quyết định; không vượt thì ghi số đo và giữ nguyên — vượt (137 ms); `dot` SIMD + chia nhân còn
      20 ms
- [x] Quan sát theo khách: log và trace mang trường `tenant_id`; **không** dùng `tenant_id`
      làm nhãn số đo (trái luật code về nhãn); lượng dùng theo khách lấy từ số đo dùng của bước 35
- [x] Ảnh AVIF: đo so với WebP trên bộ ảnh mẫu; chỉ thêm (job, tắt mặc định) khi nhẹ hơn ≥ 20% ở chất
      lượng tương đương, không thì ghi "không làm" kèm số đo — đạt (−34% trung vị), làm: job `media.make_avif`.
- [x] Rút số câu SQL của `GET /auth/me`, `auth.whoami`, `GET /auth/users` (3 → 6 câu cho một `GET /auth/me`,
      chậm 35–46%; bước 34 thêm một câu kiểm role bắt buộc MFA): lấy `has_password`, `last_sign_in_at` từ chính
      dòng người dùng đã đọc, gộp cờ MFA, role bắt buộc MFA và email đang chờ đổi vào một câu; đo lại bằng `scripts/loadtest.sh`, mục tiêu trong ±20% của mốc trước bước 33 — xong trước bước 39 theo lời chủ dự án: 7 → 3 câu, +172%
- [x] Login throttling trên Postgres khi bị dò dồn dập một email (8500 → 232 request/s cho lượt bị chặn): bộ
      đếm cập nhật một dòng bằng một câu thay vì nhiều câu `UPDATE` nối tiếp; trả 429 không cần khoá dòng khi đã bị khoá — xong trước bước 39 theo lời chủ dự án: lượt bị chặn vốn nhanh, số cũ là bài đo lẫn; đếm một câu

### 53. Hỗ trợ khách hàng (`support`) (chủ dự án giao ngày 13/11/2026)

Đặc tả: `docs/steps/53-support.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 37; song song được với 41–49. Phiếu hỗ trợ; chat thời gian thực là bước 61. Khiếu nại có hạn luật định vẫn ở `compliance` (bước 37), tranh chấp ở `marketplace` (bước 46):
`support` chuyển phiếu sang đó, không làm lại.

- [x] Phiếu và tin nhắn: tạo từ website (có tài khoản; vãng lai qua OTP email / số điện thoại; từ token
      xem đơn của bước 45), nhân viên ghi hộ; trạng thái qua một máy trạng thái; tin nhắn chỉ thêm, ghi
      chú nội bộ có nhắc tên, đính kèm qua `media`; người mua vãng lai xem bằng token phiếu, gộp phiếu vào
      tài khoản sau khi đăng ký
- [x] Phạm vi theo nút tổ chức (bước 34): nhân viên thấy phiếu của nút mình và nhánh dưới; người bán trên
      sàn chỉ thấy phiếu gian hàng mình; nhóm nhân viên, quy tắc tự phân công là dữ liệu, chia vòng
- [x] Hạn trả lời (SLA) theo ưu tiên, tính theo giờ làm việc và ngày nghỉ của nút, dừng khi chờ người
      mua; job đánh dấu quá hạn; nguồn việc cho hộp việc (bước 51); báo cáo thời gian phản hồi, tỉ lệ quá
      hạn, mức hài lòng
- [x] Gắn phiếu với đơn, sản phẩm qua sổ đối tượng; câu trả lời mẫu có biến; chuyển phiếu thành
      khiếu nại người tiêu dùng của `compliance` (gọi lại không tạo hai vụ việc) hay lên sàn
- [x] Tool MCP (cùng permission như REST); gợi ý trả lời bằng AI chỉ là bản nháp; email trả lời
      vào lại phiếu qua trait `InboundMail` (tắt mặc định); hướng dẫn `docs/SUPPORT.md` (EN + VI); test
      trên cả hai database
- [x] Trả lời tự động câu hỏi đơn giản: chỉ gửi câu trả lời mẫu đã duyệt hay mẫu câu dựng từ dữ liệu
      chính xác (`FactSource` của module sau), mô hình chỉ phân loại; luật quyết trong Rust, không bao giờ tự động
      cho khiếu nại / hoàn tiền / dữ liệu cá nhân; tắt mặc định, nhãn và "gặp nhân viên"; câu phức tạp → nháp

### 57. Phân tích truy cập và hành vi (`analytics`) (chủ dự án giao ngày 14/11/2026)

Đặc tả: `docs/steps/57-analytics.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 37. Số liệu truy cập ngay trong Autoxide, không gửi dữ liệu người đọc cho bên thứ ba.

- [x] Thu sự kiện từ website (endpoint công khai, gom lô, chống bot) và từ event của module; loại sự kiện do
      module khai; phiên ẩn danh không cookie với khoá xoay mỗi ngày, không lưu IP hay user agent đầy đủ
- [x] Gộp theo giờ / ngày, báo cáo chỉ đọc bảng gộp: tổng quan, trang, nguồn, chiến dịch UTM, đối tượng xem
      nhiều, phễu do module khai; số liệu cho trang tổng quan (bước 51) và "thịnh hành" cho `catalog`
- [x] Theo dõi theo người chỉ khi đồng ý (sổ đồng ý bước 37), rút đồng ý thì xoá phần gắn người; hạn lưu là
      cấu hình; tool MCP chỉ đọc; phạm vi theo website của nút; test trên cả hai database

### 58. Tự động hoá quy trình (`automations`) (chủ dự án giao ngày 14/11/2026)

Đặc tả: `docs/steps/58-automations.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 51 (lệnh chờ duyệt, job API). Luật "khi … thì …" như Shopify Flow; mỗi hành động là một tool
MCP đã có, chạy với quyền của người tạo luật.

- [x] Luật: kích hoạt bằng event, lịch hay gọi tay; điều kiện là cây toán tử cố định (không biểu thức tự do);
      hành động là tool MCP có tham số điền từ event; lưu luật kiểm event, tool, quyền, tham số một lần
- [x] Chạy bằng job ngoài transaction, nhận lại event không chạy hai lần, mỗi bước có `Idempotency-Key`; hành
      động rủi ro chờ duyệt; chống vòng lặp và giới hạn số lần chạy; nhật ký từng lần chạy, chạy lại
- [x] Chạy thử khô, danh mục kích hoạt và hành động người gọi dùng được, mẫu luật do module khai; agent tạo
      luật thì chờ duyệt; người tạo mất quyền thì luật tự tắt; test trên cả hai database
- [x] Cảnh báo bất thường: kích hoạt theo số liệu tóm tắt so với ngưỡng hay mức nền 4 tuần (doanh thu
      tụt, sắp hết hàng theo tốc độ bán, tỉ lệ bom hàng tăng), thống kê tất định, một lần báo mỗi kỳ

### 67. Trang dựng từ khối, AI tạo trang, bộ giao diện website (chủ dự án giao ngày 14/11/2026)

- [x] Sổ khối của kernel: `Module::blocks()` (tên, nhóm, schema props, gợi ý cho AI, tính năng của gói),
      `BlockData` trả dữ liệu theo lô; `GET /kernel/blocks` chỉ khối của module đang bật
- [x] Trang có thân `layout` (cây khối JSON) cạnh thân `rich`: kiểm từ chối mặc định, theo cỡ màn hình, theo ngôn
      ngữ; sửa từng phần bằng JSON Patch + `If-Match`; nháp, lịch sử, xem trước, hẹn giờ dùng lại `content`
- [x] Khoá sửa trang (`POST/DELETE /entries/{id}/edit-lock`, giữ 2 phút, người khác thấy ai đang sửa; `If-Match` vẫn là
      chốt cuối), test đồng thời trên cả hai database (tách khỏi mục trên)
- [x] Khối nền (bố cục, chữ, media, FAQ, thanh thông báo, đếm ngược, popup thu email có đồng ý), `content.embed`,
      `content.search_box`, `content.placement` (vị trí banner trong trang và đầu trang);
      chân trang pháp lý `compliance.legal_footer` tự gắn dưới trang
- [x] Khối của `forms`, `newsletter`, `comments`, `menus` (`menus.menu`); `media` không khai khối riêng —
      `content.image` / `gallery` / `video` dùng ID `media`
- [x] Đọc công khai trả bố cục kèm dữ liệu khối, một lần gọi mỗi loại khối, khối lỗi không hỏng trang, ETag;
      đo p99 trang 50 khối trên cả hai database
- [x] Bộ giao diện của website (token màu, chữ, khoảng cách, kế thừa theo nút, kiểm tương phản)
- [x] Khu dùng chung nhiều trang
- [x] Thư viện trang mẫu theo ngành
- [x] Chủ đề theo mùa, ngày lễ, khung giờ: bản chủ đề ghi đè một phần theme gốc theo lịch (một lần, hằng
      ngày, hằng tuần, theo múi giờ của website), ưu tiên khi trùng, thư viện chủ đề mẫu, chép sang năm sau, xem
      trước ở một thời điểm; hiệu ứng trang trí chỉ trong danh sách cho phép, không chạy ở trang thanh toán
- [x] Đầu trang và chân trang của cả website: bố cục khối có nháp / đăng, theo ngôn ngữ, kế thừa theo nút,
      bản chủ đề kèm được bản riêng; `GET /public/site` một lời gọi cho khung website, cache tới đúng mốc đổi chủ
      đề, không query khi cache nóng; đo p99 trên cả hai database
- [x] Loại nội dung tự định nghĩa, phần chính: khách tạo loại (đội ngũ, dự án, chi nhánh…) với trường riêng
      của bước 51 (đích `content.type.<key>`), mục `kind = custom` dùng lại nháp / lịch sử / bản dịch / SEO, đường dẫn
      theo tiền tố, API công khai của loại
- [x] Loại nội dung tự định nghĩa, phần sau: trang chi tiết dựng sẵn (`detail_layout`, khối `content.entry_field`),
      khối `content.type_list`, lọc `cf.<key>` ở danh sách công khai, AI gợi ý bộ trường (bản nháp), hạn mức theo gói
- [x] AI tạo trang và sửa tiếp bằng trò chuyện (job, kết quả qua bộ kiểm, thử lại có giới hạn, bản nháp
      `ai_assisted`, lịch sử trò chuyện để hoàn tác)
- [x] Bộ nháp chiến dịch từ một chương trình khuyến mại (trang đích, banner, chiến dịch `newsletter`, mỗi thứ là bản
      nháp ở module của nó); hạn mức `content.ai_page_generations` theo gói
- [x] Kiểm tra sức khoẻ website vào hộp việc, chạy theo yêu cầu: thiếu mô tả SEO / alt, tiêu đề trùng, link gãy,
      bản ghi nhúng đã ẩn, đếm ngược đã qua
- [x] Kiểm tra sức khoẻ website, phần sau: job hằng ngày mọi website, đếm đường dẫn 404 (bảng
      `content_not_found_paths`, không lưu IP) → gợi ý chuyển hướng; tool MCP như REST cho khối, bố cục, giao diện,
      loại nội dung, AI trang, sức khoẻ
- [x] Hướng dẫn EN + VI cho người viết module khai khối (`docs/guides/page-blocks.md`, mục 9b của MODULE_GUIDE)

### 66. Đồng bộ nhân viên qua SCIM 2.0 (chủ dự án giao ngày 14/11/2026)

Đặc tả: `docs/steps/66-scim.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 34 và 40 (đăng nhập OIDC).

- [x] Endpoint SCIM 2.0 trong `auth` (Users, Groups, bộ lọc, PATCH theo RFC 7644) với token SCIM riêng mỗi khách
- [x] Nhân viên `active=false` thì khoá và thu hồi phiên, API key ngay; nhóm ánh xạ sang role ở nút; test trên
      cả hai database

### 41. Sản phẩm (`catalog`)

Đặc tả: [`docs/steps/41-catalog.md`](steps/41-catalog.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 35 và 36. Khai hạn mức (số sản phẩm) và tính năng (nhiều biến thể, bảng giá) theo
bước 35.

- [x] Chuẩn bị chung cho bước 42–49 (commit đầu tiên): `Subscription::optional` (nhận event của module có thể
      chưa cài), bộ CSV của `forms` thành `autoxide_kernel::csv`, slug của `content` thành
      `autoxide_kernel::slug` — để ba bước song song 42–44 không cùng sửa kernel
- [x] Sản phẩm và biến thể: tuỳ chọn (màu, cỡ…), SKU và mã vạch duy nhất trong khách, trạng thái (nháp, đang
      bán, ngừng bán, lưu trữ), ảnh qua `Media`, nội dung nhiều ngôn ngữ, cân nặng và kích thước (cho vận
      chuyển), nhóm thuế của engine thuế, `warranty_months`; slug và đường dẫn công khai
- [x] Danh mục dạng cây, thuộc tính theo danh mục; **thuộc tính bắt buộc là dữ liệu** (xuất xứ, hạn dùng, nhãn
      hàng hoá theo NĐ 43/2017, NĐ 111/2021 — cần đối chiếu); hàng cấm / có điều kiện là dữ liệu kèm giấy tờ
      phải có; `readiness` để lọc và đếm sản phẩm chưa mở bán được
- [x] Bảng giá: theo cửa hàng / nhóm khách (B2B), kế thừa theo cây (chuỗi đặt, cửa hàng ghi đè — bước 34), ngày
      hiệu lực, **lịch sử giá** (khuyến mại cần "giá ngay trước khuyến mại"); giá niêm yết bằng Đồng Việt Nam,
      gồm thuế khi bán cho người tiêu dùng (Luật Giá 16/2023 — cần đối chiếu)
- [x] Bảng giá theo các nền tảng lớn: một thứ tự chọn bảng (nút gần nhất → công ty B2B → nhóm khách →
      kênh → thị trường → ưu tiên); bảng giá suy ra ghi thành dòng giá thật; làm tròn giá đẹp; sàn giá (giá tối
      thiểu, biên lợi nhuận trên giá vốn); đổi giá hàng loạt có xem trước, duyệt, hẹn giờ, giá tạm thời
- [x] Đọc công khai cho website: danh sách, lọc theo danh mục / thuộc tính / khoảng giá, tìm (hợp đồng tìm kiếm
      của kernel), ETag và cache như `content`, sitemap; giá sau giảm tự động và lọc `on_sale`; sản phẩm của
      người bán trên website của chuỗi (`seller`, `sold_by`, facet, `ProductCard.seller`)
- [x] Tìm và lọc như các site hàng đầu: gợi ý tìm gom sản phẩm, danh mục, bài viết, cửa hàng qua một
      trait; khớp đúng dấu xếp trước không dấu; từ đồng nghĩa theo khách; sắp bán chạy và đánh giá; số đếm theo
      từng giá trị lọc (có giới hạn, có index, cả hai database)
- [x] Thẻ sản phẩm và JSON-LD: tóm tắt biến thể, điểm đánh giá, đơn giá theo đơn vị cơ sở; GTIN,
      thương hiệu, URL từng biến thể, giá gạch là giá ngay trước khuyến mại
- [x] Nhập / xuất CSV bằng job (kiểm từng dòng, lỗi theo dòng, chống CSV injection, trạng thái của lần nhập /
      xuất); gợi ý mô tả và SEO bằng AI chỉ thành bản nháp, đánh dấu `ai_assisted` (bước 37)
- [x] API hợp đồng (`catalog::api`): đọc sản phẩm / biến thể / giá tại một thời điểm để chụp vào chứng từ, sàn
      giá cho `promotions`; điểm cắm `set_listing_gate` cho `marketplace`; event khi giá hay trạng thái đổi;
      tool MCP như REST
- [x] Loại sản phẩm: hàng vật lý, hàng số (link ký có hạn qua `files`, giới hạn lượt tải), dịch vụ (không
      giao hàng), combo / bộ sản phẩm trừ kho từng thành phần; hàng đặt trước (`sale_mode`, ngày dự kiến có
      hàng, giới hạn suất)
- [x] Gợi ý sản phẩm: sản phẩm tương tự theo ý nghĩa (embedding sẵn có của module `ai`); "thường mua cùng"
- [x] Hỏi đáp và ảnh song ngữ: `catalog.product` trong sổ đối tượng, nhãn `seller` (permission quản lý
      sản phẩm ở nút sở hữu), event vòng đời (lưu trữ / xoá → đóng và ẩn hỏi đáp); `catalog_product_media`
      ghi đè `alt` theo ngôn ngữ như `media_alt_translations`
- [x] Danh mục trong menu của website: `catalog.category` trong sổ đối tượng (`resolve_many` theo ngôn ngữ,
      `children` theo thứ tự hiển thị, chỉ danh mục đang hiện), `catalog.product` có `image`; khối "Bán chạy" của
      bảng xổ là danh sách sản phẩm công khai lọc theo danh mục, sắp `best_selling`
- [x] Tạo sản phẩm nháp từ ảnh bằng AI (tên, mô tả, danh mục trong cây của khách, thuộc tính, SEO)
- [x] Khối `catalog.product_grid`, `product_card`, `collection` cho trang dựng từ khối (bước 67)
- [x] Website bán hàng (web-build-api-gaps, 16/11/2026): thông tin hiển thị theo biến thể trong `by-slug`, theo
      ngôn ngữ (vd số người dùng, trong hộp có gì, cách dùng / chăm sóc, dùng được máy rửa bát) — thuộc tính khai
      theo loại sản phẩm, không viết cứng ngành nào; catalog công khai lọc theo người bán và đường dẫn trang sản
      phẩm cho hàng người bán (cùng 46)

### 42. Kho (`inventory`)

Đặc tả: [`docs/steps/42-inventory.md`](steps/42-inventory.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 41. Không bao giờ bán quá tồn khi nhiều request cùng lúc, trên cả hai database.

- [x] Kho là nút tổ chức loại `warehouse` hay cửa hàng (bước 34); tồn theo biến thể × kho; **sổ biến động kho
      chỉ thêm** (nhập, xuất, điều chỉnh, chuyển); tồn hiện tại suy từ sổ và giữ bằng khoá dòng của kernel
- [x] Giữ chỗ tồn: giữ có hạn theo `order_id` → xác nhận khi đặt hàng → trả lại khi huỷ hay hết hạn (job); chọn
      kho theo quy tắc (gần người mua, đủ hàng); test đồng thời "100 người mua 1 cái cuối"
- [x] Chuyển kho (đang đi đường), kiểm kê (chênh lệch thành bút toán điều chỉnh có lý do; lý do là danh sách
      theo khách), cảnh báo tồn thấp (event), cho phép bán khi hết hàng hay không theo sản phẩm
- [x] Giá vốn bình quân gia quyền theo kho cho báo cáo lãi gộp; lô và hạn dùng (bán trước hết hạn trước, ngưỡng
      sắp hết hạn theo nút), số serial — bật theo sản phẩm
- [x] Nhận event của `orders` (xác nhận, huỷ, trả hàng nhập lại kho) — chịu được nhận lại event
- [x] Nhập hàng: nhà cung cấp, đơn đặt hàng nhà cung cấp, nhận hàng một phần, trả hàng cho nhà cung
      cấp; công nợ phải trả vào sổ cái, trạng thái ghi sổ của phiếu nhập (ghi lại được), công nợ từng nhà
      cung cấp qua `ledger`
- [x] Hàng đặt trước: biến thể `preorder` (ngày dự kiến có hàng, giới hạn suất — bước 41 khai); giữ suất
      không vượt giới hạn khi nhiều người đặt cùng lúc; hàng về thì chia cho đơn đặt trước theo thứ tự đặt
- [x] Tình trạng hàng công khai theo cửa hàng: mức `in_stock` / `low` (kèm số khi dưới ngưỡng cấu hình)
      / `out` / `preorder`, không lộ số tồn lớn; `catalog` lọc "chỉ hàng có sẵn ở cửa hàng X" qua `api`; ETag,
      cache ngắn
- [x] Báo khi có hàng lại theo cửa hàng: người mua đăng ký (xác nhận hai bước, đồng ý riêng cho mục đích
      này), nghe event tồn kho rồi gửi qua `notifications`; mỗi người một lần mỗi đợt có hàng

### 43. Khuyến mại (`promotions`)

Đặc tả: [`docs/steps/43-promotions.md`](steps/43-promotions.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 41. Luật khuyến mại đổi thường xuyên: hạn mức là dữ liệu có ngày hiệu lực, không viết
cứng (Thông tư 39/2025/TT-BCT trần 50% giá ngay trước khuyến mại, có ngoại lệ chương trình tập trung
quốc gia; NĐ 239/2026 sửa NĐ 81/2018 — cần đối chiếu văn bản hiện hành).

- [x] Chương trình là luật, đến người mua bằng ba cách: giảm tự động; coupon — mã ai có cũng dùng
      được (mã chung hay lô mã riêng); voucher — quyền dùng một lần trong ví của một tài khoản; mã gắn với
      một người luôn là voucher; khung thời gian với ngày kết thúc bắt buộc
- [x] Loại khuyến mại: giảm theo sản phẩm, danh mục, giá trị đơn, nhóm khách; mua X tặng Y (mua 2 tính 1,
      món rẻ nhất); miễn phí vận chuyển; flash sale; bậc thang, combo đồng giá, mua kèm deal sốc, chọn quà

- [x] Điều kiện: phương thức thanh toán, hãng giao, tỉnh, phân khúc, hạng, app / web / quầy, thương hiệu,
      người bán, khách mới, loại trừ hàng đang giảm; đơn đầu tiên (`first_order_only`); khung giờ
- [x] API cho `orders`: tính giảm giá cho một giỏ, trả từng dòng giảm kèm lý do (người mua thấy rõ điều
      kiện — Luật 19/2023); tính trong bộ nhớ, đo p99 < 5 ms cho 50 dòng × 500 chương trình
- [x] Cộng dồn theo ba lớp sản phẩm / đơn / vận chuyển: độc quyền trong lớp hay toàn giỏ, `combines_with`,
      dừng sau chương trình, chế độ ưu tiên hay lợi nhất cho người mua (tất định); 1 voucher mỗi lớp cho
      mỗi bên trả tiền
- [x] Ai trả tiền giảm giá (sàn / người bán / nhãn hàng / đối tác thanh toán, chia theo tỉ lệ) chia về từng
      dòng; người bán đăng ký tham gia chương trình của sàn; ngân sách tiền, lượt theo ngày
- [x] Giữ chỗ lượt dùng (tổng, mỗi người, theo ngày, ngân sách), suất flash sale và quà như tồn kho (giữ →
      xác nhận → trả lại), test đồng thời; chống lạm dụng theo nhiều khoá người mua (tài khoản, số điện
      thoại, địa chỉ — chỉ bản băm), giới hạn theo kỳ
- [x] Ví voucher của người mua: lưu, nhập mã nhận, được tặng qua `grant_voucher` (gọi lại không
      cấp thêm), cấp tay có lý do; có trong xuất dữ liệu cá nhân, xoá tài khoản thì thu hồi voucher chưa dùng
- [x] Quy tắc trả hàng và huỷ cho `orders`: hoàn theo tỉ lệ, quà khi trả món điều kiện, voucher về
      ví khi huỷ đơn
- [x] Kiểm tuân thủ: chặn chương trình vượt hạn mức đang hiệu lực (cộng mọi khoản giảm trên một đơn vị) và sàn giá; giới hạn số ngày giảm giá là dữ liệu; kiểm trước khi bật, không ghi
- [x] Thông báo khuyến mại theo từng nơi nhận: xuất dữ liệu thông báo gửi Sở Công Thương nơi tổ
      chức, ghi nhận đã nộp từng nơi; lưu vết chương trình đã chạy
- [x] Mã cho người mua thấy: mã / voucher dùng được cho giỏ và mã chưa đủ điều kiện kèm lý do ("thêm X để
      dùng"), bộ chọn thay ô nhập mã; trang sản phẩm hiện "còn X với mã …", giá niêm yết vẫn là giá
      không mã; số lượt còn lại chỉ hiện khi là số thật
- [x] Công khai và nhắc: event giá sau giảm tự động cho danh sách công khai; flash sale công khai với suất
      còn là số thật; nhắc khi flash sale bắt đầu (đồng ý riêng cho một lần nhắc)
- [x] Chạy thử chương trình trên giỏ mẫu, kiểm xung đột, lịch, số liệu chương trình
- [x] Khối `promotions.flash_sale`, `promotions.voucher_claim` cho trang dựng từ khối (bước 67);
      `promotions.promotion` trong sổ đối tượng (chỉ công khai khi đang chạy) để menu của website trỏ tới
- [x] Website bán hàng (16/11/2026): `GET /public/promotions` trả số thông báo khuyến mại với Sở Công Thương và
      mức giảm tối đa theo luật đang áp (dữ liệu có ngày hiệu lực, luật số hai)

### 44. Vận chuyển (`shipping`)

Đặc tả: [`docs/steps/44-shipping.md`](steps/44-shipping.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 41. Không phụ thuộc `orders`: nhận đơn qua event, báo trạng thái qua event.

- [x] Sổ địa chỉ của người mua dùng `Address` của module nền `address` (bước 34); địa chỉ nước ngoài
      dạng chung
- [x] Phí vận chuyển khách tự đặt: vùng theo tỉnh, bậc cân nặng / kích thước, miễn phí từ một giá trị đơn,
      nhận tại cửa hàng (chuỗi); API báo giá cho `orders`; thuế GTGT trên phí giao (Luật 48/2024 — cần đối
      chiếu)
- [x] Trait `ShippingCarrier` (báo giá, tạo vận đơn, huỷ, in nhãn, theo dõi) và bộ giả cho test; trạng thái
      kiểm tài khoản hãng; webhook trạng thái của hãng: kiểm chữ ký, không trùng, ánh xạ về trạng thái chung
- [x] Vận đơn: một đơn nhiều kiện, giao một phần, giao thất bại, hoàn hàng; event cho `orders`
- [x] Thu hộ khi giao (COD): tiền do hãng thu và chuyển trả theo hợp đồng với hãng; sổ cái ghi phải thu từ hãng,
      đối soát với bảng kê COD; lệch thì báo, khớp dòng lệch có lý do và audit; `shipping.cod_settled` mang
      `seller_org_id` và nơi nhận tiền
- [x] Ngày giao dự kiến là ngày cụ thể: khoảng ngày tuyệt đối kèm giờ chốt trong ngày, theo múi giờ của
      khách; lịch giao, ngày làm việc, ngày nghỉ, giờ chốt giao trong ngày là dữ liệu có ngày hiệu lực; nhận
      tại cửa hàng trả giờ sẵn sàng (chuẩn bị + giờ mở cửa của bước 34) và thời hạn giữ hàng chờ nhận
- [x] Ước tính phí giao công khai: theo tỉnh và một sản phẩm / số lượng, chưa cần giỏ, cho trang sản
      phẩm; cùng bảng phí với báo giá của `orders`, ghi rõ "ước tính", ngưỡng miễn phí
- [x] Câu trả lời tự động về hành trình vận đơn cho `support` (`FactSource`, chỉ cho chủ đơn)
- [x] Website bán hàng (16/11/2026): phí và ngày giao dự kiến theo tỉnh khi chưa có giỏ (trang sản phẩm), kèm giờ
      chốt đơn trong ngày của nơi bán

### 45. Giỏ hàng, đặt hàng, đơn hàng (`orders`)

Đặc tả: [`docs/steps/45-orders.md`](steps/45-orders.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 42, 43, 44. Gọi `catalog`, `inventory`, `promotions`, `shipping` qua `api` của chúng;
tiền qua `PaymentGateway` và sổ cái của bước 36.

- [x] Tạo tài khoản từ số điện thoại đã xác thực qua tra đơn vãng lai (chuyển từ bước 34):
      `POST /api/v1/auth/phone-signups` khi `orders` có token xem đơn, đăng nhập bằng passkey hay OTP, không bắt
      buộc mật khẩu (đặc tả 34 mục "Tạo tài khoản từ số đã xác thực") — dùng `StartContext::later`,
      `autoxide_kernel::sms::VerifiedPhoneTokens`
- [x] Giỏ hàng cho người mua và vãng lai (gộp khi đăng nhập); giá, giảm, thuế, phí giao luôn tính lại ở máy
      chủ, không tin số từ client; `free_shipping_remaining`; coupon và voucher tách nhau, điền dữ liệu
      điều kiện cho `promotions`, chụp khoản giảm kèm ai trả tiền vào đơn; danh sách giỏ bỏ dở
- [x] Đặt hàng: báo giá cuối → giữ tồn, lượt khuyến mại → số đơn tuần tự (bước 36) → thanh toán theo chế độ
      dòng tiền (tự thu / thu hộ / chia tại cổng / COD; `payment_actions[]`); `Idempotency-Key` bắt
      buộc; hạn thanh toán đọc từ `ledger`, hết hạn thì trả chỗ; trạng thái thanh toán công khai
- [x] Vòng đời đơn: chờ thanh toán → xác nhận → chuẩn bị → đang giao → đã giao → hoàn tất; huỷ theo quy tắc
      (`buyer_cancel_until` tới `preparing`), chờ cửa hàng nhận đơn `acceptance_hours`; mọi chuyển
      qua service, ghi event và bút toán sổ cái; gửi lại link thanh toán còn hạn
- [x] Nhận tại cửa hàng và hàng đặt trước: mã nhận 6 số, người nhận hộ, giữ hàng chờ nhận có hạn rồi huỷ /
      hoàn theo chính sách; đặt trước: tách lần giao, đồng ý điều kiện và thấy ngày giao trước khi
      đặt, dời ngày thì báo và cho huỷ miễn phí, ngừng bán đặt trước thì huỷ và hoàn tiền tự động
- [x] Đổi trả và hoàn tiền: trả trong hạn chính sách, lý do theo `allowed_return_reasons`, duyệt,
      nhận về (nhập kho), hoàn qua cổng, bút toán đảo, hoá đơn điều chỉnh / thay thế (NĐ 123/2020 sửa bởi
      NĐ 70/2025 — cần đối chiếu); hoàn theo tỉ lệ khoản giảm, xử lý quà, voucher về ví
- [x] Trả hàng phía người mua: cách gửi trả (lấy tận nơi / bưu cục / cửa hàng), thời gian hoàn
      theo phương thức thanh toán; ảnh kèm (lý do bắt buộc ảnh là chính sách theo nút); `returns/preview`
      trả tiền hoàn, cách gửi và phí, thời gian hoàn, hạn — không ghi
- [x] Hoá đơn điện tử qua `EInvoiceProvider`, kể cả từ máy tính tiền; `invoice_timing = on_delivered` mặc
      định; khoản giảm, hàng khuyến mại trên hoá đơn (cần đối chiếu NĐ 123/2020 sửa bởi NĐ
      70/2025); mail xác nhận, cập nhật trạng thái qua job theo i18n; chứng từ của người mua
- [x] Mua không cần tài khoản: tra đơn bằng số đơn + OTP; token xem đơn để huỷ, đổi địa chỉ
      (OTP lần hai), mở hỗ trợ ở `support`, qua cùng service; giới hạn tra / gửi lại OTP / hạn token
      là cấu hình; che số điện thoại, địa chỉ tới cấp phường; gắn đơn vãng lai vào tài khoản đã xác thực số
- [x] Bán tại quầy (POS) qua API cho chuỗi (danh mục đầy đủ và tìm khách ở quầy chờ
      bước 47): đơn tạo tại cửa hàng, tiền mặt / thẻ / QR, trừ kho của cửa hàng
      đó; đóng ca có chênh lệch: lý do, ghi sổ cái, cần duyệt khi vượt ngưỡng
- [x] Đánh giá sau mua: chỉ người đã mua, kiểm duyệt không chặn / ẩn trái quy định (Luật 19/2023), lý do ẩn
      theo danh sách; dùng `comments`, module `reviews` hay đặt ở `orders` — ghi quyết định; lọc có
      ảnh / số sao / sắp xếp, ảnh người mua; đếm đánh giá mới theo mốc đã xem; nhãn `verified_buyer`
- [x] Nút "Đánh giá này hữu ích": mỗi người một phiếu, rút được, đếm cùng transaction, `sort=helpful`
      bằng con trỏ, không tự / người bán bỏ phiếu, không có "không hữu ích"; tóm tắt đánh giá bằng AI chỉ là
      bản nháp nhân viên duyệt, gắn nhãn
- [x] Báo cáo bán hàng theo cửa hàng / kênh / sản phẩm / thời gian, theo quyền độ sâu; event cho kho báo cáo
      gộp (bước 38); xuất đơn qua xuất chung của bước 51
- [x] Chống "bom hàng" COD: tỉ lệ nhận hàng thành công của người mua chỉ trong dữ liệu của khách (có
      căn cứ xử lý theo Luật BVDLCN), quy tắc buộc trả trước khi rủi ro cao, danh sách chặn có lý do và thời
      hạn; không chia sẻ danh sách giữa các khách
- [x] Trả góp qua đối tác (trait của bước 36); bảo hành theo số serial hay theo đơn: phiếu bảo hành, tiếp
      nhận, trạng thái xử lý, hạn bảo hành
- [x] Khối `orders.add_to_cart`, `buy_now`, `reviews` cho trang dựng từ khối và `orders.cart_link` cho đầu
      trang; câu trả lời tự động về trạng thái đơn cho `support` (`FactSource`, chỉ cho chủ đơn)
- [x] Ô người mua nhập lúc đặt hàng: `orders.order` là đích trường tự định nghĩa (P19 của bước 51) có mức
      `buyer_input`; checkout kiểm cùng bộ gom lỗi; mail xác nhận đọc được các trường này
- [x] Trả trước một phần cho hàng đặt trước: tỉ lệ hay số tiền, phần còn lại thu khi sẵn sàng giao,
      người bán huỷ hoàn đủ, người mua huỷ theo điều kiện công bố; không mặc định là "đặt cọc" (BLDS Điều 328)
      — thu phần còn lại bằng COD và hoá đơn lúc thu trước chưa làm
- [x] Website bán hàng (16/11/2026): báo giá giỏ trả thêm số điểm tối đa dùng được, cách trả dùng được cho giỏ
      (COD theo từng người bán), ngày giao dự kiến theo từng nơi bán; đơn có sẵn `return_until`,
      `buyer_cancel_until`; đánh giá: số đếm có ảnh và theo biến thể, "chủ đề người mua hay nhắc" kèm bản tóm tắt AI
      đã được người duyệt (AI chỉ là gợi ý)
      — đã có cách trả, ngày giao dự kiến theo nơi bán, `return_until` / `buyer_cancel_until`, đếm có ảnh và theo
      biến thể, chủ đề kèm tóm tắt đã duyệt; số điểm tối đa: `tender_limits` của
      giỏ qua `Tender::limit`

### 47. Khách hàng và giữ chân khách (`customers`)

Đặc tả: [`docs/steps/47-customers.md`](steps/47-customers.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 45. Người mua là tài khoản theo từng khách (bước 34); module này giữ hồ sơ bán hàng.

- [x] Hồ sơ khách: lịch sử mua (từ event của `orders`), tổng chi; nhãn, ghi chú, trường tự định nghĩa dùng chỗ
      chung của bước 51; che số điện thoại / email, xem đủ cần permission và ghi audit
- [x] Nhóm và phân khúc theo quy tắc, dùng cho bảng giá (bước 41) và khuyến mại (bước 43); phân khúc và
      hạng thành viên làm điều kiện khuyến mại — nhóm cắm vào `orders` qua `BuyerGroups`; hạng có giá trị
      khi mục điểm thưởng / hạng xong
- [x] Điểm thưởng và hạng thành viên: sổ điểm chỉ thêm, điểm có hạn dùng, quy tắc tích / đổi là dữ liệu;
      điểm chưa dùng là nghĩa vụ ghi trong sổ cái; cơ sở tính điểm thống nhất
      (còn: trả điểm khi hoàn phần đơn trả bằng điểm, đối trừ `buyer.prepayments` với phải thu của đơn)
- [x] Thẻ quà tặng và số dư cửa hàng: chỉ dùng mua hàng của chính khách đó, không rút ra tiền, không chuyển
      ra ngoài — **tắt mặc định**, chỉ bật sau khi đối chiếu NĐ 52/2024 về ví điện tử / thẻ trả trước; số dư là nghĩa vụ trong sổ cái (còn: bán thẻ qua `orders`,
      hoàn đơn trả bằng thẻ về thẻ, người mua chọn nhận hoàn tiền dạng số dư, giới hạn theo cửa hàng)
- [x] Danh sách yêu thích (gộp danh sách của trình duyệt vào tài khoản khi đăng nhập), sản phẩm vừa xem;
      nhắc giỏ hàng bỏ dở qua `notifications` — chỉ khi người mua đã đồng ý nhận tin quảng cáo (bước 37);
      giới thiệu bạn bè có thưởng
- [x] Tặng voucher: sinh nhật, đổi điểm lấy voucher, sau khi mua, giới thiệu bạn — qua
      `grant_voucher`, gọi lại không cấp thêm
- [x] Báo khi sản phẩm yêu thích có hàng lại hay giảm giá: người mua tự bật, đồng ý riêng, chỉ giảm thật
      ≥ ngưỡng so với giá mốc, tối đa 1 lần / 7 ngày mỗi sản phẩm, gom lô theo khung giờ
- [x] Website bán hàng (16/11/2026): đăng nhập / tạo tài khoản công khai cho người mua bằng OTP qua SMS hay
      passkey (gửi SMS qua đối tác, không giữ secret trong code)

### 55. Giao diện cửa hàng qua API: banner, bộ sưu tập, thông tin cửa hàng

- [x] Vị trí hiển thị và banner (`content`): vị trí theo khoá (vd `home_hero`), banner có ảnh máy tính
      và điện thoại qua `Media`, tiêu đề, nút, link (địa chỉ, bài, danh mục, sản phẩm, bộ sưu tập,
      chương trình khuyến mại), ngôn ngữ, khung giờ hiển thị, thứ tự, áp cho cửa hàng / nhánh (bước 34)
- [x] Đọc công khai `GET /api/v1/content/public/placements/{key}`: banner đang hiệu lực lúc gọi, ảnh có
      `srcset` và WebP, cache tới mốc bắt đầu / kết thúc gần nhất; banner trỏ tới chương trình khuyến
      mại tự ẩn khi chương trình kết thúc (event tuỳ chọn của `promotions`) — quảng cáo không được hứa
      ưu đãi đã hết (Luật 19/2023, Luật Quảng cáo — cần đối chiếu)
- [x] Bộ sưu tập sản phẩm (`catalog`): chọn tay (có thứ tự) hay theo quy tắc (danh mục, thuộc tính,
      khoảng giá, hàng mới, đang khuyến mại), sắp theo mới nhất / giá / bán chạy (số bán nhận từ event
      tuỳ chọn của `orders`); trang công khai có slug, SEO, ảnh; dùng được trong menu và banner
      — số bán dùng nguồn 90 ngày sẵn có từ `orders.order_completed`
- [x] Thông tin cửa hàng công khai (`organizations`): thương hiệu (tên, logo, biểu tượng trang, liên hệ, mạng xã
      hội) là cài đặt kế thừa theo cây (chuỗi đặt, cửa hàng ghi đè); địa chỉ, giờ mở cửa, ngày nghỉ lấy từ hồ sơ
      địa điểm của bước 34, không lưu hai chỗ; chân trang lấy thêm thông tin chủ sở hữu và logo Bộ Công
      Thương từ bước 37 — chân trang pháp lý lấy từ endpoint công khai của `compliance`
- [x] Liên kết tới đối tượng của module đăng ký sau (sản phẩm, bộ sưu tập, chương trình) qua điểm cắm
      `ContentLinks` trong `content::api`: module đó gắn bộ dựng đường dẫn và bộ kiểm "còn hiển thị
      không"; thiếu module thì link loại đó bị từ chối khi lưu — làm bằng sổ đối tượng của kernel thay
      `ContentLinks`
- [x] Tool MCP cho banner và bộ sưu tập (soạn, lên lịch, sắp xếp) như REST; AI chỉ gợi ý chữ, đánh dấu
      `ai_assisted` (bước 37); hướng dẫn cho người làm giao diện (EN + VI) — `docs/guides/storefront.md`
- [x] Kiểu vị trí banner: cách hiện (một banner, trượt, lưới, xếp dọc, dải chữ, popup), cỡ và tỉ lệ ảnh
      kiểm khi lưu, thiết bị, loại trang dùng được; bộ vị trí chuẩn có sẵn cho khách mới (dải trên, banner chính,
      giữa trang chủ, đầu danh mục, cột trái / phải, giữa nội dung, trên chân trang, popup); banner chọn trang hiện
      (loại trang, danh mục / sản phẩm / bài cụ thể); banner dạng chữ màu theo theme; đọc nhiều vị trí một lần;
      khối `content.placement` cho trang dựng từ khối và đầu trang
      — khối `content.placement` chuyển sang bước 67 (cần sổ khối); link và trang được
      chọn dùng sổ đối tượng thay `ContentLinks`

### 60. Đặt lịch dịch vụ (`bookings`) (chủ dự án giao ngày 14/11/2026)

Đặc tả: `docs/steps/60-bookings.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 34 và 36; không cần phần bán hàng. Spa, salon, phòng khám, lớp học, sân thể thao.

- [x] Dịch vụ (thời lượng, đệm, sức chứa, cọc), nhân viên và phòng / thiết bị, lịch làm việc lặp và ngày nghỉ
      theo múi giờ của nút; tính giờ trống công khai
- [x] Đặt chỗ không bao giờ chồng giờ khi nhiều người đặt cùng lúc (ô giờ có khoá duy nhất, chạy trên cả hai
      database); giữ tạm khi trả cọc qua đối tác; huỷ, đổi giờ, vắng mặt theo chính sách
- [x] Nhắc lịch qua `notifications`, khách vãng lai đặt bằng OTP, `/me/bookings`, tool MCP; test trên cả hai
      database

### 61. Chat chăm sóc khách (`conversations`) (chủ dự án giao ngày 14/11/2026)

Đặc tả: `docs/steps/61-conversations.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 40 (SSE) và 53 (`support`).

- [x] Cuộc trò chuyện giữa người mua và cửa hàng / người bán, gắn với sản phẩm hay đơn; tin nhắn chỉ thêm, gửi
      lại không trùng, thu hồi trong thời hạn ngắn; hộp thư chung, phân công, đã đọc — xong (19/11)
- [x] Tin mới thời gian thực qua SSE, người không online nhận thông báo gom lô; chuyển thành phiếu hỗ trợ — xong
      (19/11)
- [x] Chống lạm dụng (chặn, báo vi phạm, xác thực tài khoản khi khách bật), hạn lưu là cấu hình; câu phức tạp:
      AI soạn nháp cho nhân viên; câu đơn giản đã có câu trả lời chính xác: trả lời tự động qua `AutoResponder`
      của `support`; test trên cả hai database — xong (19/11)
- [x] Gọi điện trong chat: `VoiceProvider` + bộ giả, yêu cầu gọi lại vào hộp việc, nhật ký cuộc gọi,
      ghi âm tắt mặc định và phải thông báo trước; bộ nối thật cần tài khoản — dừng hỏi chủ dự án — xong
      (19/11; bộ nối thật chưa làm: chờ chủ dự án có tài khoản nhà cung cấp)

### Dọn cho agent (việc ngoài bước, chủ dự án duyệt ngày 18/11/2026)

Làm Autoxide dễ đọc hiểu cho AI agent, cả khi phát triển repo lẫn khi dùng API. Không phải một bước của lộ trình;
không chặn bước nào.

- [x] Mục lục quyết định tự sinh (`cargo xtask decisions` → `docs/decisions/INDEX.md`, theo chủ đề, đánh dấu mục đã bị
      thay); gate báo khi lệch
- [x] Quyết định mới mỗi mục một file, ID theo ngày và tên (`D-<YYYYMMDD>-<tên>`) để các phiên song song không chọn
      trùng; gate chặn ID trùng và tham chiếu tới ID không có
- [x] OpenAPI theo module (`GET /api/v1/openapi/<module>.json`), endpoint MCP theo module (`/mcp/<module>`), `/llms.txt`
      trỏ tới cả hai; test trên cả hai database
- [x] Gate cảnh báo file `.rs` trên 800 dòng, chặn trên 1200 trừ danh sách miễn không được dài thêm; tách sáu file dài
      nhất

Ghi nhận, làm sau nếu đáng: `./gate.sh --quick` chậm khi sửa kernel — mọi crate phụ thuộc kernel nên `test-affected`
build và chạy test của cả workspace (ở đợt này, một lượt gate nhanh sau khi sửa `crates/kernel/src/http` lâu hơn nhiều
lần lượt chỉ sửa `xtask`, phần lớn là test e2e của binary). Hướng có thể xét: chỉ chạy test của crate phụ thuộc vào đúng phần
công khai bị đổi, hay tách phần ít đổi của kernel thành crate riêng. Chưa làm.

### Việc tồn đọng sau v0.15.0 (đánh giá ngày 20/11/2026)

- [x] Đăng nhập / tạo tài khoản bằng số điện thoại + OTP (tài khoản không bắt buộc email — thay đổi phá vỡ của
      `auth`, cần quyết định) — làm cùng bước 47 (chuyển từ bước 45) (không phá vỡ:
      `email = ""`)

### Cấu hình theo từng khách (chủ dự án giao ngày 25/11/2026)

- [x] Link trong thư theo khách: mỗi link là một tenant setting nhóm `link` (`<module>.link.<trang>`, mẫu URL đầy đủ),
      host ràng vào tên miền đã xác minh / `kernel.public_url`, kiểm lúc đặt và lúc dùng; áp cho auth (5 link),
      support, compliance, inventory, notifications, comments, newsletter; luật gate `site-links`
- [x] Địa chỉ người gửi thư quảng cáo theo khách: cấu hình khách → hồ sơ pháp lý (`compliance`) → biến chung
- [x] `content.embed_hosts`, `analytics.allowed_hosts` theo khách (analytics vốn đã nhận tên miền đã xác minh)
- [x] Link bài mới của newsletter mở trên tên miền của khách (`kernel.public_url`), như comments
- [x] P16: ràng `kernel.public_url` và link mẫu vào tên miền ĐANG xác minh của chính khách (hay host nền tảng) ở chế độ
      nhiều khách; giá trị cũ không thoả bị bỏ qua và báo trong `GET /kernel/settings`
- [x] Email bị dội: sổ dội và danh sách chặn cho mọi thư trong module `mail` (dội cứng SMTP 5.1.x / 5.2.x lúc gửi), tra
      theo địa chỉ, chặn sau `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` lần, gỡ chặn, số liệu theo khách, thời hạn giữ
- [x] Hạn mức token AI mỗi ngày theo gói (`ai.daily_tokens`; gói không nêu thì biến chung)
- [x] Giới hạn request mỗi phút theo khách (tầng thứ ba, `kernel.api_rate_per_minute` của gói hay biến chung; REST và
      MCP)
- [x] Ngôn ngữ của `catalog` và `menus` theo khách (`catalog.locales`, `menus.locales`, `menus.default_locale`); múi
      giờ / tiền tệ đã có theo khách qua `organizations.timezone` / `organizations.currency` của nút gốc (mặc định
      `UTC` khai ở `organizations`; `promotions` / `shipping` dùng giờ Việt Nam theo quyết định sẵn có; "VND" viết
      cứng ở `bookings` chỉ nằm trong test) — không thêm setting mới
- [x] `mail.delivery_failed` mang `enhanced` / `hard`; newsletter chỉ tự chặn người đăng ký khi `hard`
- [x] Tự đăng ký tài khoản nhân sự theo khách (`auth.staff_registration` ở nút gốc; REST và đăng nhập OIDC lần đầu;
      chưa đặt thì `AUTOXIDE_AUTH_SELF_REGISTRATION`)
- [x] Passkey theo khách: RP ID là tên miền ĐANG xác minh của khách (`auth.passkey_rp_id`, loại cài đặt `own_domain`
      của kernel, kiểm lúc đặt và lúc dùng; tên miền chuyển khách thì passkey trên đó hết dùng ở khách cũ)
- [x] Chính sách đăng nhập theo khách, chỉ siết hơn máy chủ: `auth.password_min_length`, `auth.session_days`,
      `auth.totp_issuer`
- [x] Hạn mức `kernel.api_requests`: đếm sau giới hạn theo khách, chỉ chặn người gọi của khách; nhớ xác thực thất bại
      trong request
- [x] Tên miền của khách (`TenantSetting::own_domain`): từ chối địa chỉ IP, cả dạng nhãn cuối hex `0x…` mà trình duyệt
      đọc thành IPv4
- [x] Hai cơ chế cài đặt theo khách song song — cài đặt khách của kernel (`kernel.settings`) và cài đặt theo cây của
      `organizations` — chưa có quy tắc chọn: ghi quy tắc (vd cấu hình kỹ thuật ở kernel, chính sách nghiệp vụ theo
      cây) hay gộp về một chỗ. **Xong:** một hệ hai phạm vi, quy tắc chọn phạm vi đã ghi rõ
- [x] Kernel chưa kiểm chéo giữa hai cài đặt lúc lưu (vd ngôn ngữ mặc định phải thuộc danh sách ngôn ngữ): hiện bỏ
      qua lúc dùng thay vì từ chối lúc lưu. **Xong:** `SettingRule`; `menus` và `content` khai luật ngôn ngữ
- [x] Cài đặt theo cây của `organizations` không có cache: mỗi lần đọc (đăng nhập, làm mới phiên…) là một truy vấn.
      **Xong:** đọc qua cache của `SettingSystem`
- [x] Khách của request trước khi xác thực lấy từ gợi ý chưa xác thực (`Autoxide-Tenant`, `Host`) qua cùng một hàm với
      khách đã xác thực: dễ dùng nhầm cho hạn mức hay chính sách (lỗi đã sửa) — tách hai
      hàm rõ tên. **Xong:** `unverified_tenant` cho request chưa đăng nhập, kiểu `SignedInTenant` cho hạn mức

### 50. Công khai repo (chờ chủ dự án)

- [x] Thử cài như người lạ bằng image đã đăng (cả SQLite và Postgres), sửa README /
      `docs/DEPLOY.md` (EN + VI cùng commit) theo chỗ vấp

### 69. Nền cho ứng dụng đa nền tảng: di động, ngoại tuyến, thời gian thực hai chiều (chủ dự án giao ngày 19/11/2026)

Đặc tả: `docs/steps/69-multiplatform.md` — đọc cùng [`docs/steps/README.md`](steps/README.md).

Core chỉ có API nên app điện thoại, app máy tính, máy bán hàng tại quầy đã dùng được phần lớn; bước này lấp phần còn
thiếu. Các bước nền đã xong: bắt đầu được ngay, song song với 41–49.

- [x] ~~SDK Swift, Kotlin, Dart~~ — **đã bỏ** theo quyết định của chủ dự án: chỉ giữ SDK
      TypeScript (web, React Native, Node); app native / Flutter tự sinh client từ `docs/openapi.json`
- [x] Đồng bộ khi mất mạng: `Module::sync_resources()`, luồng thay đổi theo con trỏ có dấu xoá
      (`<module>_changes` ghi cùng transaction), ghi có điều kiện `If-Match` → `412` kèm bản hiện tại, lô ghi
      `POST /kernel/sync/batch` qua đúng service như REST, con trỏ quá cũ trả `reset`; test đồng thời cả hai database
- [x] WebSocket hai chiều `GET /kernel/events/ws` dùng chung `StreamHub` và bộ lọc quyền của SSE, nối lại không mất
      event, chỉ nhận lệnh điều khiển (đăng ký, đang gõ, online) — ghi dữ liệu vẫn qua REST
- [x] Mua trong ứng dụng: trait `StorePurchases` (App Store Server API, Google Play Developer API, thông báo máy chủ
      có kiểm chữ ký) + bộ giả, `plans` nối vào thuê bao và quyền dùng, gọi lại không cấp trùng; tiền do Apple /
      Google giữ; căn cứ thuế ghi trong quyết định; bộ nối thật cần tài khoản — dừng hỏi chủ dự án
- [x] Hướng dẫn `docs/guides/mobile.md` + `.vi.md`: đăng nhập và làm mới token, PKCE cho app, thông báo đẩy, tải ảnh
      thẳng lên S3, nhận event, đồng bộ ngoại tuyến, mua trong ứng dụng, dùng SDK; ví dụ chạy như test

### Dọn nhỏ sau v0.20.0 (G15)

- [x] Hai bản đọc cờ `true` / `false` của cấu hình (`boolean` ở `auth`, `flag` ở `comments`) chuyển sang
      `autoxide_kernel::config::parse_bool`; `auth` nay bỏ khoảng trắng hai đầu như mọi cờ khác (nới, không phá cấu
      hình cũ); `parse_flag` của `auth` (cài đặt theo khách) giữ nguyên

### G16 — Tài liệu cho người mới (phiên con, 02/12/2026)

- [x] Tài liệu cho người mới (thử 29/11: README → API đầu tiên ~1 phút, đạt mục tiêu < 5 phút):
  - [x] `GETTING-STARTED` / `DEPLOY` tả `main` nhưng lệnh tải cho bản 0.20.0 (dữ liệu mẫu demo, kiểm cổng trước, 404 có
        gợi ý `/api/docs` chưa có trong bản phát hành) → phát hành 0.21 sớm, hoặc ghi "trang này theo `main`; bản đã phát
        hành đọc ở tag" đầu trang (chủ dự án chọn) — chủ dự án chọn phát hành sớm: v0.21.0 (29/11)
  - [x] Biến `API` hai nghĩa: `GETTING-STARTED` đặt `…/api/v1`, các guide đặt gốc rồi viết `$API/api/v1/…` → thống
        nhất kiểu của guide (EN+VI)
  - [x] README: demo Docker in "chạy lại để giữ dữ liệu" trong khi `--rm` không có volume mất dữ liệu; mục "Getting
        started" (dựng từ mã nguồn) trùng tên với `docs/GETTING-STARTED`; "open … and sign in" (trang JSON, không có
        form); mục "Status" nói quản trị viên chỉ tạo bằng dòng lệnh; README 651 dòng — chuyển phần tính năng sang `docs/`
  - [x] DEPLOY mục B+: `printf … >> /var/lib/autoxide/.env` bị từ chối quyền → `| sudo -u autoxide tee -a`; "migration
        ~20 giây" đo được 2–7 giây
  - [x] Thông báo lỗi thiếu cách sửa: cổng bận ở `serve` (gợi ý `AUTOXIDE_HTTP_ADDRESS`); database chưa tạo báo
        "cannot take the migration lock … at line 1021" (nói rõ database không tồn tại, gợi ý tạo); `AUTOXIDE_PORT`
        gõ nhầm không gợi ý `AUTOXIDE_HTTP_ADDRESS`; `serve` lỗi để lại thư mục `data/` rỗng
  - Ghi chú khi xong: README còn ~280 dòng (tính năng → `docs/FEATURES.md`, build từ mã nguồn → `docs/BUILD-FROM-SOURCE.md`, cả hai có `.vi.md`); `serve` dọn tệp SQLite trống do chính nó tạo; lệnh `printf … | sudo -u autoxide tee -a` của DEPLOY chưa chạy thử (cần user hệ thống).

### G17 — gom bản đọc cờ (phiên con, 02/12/2026)

- [x] Gom bản đọc `true`/`false` viết tại chỗ về `autoxide_kernel::config::parse_bool`: `auth` ×3 còn lại, `media` ×2
      (cờ AVIF vẫn báo lỗi khi bản build không có feature `avif`), `content`, `customers`, `analytics`, kernel
      `backup/scheduled.rs` và `event/stream.rs`; chỉ khác là nhận thêm khoảng trắng hai đầu. Không có chỗ nào nằm trong
      module của phiên khác

### G2 — Không để thư viện níu chân (phần đã xong, 02/12/2026)

- [x] Lớp HTTP: `#[endpoint]`, `routes!`, `Routes`, `#[derive(Schema/Params/Validate)]`, `Path`/`Query`/`State`,
      `NoContent`, `Download`, `async_trait`
- [x] `time::Duration` và các kiểu lịch dân sự của kernel (`TimeZone`, `TimeOfDay`, `Weekday`, `DateTime`); đường cũ
      `time::zone` / `from_local` / `parse_clock` / `Timestamp::in_zone` đã gỡ
- [x] Chuyển 39 module sang lớp của kernel theo cụm (cụm 1, cụm 2, phần còn lại); `xtask/library-baseline.txt` rỗng,
      `cargo xtask check` và `cargo autoxide check` chặn phụ thuộc trực tiếp vào thư viện đã có lớp; `read_latest()`
- [x] `Database` thôi trả kết nối SeaORM ở hợp đồng ổn định (kết nối thô chỉ khi bật `unstable`); impl chung
      `Executor for ConnectionTrait` gỡ, `Executor` niêm phong; `ping` / `server_version` / `close` trả `Error`
- [x] Gate dựng binary không bật feature `testing` của kernel (`cargo clippy -p autoxide` trong `gate.sh`)
- [x] `http::build` trả `http::AppRouter` kín; `serve` nhận nó; testkit `Client`, `McpClient`, `TestApp::router()`
      hết lộ `axum`; gỡ đường cũ đổi `StatusCode` / `Method` với kiểu của `http`
- [x] Một luật email cho cả repo (`email::is_valid`: `#[validate(email)]`, `auth`); chặn ký tự vô hình / giả dạng,
      tên miền Unicode phải ở dạng chuẩn IDNA, ngoài ASCII chỉ chữ / số trước `@`
- [x] Gỡ đường cũ của kernel không còn ai dùng (`search::starts_with`, `content_by_token`…); baseline
      `stable-signatures` 46 → 33 dòng
- [x] Nhịp và công cụ nâng thư viện: `cargo xtask deps` (bản lớn còn chậm, crate trùng phiên bản — mọi bản trùng
      có thư viện của workspace thì workspace đã ghim bản mới nhất, phần còn lại chờ thư viện tầng dưới — và cảnh báo
      RUSTSEC đang bỏ qua: ba mục qua `webauthn_rp` 0.3.0, bản mới nhất, chưa gỡ được); `--try <crate>` dựng thử bản
      lớn trong worktree tạm và báo chỗ vỡ; nhịp ghi ở `docs/RELEASING.md`


# Core gồm những gì

[English](FEATURES.md) · Tiếng Việt

Core đã hoàn chỉnh: **mọi bước của lộ trình đã xong** — khung dự án, nền, đăng nhập
cùng role và permission, đăng nhập hai bước, event và audit log, job queue, i18n và
idempotency, email, lưu file, MCP endpoint, module mẫu, công cụ và deploy, passkey, quản lý phiên, xoá tài khoản và xuất dữ liệu, webhook. Kế tiếp là
các module nghiệp vụ. Core có workspace Cargo, gate chất lượng, cấu hình, truy cập database, migration theo
module, hợp đồng module, máy chủ HTTP dưới `/api/v1` kèm OpenAPI, health check, log,
metrics, tracing và CLI. Module `auth` lưu người dùng
với mật khẩu hash bằng Argon2id và cho đăng nhập bằng access token sống ngắn cùng
refresh token xoay vòng (`/api/v1/auth/login`, `/refresh`, `/logout`, `/me`). Quyền truy
cập theo role: mỗi module khai permission của mình, role gom chúng lại
(`/api/v1/auth/roles`), và role `admin` dựng sẵn có tất cả. Quản trị viên đầu tiên
được tạo ở lần chạy đầu (xem [Chạy nhanh](../README.vi.md#chạy-nhanh)) hay bằng `autoxide user create`; sau đó quản trị viên quản lý tài
khoản qua `/api/v1/auth/users`. Người dùng chỉ tự tạo được tài khoản khi đặt
`AUTOXIDE_AUTH_SELF_REGISTRATION=true`. Chương trình và AI agent dùng API key
(`/api/v1/auth/api-keys`): key hành động thay người tạo ra nó, chỉ trong các permission
ghi trên key, và được gửi như access token (`Authorization: Bearer axk1_…`; key ghi sẵn
khách của nó nên không cần header nào khác). Tạo key,
cũng như thêm passkey, phải nhập lại mật khẩu hiện tại; đặt lại mật khẩu thì mọi key và
passkey của tài khoản bị xoá (trừ passkey là bước thứ hai duy nhất của role đòi xác thực hai bước). Người
dùng có thể bật đăng nhập hai bước bằng ứng dụng authenticator (TOTP) kèm recovery
code dùng một lần (`/api/v1/auth/me/mfa`). Mọi thay đổi được giữ trong audit log chỉ
thêm — ai, làm gì, bản ghi nào, lúc nào, trước và sau — xem tại `/api/v1/audit` với
permission `audit.read`. Job chạy nền cũng nằm trong database (không cần Redis): lỗi
thì thử lại với backoff, hỏng hẳn thì được giữ lại (`autoxide jobs failed`, `autoxide
jobs retry`), và chạy theo lịch khi module yêu cầu. `AUTOXIDE_PROCESS_ROLE` tách một
bản triển khai thành tiến trình API và tiến trình worker. Thông báo lỗi có tiếng Anh và
tiếng Việt, chọn bằng header `Accept-Language`. Lệnh ghi gửi kèm header
`Idempotency-Key` gửi lại an toàn: lần gửi lại nhận đúng kết quả lần đầu (trừ kết quả chứa
secret chỉ trả một lần, như API key mới, vốn không bao giờ được lưu: lần gửi lại nhận
`409 idempotency_result_not_kept`). Mail gửi qua
SMTP từ job queue (đặt lại mật khẩu, xác minh email). File lưu trên ổ đĩa hoặc S3. AI
agent gọi hệ thống như công cụ qua MCP ở `/mcp`, đọc resource (hướng dẫn của module, JSON
Schema) và prompt của nó, và tự tìm đường từ `/llms.txt`, trang sinh từ code.

Core gồm những gì, theo thứ tự dựng (xem [`docs/ROADMAP.md`](ROADMAP.md)):

1. Nền: cấu hình, truy cập database, migration theo module, hợp đồng module, một
   kiểu lỗi chung, HTTP dưới `/api/v1`, OpenAPI, health check, log, metrics,
   tracing, CLI
2. Đăng nhập, role và permission, API key cho máy và AI agent
3. MFA (TOTP và recovery code)
4. Event và audit log chỉ thêm
5. Job queue lưu trong database (không cần Redis)
6. i18n (tiếng Anh, tiếng Việt) và idempotency key
7. Email, đặt lại mật khẩu, xác minh email
8. Lưu file (ổ đĩa cục bộ và S3)
9. MCP endpoint để AI agent gọi hệ thống như công cụ
10. Một module mẫu và hướng dẫn viết module
11. Công cụ và deploy: chép dữ liệu giữa SQLite và PostgreSQL, đo hiệu năng, Docker,
    backup và restore, một lệnh kiểm tra (`./gate.sh`)
12. Passkey; 13–14. quản lý tài khoản, webhook, hợp đồng API chặt hơn
15. Thư viện media: ảnh, video, âm thanh, tài liệu trong thư mục lồng nhau, phục vụ
    công khai hay riêng tư ([`docs/MEDIA.vi.md`](MEDIA.vi.md))
16. Nội dung: bài viết và trang nhiều ngôn ngữ, bản nháp và lịch sử, hẹn giờ, danh mục,
    thẻ, tác giả, menu, chuyển hướng, và endpoint công khai cho website
    ([`docs/CONTENT.vi.md`](CONTENT.vi.md))
17. Tính năng AI, mặc định tắt, với nhà cung cấp bạn chọn (Claude, OpenAI, Gemini,
    Ollama…): gợi ý SEO và alt text, dịch bài vào bản nháp, tìm theo ý nghĩa, và permission
    giữ AI agent trong phần việc của nó ([`docs/AI.vi.md`](AI.vi.md))
18. Biểu mẫu: form liên hệ, form đăng ký định nghĩa qua API, máy chủ kiểm câu trả lời,
    giữ lại spam, hộp thư có xuất CSV ([`docs/FORMS.vi.md`](FORMS.vi.md))
19. Bản tin email: danh sách, xác nhận hai bước, huỷ một chạm, chiến dịch gửi theo lô có
    tạm dừng và tiếp tục, bounce, mail cho bài mới ([`docs/NEWSLETTER.vi.md`](NEWSLETTER.vi.md))
20. Bình luận: bình luận hai cấp gắn vào đích bất kỳ, cho người dùng đăng nhập hoặc khách,
    kiểm duyệt theo pipeline cố định, báo cáo, cấm, mail báo trả lời ([`docs/COMMENTS.vi.md`](COMMENTS.vi.md))
21. Menu của website: thanh menu chính, bảng xổ lớn, chân trang; mục trỏ tới địa chỉ hay tới đối
    tượng của module bất kỳ, tự lấy mục con, nhãn có hạn, endpoint công khai có cache
    ([`docs/MENUS.vi.md`](MENUS.vi.md))
22. Tổ chức và danh tính: cây tổ chức trong mỗi khách (trụ sở, vùng, cửa hàng…) với quyền theo một
    nút hay một nhánh, cài đặt kế thừa theo cây, website riêng của từng nút, hồ sơ công khai của cửa
    hàng; tài khoản người mua tách khỏi nhân sự, lời mời, đăng nhập bằng link, uỷ quyền theo chuỗi
    khách, quyền vào hỗ trợ có thời hạn; danh mục đơn vị hành chính Việt Nam cho địa chỉ
    ([`docs/ADDRESS.vi.md`](ADDRESS.vi.md))

## Chi tiết về tài khoản, file, mail và webhook

Mặc định mỗi địa chỉ client được gửi 600 request mỗi phút
(`AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`), và một email bị khoá đăng nhập 15 phút sau 5
lần sai. Chạy sau reverse proxy thì đặt `AUTOXIDE_HTTP_CLIENT_IP_HEADER` (ví dụ
`X-Forwarded-For`) để phân biệt client theo địa chỉ của chính họ thay vì của proxy.

Người dùng cũng có thể đăng nhập bằng passkey (Face ID, vân tay, khoá bảo mật) thay cho
mật khẩu. Đặt `AUTOXIDE_AUTH_PASSKEY_RP_ID` bằng tên miền của trang (và
`AUTOXIDE_AUTH_PASSKEY_ORIGINS` khi ứng dụng web chạy ở tên miền con); người dùng đã đăng
nhập thêm passkey bằng `POST /api/v1/auth/me/passkeys/registration` và
`POST /api/v1/auth/me/passkeys`, rồi đăng nhập bằng `POST /api/v1/auth/login/passkey/options`
và `POST /api/v1/auth/login/passkey` — không cần email. `options` trả về đưa thẳng vào
`PublicKeyCredential.parseCreationOptionsFromJSON()` / `parseRequestOptionsFromJSON()` của
trình duyệt.

Đăng nhập bằng Google, Microsoft, GitHub hay nhà cung cấp OpenID Connect bất kỳ tắt mặc định;
bật bằng `AUTOXIDE_AUTH_OIDC=true`, rồi mỗi khách thêm nhà cung cấp của mình bằng
`POST /api/v1/auth/oidc-providers` (permission `auth.oidc.manage`). Tài khoản sẵn có chỉ được liên
kết khi cả hai phía đã xác minh email, và đăng nhập hai bước vẫn áp dụng. Xem
[`docs/guides/oidc.vi.md`](guides/oidc.vi.md).

Người dùng có permission `files.upload` tải file lên bằng cách gửi nguyên nội dung tới
`POST /api/v1/files?name=report.pdf` kèm `Content-Type` của nó, rồi xem danh sách, tải
xuống (`GET /api/v1/files/{id}/content`) và xoá file của mình; `files.manage` với tới
file của mọi người. File tải lên tối đa 25 MiB (`AUTOXIDE_FILES_MAX_BYTES`) và, khi bạn
đặt `AUTOXIDE_FILES_ALLOWED_TYPES` (ví dụ `image/*,application/pdf`), chỉ thuộc các loại
đó.

File tải lên được lưu trong `data/files` cho tới khi bạn đặt `AUTOXIDE_FILES_S3_BUCKET`
(kèm `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, và `AWS_ENDPOINT_URL`
cho dịch vụ tương thích S3 như Cloudflare R2). Backup `data/files` cùng lúc với
database.

Mail được ghi thành file `.eml` vào `data/mail` cho tới khi bạn đặt
`AUTOXIDE_MAIL_SMTP_URL` (ví dụ `smtps://user:password@smtp.example.com:465`) và
`AUTOXIDE_MAIL_FROM`.

Người dùng quên mật khẩu gọi `POST /api/v1/auth/password-reset` kèm email và nhận qua
mail một token dùng một lần, có hạn 30 phút; rồi gọi
`POST /api/v1/auth/password-reset/confirm` kèm token và mật khẩu mới. Câu trả lời
giống nhau dù email có tài khoản hay không. Đặt `AUTOXIDE_AUTH_PASSWORD_RESET_URL` (ví
dụ `https://app.example.com/reset?token={token}`) để gửi đường dẫn tới trang của bạn
thay vì token trần.

Người dùng đã đăng nhập tự đổi mật khẩu bằng `POST /api/v1/auth/me/password` (phải
nhập mật khẩu hiện tại). Quản trị viên đặt được mật khẩu đầu tiên cho tài khoản tạo
không kèm mật khẩu (`PUT /api/v1/auth/users/{id}/password`), nhưng không thay được
mật khẩu người khác đã có.

Mỗi lần đăng nhập là một phiên, có tên là `session_id` trong response token. Người dùng
xem các phiên của mình — thiết bị và lần hoạt động gần nhất — ở
`GET /api/v1/auth/me/sessions`, đăng xuất một phiên bằng
`DELETE /api/v1/auth/me/sessions/{id}`, hoặc mọi phiên khác bằng
`DELETE /api/v1/auth/me/sessions?keep={session_id của mình}`. Người dùng tải mọi dữ liệu
máy chủ giữ về mình bằng `GET /api/v1/auth/me/export` và xoá tài khoản bằng
`DELETE /api/v1/auth/me` (phải nhập mật khẩu hiện tại); sau đó mọi module tự xoá dữ liệu
về người đó. Quản trị viên tìm người dùng bằng `GET /api/v1/auth/users?search=ada`, đăng
xuất một người ở mọi nơi (`DELETE /api/v1/auth/users/{id}/sessions`) và xoá tài khoản
(`DELETE /api/v1/auth/users/{id}`). Quản trị viên không làm được những việc này với người
có permission mà mình không có.

Hệ thống khác nhận event qua webhook: có permission `webhooks.manage` thì đăng ký một địa
chỉ `https://` cùng các event muốn nhận ở `POST /api/v1/webhooks` (danh sách event ở
`GET /api/v1/webhooks/events`). Mỗi event được gửi bằng một request `POST` có chữ ký theo
[Standard Webhooks](https://www.standardwebhooks.com), nên bên nhận kiểm được bằng thư
viện có sẵn và secret nhận lúc tạo. Lần gửi lỗi được thử lại trong khoảng hai giờ;
`GET /api/v1/webhooks/{id}/deliveries` cho biết đã gửi gì và cái gì lỗi. Webhook chỉ gửi
tới địa chỉ public: địa chỉ trong mạng riêng hay máy này (`localhost`, `10.x`, `192.168.x`,
`169.254.x`…) bị từ chối, trừ khi đặt `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true` vì máy
nhận chạy trong mạng của bạn.

Tài khoản mới nhận một mail đề nghị xác nhận địa chỉ; token trong đó (hạn 24 giờ)
được xác nhận bằng `POST /api/v1/auth/email-verification/confirm`, sau đó
`email_verified_at` cho biết lúc xác minh. Muốn đổi email, người dùng gọi
`POST /api/v1/auth/me/email` kèm địa chỉ mới và mật khẩu: email chỉ đổi khi địa chỉ
mới được xác nhận theo cùng cách. Khi đó địa chỉ cũ nhận một mail báo, kèm token (hạn 7
ngày) để báo một lần đổi mà chủ tài khoản không làm: `POST /api/v1/auth/email-change/report`
đăng xuất tài khoản ở mọi nơi, bỏ mật khẩu, passkey, API key (xác thực hai bước bằng TOTP giữ nguyên, cả passkey có
trước lần đổi mà là bước thứ hai duy nhất của role đòi xác thực hai bước), trả lại địa chỉ cũ khi nó còn trống, rồi gửi mail đặt lại mật khẩu tới đó. Đặt
`AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL` và `AUTOXIDE_AUTH_EMAIL_CHANGE_REPORT_URL` để các mail
này dẫn tới trang của bạn.

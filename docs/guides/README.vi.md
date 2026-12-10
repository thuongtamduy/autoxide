# Hướng dẫn

Hướng dẫn theo tình huống cho API của Autoxide. Mỗi hướng dẫn có ví dụ `curl`, chạy như test với mỗi bản build,
và ví dụ TypeScript dùng SDK ở [`sdk/typescript`](../../sdk/typescript/).

Tiếng Anh: [`README.md`](README.md).

Ví dụ `curl` gửi JSON bằng `--json '…'`, cần curl 7.82 trở lên (`curl --version`). Với curl cũ hơn, thay
`--json '…'` bằng `-H 'Content-Type: application/json' -H 'Accept: application/json' -d '…'`.

Ví dụ tạo `Idempotency-Key` mới bằng `$(uuidgen)`. Máy không có `uuidgen` (image Linux tối giản hay thiếu) thì header
gửi đi rỗng và API trả `idempotency_key_required`: thay bằng `$(cat /proc/sys/kernel/random/uuid)`, hoặc cài
`uuid-runtime` (Debian, Ubuntu) / `util-linux`.

- [Dựng ứng dụng web](web-app.vi.md): CORS, client TypeScript, token và refresh, permission, `ETag`, lỗi, file, cập nhật tức thời, việc nào gọi endpoint nào, cả file `api.ts`
- [Đăng nhập và giữ phiên đăng nhập](authentication.vi.md): access token và refresh token, đăng xuất
- [Đăng nhập bằng Google, Microsoft, GitHub hay OpenID Connect](oidc.vi.md): nhà cung cấp theo khách, liên kết tài khoản an toàn
- [Đồng bộ nhân viên từ hệ thống danh tính (SCIM 2.0)](scim.vi.md): Entra ID, Okta và Google Workspace tạo, sửa, khoá tài khoản nhân viên
- [API key cho chương trình và AI agent](api-keys.vi.md): ít permission nhất, giới hạn tốc độ, thu hồi
- [Gọi lại an toàn](retries.vi.md): `Idempotency-Key`
- [Đọc danh sách dài](pagination.vi.md): `limit`, `cursor`, `order`
- [Đọc lỗi](errors.vi.md): `code`, `errors`, `Retry-After`
- [Nối AI agent qua MCP](mcp.vi.md): key cho agent, cấu hình client, các tool
- [Nội dung chưa tin cậy: agent không bị dữ liệu điều khiển](untrusted-content.vi.md): `_meta` `autoxide/untrusted`, `x-autoxide-untrusted`, ít permission nhất, duyệt
- [Kết nối client MCP bằng đăng nhập OAuth](mcp-oauth.vi.md): Claude, ChatGPT và client khác không cần key, trang consent, thu hồi
- [Truy vấn API bằng GraphQL](graphql.vi.md): một request đọc nhiều thứ, connection, lỗi mang `code` của REST, giới hạn
- [Nhận event theo thời gian thực](realtime-events.vi.md): Server-Sent Events, `Last-Event-ID`, giới hạn
- [Gửi event tới hệ thống khác bằng webhook](webhooks.vi.md): chữ ký, event thử, lịch sử gửi, thử lại và tạm dừng, gửi lại, thay secret không gián đoạn
- [Tải file lên](files.vi.md): một cách cho ổ đĩa, S3 và R2 — bắt đầu, gửi nội dung tới địa chỉ được cấp, hoàn tất; file lớn theo từng phần, gửi tiếp sau khi rớt mạng, kiểm loại thật
- [Mail: thư thử, thư bị dội và danh sách chặn](mail.vi.md): kiểm thư có tới, vì sao một người không nhận được thư, dội và khiếu nại từ nhà cung cấp
- [Thử thay đổi trong sandbox](sandbox.vi.md): bản thử của khách, đối tác giả lập, hộp thư giả
- [Gói và hạn mức cho khách](plans.vi.md): gói là dữ liệu, gán gói cho khách, mức riêng của khách, khách thấy gì khi hết hạn mức
- [Feature flag: mở dần một tính năng mới](feature-flags.vi.md): ghi đè của khách, phần trăm người dùng, mặc định; đọc flag của chính mình
- [Nhập dữ liệu hàng loạt: file CSV và Excel](bulk-import.vi.md): importer, chạy thử, tiến độ và lỗi từng dòng, huỷ; cho module có importer
- [Làm app điện thoại hay app máy tính](mobile.vi.md): SDK, token và PKCE, thông báo đẩy, đồng bộ khi mất mạng, event thời gian thực
- [Viết một bộ nối nhà cung cấp](provider-adapters.vi.md): bộ nối SMS, thông báo đẩy hay mail của riêng bạn: tài khoản theo khách, secret, webhook, test không ra mạng (cho người phát triển)

Cho lập trình viên mở rộng core:

- [Module đầu tiên](first-module.vi.md): `cargo xtask new-module --minimal`, một endpoint dưới 50 dòng, rồi thêm từng phần
- [Sổ công thức cho module](module-recipes.vi.md): thêm trường, danh sách, permission, việc nền, tool MCP — mỗi công thức trỏ tới code thật
- [Viết module ở repo riêng của bạn](writing-a-module.vi.md): module và máy chủ của bạn bên cạnh các module chính thức, test trên cả hai database, không cần fork
- [Chuyển module của bạn sang bản Autoxide mới hơn](upgrading-modules.vi.md): đọc `### Breaking (Rust)`, đổi tag, lỗi biên dịch hay gặp và cách sửa
- [Thùng rác: xoá mềm trong một module](trash.vi.md): xoá vào thùng rác, khôi phục, xoá vĩnh viễn, job dọn hằng ngày, giá trị duy nhất của dòng sống
- [Lỗi biên dịch Rust hay gặp khi viết module](rust-errors.vi.md): chín lỗi của tuần đầu, nghĩa của chúng ở đây và cách sửa (cho người phát triển)

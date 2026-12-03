# Hướng dẫn

Hướng dẫn theo tình huống cho API của Autoxide. Mỗi hướng dẫn có ví dụ `curl`, chạy như test với mỗi bản build,
và ví dụ TypeScript dùng SDK ở [`sdk/typescript`](../../sdk/typescript/).

Tiếng Anh: [`README.md`](README.md).

Ví dụ `curl` gửi JSON bằng `--json '…'`, cần curl 7.82 trở lên (`curl --version`). Với curl cũ hơn, thay
`--json '…'` bằng `-H 'Content-Type: application/json' -H 'Accept: application/json' -d '…'`.

- [Dựng ứng dụng web](web-app.vi.md): CORS, client TypeScript, token và refresh, permission, `ETag`, lỗi, tải ảnh, việc nào gọi endpoint nào, cả file `api.ts`
- [Hiện bài viết và ảnh trên website](website.vi.md): endpoint công khai, `srcset` và WebP, ETag và 304
- [Mở một cửa hàng: đơn đầu tiên từ sản phẩm tới hoá đơn điện tử](shop.vi.md): bật bộ nối, tài khoản nhà cung cấp, sản phẩm, giỏ vãng lai, MoMo, GHN, eSMS, SePay eInvoice
- [Dựng trang chủ của cửa hàng từ API](storefront.vi.md): vị trí và banner, bộ sưu tập, thương hiệu và liên hệ, cache
- [Đăng nhập và giữ phiên đăng nhập](authentication.vi.md): access token và refresh token, đăng xuất
- [Đăng nhập bằng Google, Microsoft, GitHub hay OpenID Connect](oidc.vi.md): nhà cung cấp theo khách, liên kết tài khoản an toàn
- [Đồng bộ nhân viên từ hệ thống danh tính (SCIM 2.0)](scim.vi.md): Entra ID, Okta và Google Workspace tạo, sửa, khoá tài khoản nhân viên
- [API key cho chương trình và AI agent](api-keys.vi.md): ít permission nhất, giới hạn tốc độ, thu hồi
- [Gọi lại an toàn](retries.vi.md): `Idempotency-Key`
- [Đọc danh sách dài](pagination.vi.md): `limit`, `cursor`, `order`
- [Nâng cấp client: mọi danh sách là một trang](list-pages-upgrade.vi.md): `data` + `pagination`, `count`, thứ tự mặc định, tool MCP
- [Đọc lỗi](errors.vi.md): `code`, `errors`, `Retry-After`
- [Nối AI agent qua MCP](mcp.vi.md): key cho agent, cấu hình client, các tool
- [Nội dung chưa tin cậy: agent không bị dữ liệu điều khiển](untrusted-content.vi.md): `_meta` `autoxide/untrusted`, `x-autoxide-untrusted`, ít permission nhất, duyệt
- [Kết nối client MCP bằng đăng nhập OAuth](mcp-oauth.vi.md): Claude, ChatGPT và client khác không cần key, trang consent, thu hồi
- [Truy vấn API bằng GraphQL](graphql.vi.md): một request đọc nhiều thứ, connection, lỗi mang `code` của REST, giới hạn
- [Nhận event theo thời gian thực](realtime-events.vi.md): Server-Sent Events, `Last-Event-ID`, giới hạn
- [Tải file lớn thẳng lên nơi lưu](direct-uploads.vi.md): link đã ký tới S3, xác nhận, kiểm file
- [Thử thay đổi trong sandbox](sandbox.vi.md): bản thử của khách, đối tác giả lập, đem bản nháp về
- [Tự động hoá công việc bằng luật](automations.vi.md): kích hoạt, điều kiện, tool MCP làm hành động, duyệt, cảnh báo số liệu bất thường
- [Làm app điện thoại hay app máy tính](mobile.vi.md): SDK, token và PKCE, thông báo đẩy, đồng bộ khi mất mạng, WebSocket, mua trong ứng dụng
- [Thêm khối cho trang dựng từ khối](page-blocks.vi.md): khai khối, props, dữ liệu lúc đọc trang, AI thấy gì (cho người phát triển)
- [Viết một bộ nối nhà cung cấp](provider-adapters.vi.md): tài khoản theo khách, secret, webhook, test không ra mạng (cho người phát triển)
- [Gửi SMS qua eSMS](providers/esms.vi.md): lấy gì ở eSMS, cấu hình tài khoản của khách, thử kết nối, lỗi (thử nghiệm)
- [Xác nhận chuyển khoản bằng SePay](sepay.vi.md): tài khoản SePay riêng của từng khách, địa chỉ webhook, thanh toán VietQR tự được xác nhận (thử nghiệm)
- [Xuất hoá đơn điện tử qua SePay eInvoice](sepay-einvoice.vi.md): tài khoản SePay eInvoice riêng của từng khách, gửi gì và không gửi gì tới cơ quan thuế (thử nghiệm)
- [Nhận thanh toán qua MoMo](providers/momo.vi.md): mỗi khách một tài khoản MoMo doanh nghiệp riêng, link thanh toán, thông báo kết quả, hoàn tiền (thử nghiệm)

Cho lập trình viên mở rộng core:

- [Module đầu tiên](first-module.vi.md): `cargo xtask new-module --minimal`, một endpoint dưới 50 dòng, rồi thêm từng phần
- [Sổ công thức cho module](module-recipes.vi.md): thêm trường, danh sách, permission, việc nền, tool MCP — mỗi công thức trỏ tới code thật
- [Viết module ở repo riêng của bạn](writing-a-module.vi.md): module và máy chủ của bạn bên cạnh các module chính thức, test trên cả hai database, không cần fork
- [Chuyển module của bạn sang bản Autoxide mới hơn](upgrading-modules.vi.md): đọc `### Breaking (Rust)`, đổi tag, lỗi biên dịch hay gặp và cách sửa
- [Lỗi biên dịch Rust hay gặp khi viết module](rust-errors.vi.md): chín lỗi của tuần đầu, nghĩa của chúng ở đây và cách sửa (cho người phát triển)

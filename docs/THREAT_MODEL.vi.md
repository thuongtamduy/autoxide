# Mô hình mối đe doạ của core

*English: [THREAT_MODEL.md](THREAT_MODEL.md)*

> **Đây là gì:** mô hình của nhóm duy trì về những thứ kẻ tấn công có thể nhắm tới trong một máy chủ Autoxide, những
> chốt chặn (control) đang có và những gì còn mở. Tài liệu được viết với AI hỗ trợ, dựa trên code, làm đầu vào cho một
> đợt kiểm thử xâm nhập (penetration test) do người ngoài dự án thực hiện. Đây **không** phải kiểm toán và không khẳng
> định Autoxide không có lỗ hổng. Muốn báo lỗi, làm theo [`SECURITY.vi.md`](../SECURITY.vi.md).

- **Ngày:** 2026-12-04, nhánh `develop` của loạt `0.x` trước `1.0.0-rc.1` (bản đầu 2026-11-26)
- **Cập nhật:** 04/12/2026 — sáu dòng Trung bình đã có control và thành Thấp: webhook ra theo nhánh, tự động hoá
  kiểm lại thu hồi, luồng event xét lại mỗi 10 giây, mỗi lệnh ghi của lô đồng bộ đều được đếm, bảng hạn mức có khoá
  và được dọn, `AUTOXIDE_SECRET_KEY` bắt buộc ở production
- **Mục lộ trình:** bước 71, G13 ([`docs/ROADMAP.md`](ROADMAP.md))
- **Dựa trên:** [đợt rà soát tháng 11/2026](security/review-2026-11.md) (rà code và test hộp đen) và
  [đợt test bảo mật và hiệu năng tháng 11/2026](security/pentest-2026-11/README.vi.md) (29.566 case trên cả hai
  database)
- **Cách làm:** [STRIDE](https://learn.microsoft.com/en-us/azure/security/develop/threat-modeling-tool-threats) theo
  từng ranh giới tin cậy (trust boundary) — **S**poofing (giả danh), **T**ampering (sửa lén), **R**epudiation (chối
  bỏ), **I**nformation disclosure (lộ thông tin), **D**enial of service (làm nghẽn), **E**levation of privilege
  (leo thang quyền)

## Mục lục

1. [Cách đọc tài liệu này](#cách-đọc-tài-liệu-này)
2. [Phạm vi và giả định](#phạm-vi-và-giả-định)
3. [Tài sản](#tài-sản)
4. [Các bên](#các-bên)
5. [Ranh giới tin cậy và luồng dữ liệu](#ranh-giới-tin-cậy-và-luồng-dữ-liệu)
6. Mối đe doạ theo ranh giới: [B1 HTTP](#b1-client--lớp-http) · [B2 MCP, OAuth, GraphQL](#b2-giao-thức-cho-agent-và-truy-vấn-mcp-oauth-graphql)
   · [B3 danh tính và quyền](#b3-danh-tính-phiên-và-quyền) · [B4 khách ↔ khách](#b4-khách--khách-và-nhánh--nhánh)
   · [B5 module ↔ kernel](#b5-module--kernel) · [B6 database và kho file](#b6-core--database-và-kho-file)
   · [B7 nhà cung cấp ngoài](#b7-core--nhà-cung-cấp-bên-ngoài) · [B8 AI](#b8-core--nhà-cung-cấp-ai)
   · [B9 người vận hành](#b9-người-vận-hành--máy-chủ)
7. [Ngoài phạm vi](#ngoài-phạm-vi) và [Trách nhiệm của người vận hành](#trách-nhiệm-của-người-vận-hành)
8. [Rủi ro còn lại chưa có control đủ](#rủi-ro-còn-lại-chưa-có-control-đủ)
9. [Dùng tài liệu này cho đợt kiểm thử bên ngoài](#dùng-tài-liệu-này-cho-đợt-kiểm-thử-bên-ngoài)
10. [Control cần kiểm chứng](#control-cần-kiểm-chứng)

## Cách đọc tài liệu này

Mỗi ranh giới có cùng các phần:

- **Tài sản** — thứ kẻ tấn công muốn có ở ranh giới đó.
- **Điểm vào** — nơi dữ liệu đi qua ranh giới.
- **Giả định tin cậy** — điều thiết kế coi là đúng. Một bài test phá được giả định là một phát hiện.
- **Bảng STRIDE** — mối đe doạ → control đang có → rủi ro còn lại → mức. Control ghi nơi nó nằm: đường dẫn code (tính
  từ gốc repo; `kernel/…` là viết tắt của `crates/kernel/src/…`), một chủ đề của [`docs/DECISIONS.md`](DECISIONS.md)
  hoặc một luật của `cargo xtask check`. Control ghi **(cần kiểm chứng)** là control do thiết kế hay tài liệu mô tả,
  nhưng chưa được lần theo trọn trong code khi viết tài liệu này; danh sách ở cuối, mục
  [Control cần kiểm chứng](#control-cần-kiểm-chứng).

**Mức** là rủi ro còn lại sau khi đã tính control hiện có, không phải mối đe doạ khi chưa có control:

| Mức | Nghĩa |
| --- | ----- |
| **Cao** | Kẻ tấn công thực tế lấy được dữ liệu của khách khác, tiền hay tài khoản, hoặc đánh sập dịch vụ với chi phí thấp. Không có mục nào ở thời điểm viết. |
| **Trung bình** | Lỗ thật: control chỉ có một phần, phụ thuộc vào một bước của người vận hành, hoặc hỏng trong điều kiện kẻ tấn công tạo ra được. |
| **Thấp** | Rủi ro còn lại cần điều kiện bất thường hay người bên trong được tin, hoặc tác động nhỏ. Các dòng "chưa thấy" đều là Thấp. |

Phát hiện của các đợt trước giữ mã cũ: `H-`, `M-`, `L-`, `I-`, `P-` (rà soát) và `PT-` (đợt test).

## Phạm vi và giả định

**Trong phạm vi:** core phát hành từ repo này — binary `autoxide`, kernel (`crates/kernel`), lớp host
(`crates/host`: log, số đo, trace), các module chính thức trong `modules/` (bật mặc định) và các module thử nghiệm
(tắt mặc định, xem [`docs/MODULES.vi.md`](MODULES.vi.md)), CLI, và các file triển khai (`Dockerfile`, `compose*.yml`,
`deploy/`).

**Mô hình triển khai.** Autoxide tự cài: người cài (**người vận hành**) chạy binary hay container, chọn database, kho
file và nhà cung cấp, đặt secret qua cấu hình. Dự án không vận hành dịch vụ nào.

**Giả định** (bài test phá được một giả định là phát hiện; bản cài không đáp ứng một giả định là lỗi của người vận
hành):

- **Người vận hành được tin.** Ai có shell trên máy chủ, biến môi trường, database hay bản sao lưu đều làm được mọi
  thứ; các control dưới đây bảo vệ khách khỏi nhau và khỏi người ngoài, không bảo vệ khỏi người vận hành. Nhưng
  **người ghi được database không phải lúc nào cũng là người vận hành**: credential database bị lộ, bản sao bị chiếm
  hay một lỗ chèn mã ở chỗ khác trao quyền đó cho người ngoài. Các dòng về phát hiện sửa lén (chuỗi audit và sổ cái,
  secret đã niêm phong) nói về kẻ tấn công đó.
- **TLS kết thúc** ở reverse proxy hay load balancer phía trước; bản thân máy chủ nói HTTP
  ([`docs/DEPLOY.vi.md`](DEPLOY.vi.md)). `AUTOXIDE_HTTP_CLIENT_IP_HEADER` / `AUTOXIDE_HTTP_TRUSTED_PROXIES` chỉ đặt khi
  có proxy như vậy (`kernel/config/http.rs`).
- **Database, kho file (thư mục cục bộ hay tương thích S3) và mạng nội bộ** chỉ máy chủ và người vận hành với tới.
- **Secret đến từ cấu hình.** `AUTOXIDE_SECRET_KEY` và `AUTOXIDE_AUTH_TOKEN_SECRET` được đặt giá trị ngẫu nhiên ở
  production; giá trị mẫu của `.env.example` bị từ chối lúc khởi động (H-3; `kernel/security/secret.rs`,
  `modules/auth/src/config.rs`). Mỗi cấu hình khai một lần, đọc qua `ConfigReader` (gate `env-access`); secret theo
  khách đi qua API cấu hình và được niêm phong (seal).
- **An toàn bộ nhớ.** `unsafe_code = "forbid"` cho mọi crate của workspace (`Cargo.toml`); bản release giữ kiểm tràn
  số (tràn là 500, không quay vòng — PT-5).
- **Cả hai database.** Mọi tính năng chạy trên SQLite và PostgreSQL; control chỉ đúng trên một bên là một phát hiện.

**Chế độ.** `AUTOXIDE_TENANCY_MODE=single` phục vụ một khách mặc định, bỏ qua `Host` và header khách. `multi` phục vụ
nhiều khách trong một tiến trình; đây là chế độ có nhiều ranh giới nhất và là chế độ cần test.

## Tài sản

| Tài sản | Nằm ở đâu | Vì sao quan trọng | Ranh giới |
| ------- | --------- | ----------------- | --------- |
| Dữ liệu khách | mọi bảng cấp khách, theo `tenant_id` (và `org_id` cho dữ liệu theo nhánh); file của khách dưới tiền tố của khách trong kho file | Lời hứa của sản phẩm: khách không bao giờ thấy dữ liệu khách khác, nhánh không thấy dữ liệu nhánh khác | B1, B2, B4, B6 |
| Dữ liệu cá nhân | tài khoản (`auth`), khách hàng, đơn hàng, lịch hẹn, hỗ trợ, hội thoại, biểu mẫu, bản tin, tuân thủ (eKYC) | Luật bảo vệ dữ liệu cá nhân Việt Nam; xuất và xoá theo yêu cầu ([`docs/COMPLIANCE.vi.md`](COMPLIANCE.vi.md)) | B3, B4, B6, B8 |
| Secret và khoá | `AUTOXIDE_SECRET_KEY` (khoá gốc), `AUTOXIDE_AUTH_TOKEN_SECRET`, secret nhà cung cấp theo khách đã niêm phong, kho khoá `AUTOXIDE_KEY_STORE` (tenant key), `kernel_data_keys` (khoá chuỗi audit) | Ai giữ được thì giả được token hay mở được giá trị đã niêm phong | B3, B6, B9 |
| Credential | mật khẩu (Argon2id), secret TOTP, passkey, refresh token, API key `axk1_…`, token OAuth `axo1_`/`axr1_`, token SCIM, token dùng một lần (đặt lại mật khẩu, link đăng nhập, lời mời) | Chiếm tài khoản | B1, B2, B3 |
| Mô hình phân quyền | role, membership kèm điều kiện, uỷ quyền, lần cấp hỗ trợ, chia sẻ bản ghi, phạm vi API key, grant OAuth | Leo thang quyền | B3 |
| Nhật ký kiểm toán | `modules/audit` (chuỗi băm có khoá, checkpoint có chữ ký ngoài database) | Chối bỏ; bằng chứng sau sự cố | B3, B6 |
| Sổ sách tiền | `ledger` (bút toán chỉ thêm, chuỗi băm), thanh toán, hoàn tiền, ví trả trước; tiền thật do đối tác có giấy phép giữ, core không bao giờ giữ | Gian lận, quyết toán sai | B5, B7 |
| Tính sẵn sàng | máy chủ HTTP, hàng đợi job, outbox, kết nối ghi database | Mọi khách trên một máy chủ dùng chung | B1, B2, B6 |
| Ngân sách nhà cung cấp và AI | tin SMS, token AI, lệnh gọi ra ngoài do khách hay người vận hành trả tiền | Lạm dụng chi phí | B7, B8 |

## Các bên

| Bên | Credential | Được tin làm gì |
| --- | ---------- | --------------- |
| Khách vãng lai | không | route công khai của một khách (cửa hàng, nội dung đã đăng, biểu mẫu, bình luận, tìm kiếm công khai) |
| Người mua | access token của tài khoản người mua | bản ghi của chính họ; không bao giờ dữ liệu nhân sự |
| Nhân sự của khách | access token, có thể kèm TOTP / passkey; permission từ role, có thể giới hạn theo đơn vị tổ chức và điều kiện (dải IP, khung giờ) | điều permission cho phép, trong khách và nhánh của họ |
| Quản trị viên của khách | như nhân sự, giữ permission tương đương quản trị | mọi thứ trong khách của mình; **không** khách khác (xem [`SECURITY.vi.md`](../SECURITY.vi.md), "Những gì không tính là lỗ hổng") |
| Máy / AI agent | API key `axk1_…` (phạm vi ∩ quyền hiện tại của chủ key, rào IP và danh sách bản ghi tuỳ chọn) | phạm vi của key; không bao giờ hơn chủ key |
| Client MCP (OAuth) | access token OAuth `axo1_…` do máy chủ uỷ quyền có sẵn cấp | permission của grant ∩ quyền hiện tại của người dùng, cho một resource (`/mcp`, `/mcp/<module>`, `/api/v1`) |
| Client SCIM | token SCIM gắn với quyền của người tạo | cấp tài khoản trong tầm của người tạo |
| Nhân sự nền tảng | tài khoản của khách nền tảng có permission `kernel.tenants.*` | vận hành các khách; vào một khách chỉ bằng lần cấp hỗ trợ có thời hạn |
| Khách cha | uỷ quyền | làm việc ở khách con, tại một nút, với permission của một role |
| Nhà cung cấp | URL webhook theo khách + chữ ký của nhà cung cấp | báo thanh toán, tiền vào ngân hàng, trạng thái vận đơn |
| Người vận hành | shell trên máy chủ, môi trường, database, CLI | mọi thứ (ngoài phạm vi) |
| Tác giả module ngoài | code biên dịch vào binary | mọi thứ tiến trình làm được (xem B5) |

## Ranh giới tin cậy và luồng dữ liệu

```mermaid
flowchart TB
  subgraph Internet["Không tin: internet"]
    C["Trình duyệt, ứng dụng,<br/>AI agent, SDK"]
    P["Callback nhà cung cấp<br/>(thanh toán, sao kê, vận chuyển)"]
  end
  RP["Reverse proxy<br/>(TLS, của người vận hành)"]
  subgraph Server["Tiến trình Autoxide"]
    H["B1 lớp HTTP<br/>REST, route công khai, SSE / WebSocket,<br/>upload, đồng bộ ngoại tuyến"]
    A["B2 MCP, máy chủ OAuth,<br/>GraphQL"]
    K["B3 danh tính và quyền<br/>(kernel + module auth)"]
    M["B5 module<br/>(bảng riêng, trait, event)"]
    J["Job, outbox,<br/>bộ phát event"]
  end
  subgraph Data["Hạ tầng của người vận hành"]
    DB[("B6 database điều khiển +<br/>nơi đặt khách<br/>SQLite / PostgreSQL")]
    FS[("Kho file:<br/>thư mục hay S3")]
    KS[("Kho khoá,<br/>checkpoint audit")]
  end
  subgraph Out["Bên thứ ba do khách hay người vận hành chọn"]
    X["B7 thanh toán, ngân hàng, vận chuyển, SMS,<br/>hoá đơn điện tử, mail, webhook ra,<br/>OIDC, web push"]
    AI["B8 nhà cung cấp AI"]
  end
  OP["B9 người vận hành:<br/>CLI, môi trường"]
  C -->|HTTPS| RP
  P -->|HTTPS| RP
  RP -->|HTTP| H
  RP -->|HTTP| A
  H --> K
  A --> K
  K --> M
  M --> DB
  M --> FS
  J --> DB
  J --> X
  M --> AI
  K --> KS
  OP --> DB
  OP --> KS
  OP -.-> Server
```

B4 (khách ↔ khách và nhánh ↔ nhánh) không phải một đường trên hình: nó chạy qua mọi ô, vì các khách dùng chung một
tiến trình và, mặc định, một database.

| Ranh giới | Từ → tới | Thứ đi qua |
| --------- | -------- | ---------- |
| B1 | client → lớp HTTP | request REST, request công khai, luồng event, upload, lô đồng bộ ngoại tuyến |
| B2 | agent / client → MCP, OAuth, GraphQL | lệnh gọi tool JSON-RPC, luồng uỷ quyền OAuth, truy vấn GraphQL chiếu lên REST |
| B3 | người gọi → danh tính và permission | credential, phiên, key, grant, step-up, vào hỗ trợ |
| B4 | khách → khách, nhánh → nhánh | xác định khách, truy vấn có lọc khách, nơi đặt, dời khách, sandbox, xuất dữ liệu |
| B5 | module → kernel, module → module | trait, event, bảng, module ngoài biên dịch chung |
| B6 | core → database và kho file | truy vấn, migration, sao lưu, chuỗi audit và sổ cái, khoá lưu trữ |
| B7 | core ↔ nhà cung cấp | callback vào, lệnh gọi ra địa chỉ do người dùng chọn |
| B8 | core → nhà cung cấp AI | prompt chứa nội dung của khách, kết quả của mô hình |
| B9 | người vận hành → máy chủ | lệnh CLI, môi trường, kho khoá, telemetry |

---

## B1. Client ↔ lớp HTTP

**Tài sản:** tính sẵn sàng của API; ánh xạ request → khách; credential trên đường truyền; dữ liệu khách trong
response; phiên trình duyệt trên website của khách.

**Điểm vào:** mọi route REST dưới `/api/v1/` (`docs/openapi.json`: 1.368 operation, 185 công khai);
`/api/v1/openapi.json`, `/api/v1/openapi/{file}`, `/api/docs` (bật khi cần), `/llms.txt`, `/llms-full.txt`,
`/.well-known/api-catalog`, `/`; `/health/*`; `/metrics` (`AUTOXIDE_HTTP_METRICS`, có thể ở cổng riêng bằng
`AUTOXIDE_HTTP_METRICS_ADDRESS`); `GET /api/v1/kernel/events/stream` (SSE) và `/api/v1/kernel/events/ws`
(WebSocket); upload qua máy chủ hay thẳng lên S3; `POST /api/v1/kernel/sync/batch` (đồng bộ ngoại tuyến); biểu mẫu
công khai có chống spam; lệnh ghi ẩn danh như `POST /api/v1/analytics/public/events`; tự đăng ký khách `POST
/api/v1/plans/signups` (+ `/confirm`, tắt trừ khi đặt `AUTOXIDE_PLANS_SIGNUP`); tải về bằng link có ký (bản xuất biểu
mẫu, tệp tải của catalog, nội dung media, trang thanh toán công khai theo token); `GET /api/v1/kernel/domains/allowed`;
route SCIM (công khai trong OpenAPI, xác thực bằng token SCIM); webhook vào từ nhà cung cấp (B7);
header `Host`, `Origin`, `Autoxide-Tenant`, `Authorization`, `Idempotency-Key`, `If-Match`, `traceparent`, header địa
chỉ client.

**Giả định tin cậy:**

- Khách của một request đã xác thực lấy **từ credential**, không bao giờ chỉ từ `Host` hay header
  (`kernel/data/tenancy/request.rs`).
- Một `Host` chỉ trỏ tới khách khi khách đó đã **xác minh** tên miền bằng DNS TXT (`kernel/data/tenancy/domains.rs`).
- Route công khai chỉ trả dữ liệu khách đã đăng; chọn khách khác cho request công khai (bằng host, header hay
  `?site=`) là được phép và chỉ lộ dữ liệu công khai của khách đó.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Giả làm khách khác bằng cách gửi `Host` hay `Autoxide-Tenant` của họ kèm credential của mình | Khách của credential so với header và tên miền đã xác minh → `tenant_mismatch`; chỉ nhân sự nền tảng có `kernel.tenants.operate`, uỷ quyền hay lần cấp hỗ trợ được vào khách khác (`kernel/data/tenancy/request.rs`, `modules/auth/src/delegation.rs`, `modules/auth/src/support/`) | Chưa thấy; đợt test 2026-11 phủ trên cả hai database (nhóm IDOR, TOKEN) | Thấp |
| S | Nhận tên miền không phải của mình | DNS TXT `_autoxide-challenge.<tên miền>`; kiểm lại hằng ngày, 3 lần trượt → `failed`; một dòng `verified` cho mỗi tên miền (partial unique index, P-4); test tranh chấp với câu trả lời DNS bị giữ (`kernel/data/tenancy/domains.rs`) | Định tuyến cũ tới khoảng ba ngày sau khi tên miền đổi chủ | Thấp |
| S | Giả địa chỉ client để né giới hạn theo địa chỉ | Địa chỉ chỉ đọc từ header đã cấu hình, đếm từ các proxy tin được (`kernel/http/client.rs`); khoá là một IPv4 hay một khối IPv6 /64 (`throttle::address_key`, PT-4, gate `address-key` bắt cả dạng nhiều dòng và tham số đặt tên) | NAT của nhà mạng đặt nhiều người sau một địa chỉ (chung giới hạn) | Thấp |
| T | Request chéo site từ trang trong trình duyệt | CORS: danh sách `AUTOXIDE_HTTP_CORS_ORIGINS`, hay chỉ `https://<tên miền đã xác minh>` của cùng khách (`kernel/http/cors.rs`); credential là header bearer, không phải cookie | `*` là cấu hình sai đã ghi trong tài liệu và log cảnh báo (L-5) | Thấp |
| T | Lệnh ghi gửi lại hay bị nhân đôi (retry, agent) | `Idempotency-Key` lưu theo người gọi và request; thân khác → 422; đang chạy → 409 (`kernel/security/idempotency.rs`, `kernel/http/idempotency.rs`, `modules/idempotency`: 24 giờ, dọn mỗi giờ); khoá lạc quan bằng `If-Match` | Chưa thấy | Thấp |
| T | Chèn mã qua tham số truy vấn, cursor, khoá sắp xếp, thân request | Bộ dựng truy vấn với giá trị bind (`kernel/data/db/`); cursor mang giá trị, máy chủ chọn cột; `ValidJson<T>` + kiểm ở service; NUL trong URL bị từ chối (`kernel/http/mod.rs`); văn bản định dạng là JSON ProseMirror theo danh sách cho phép, không lưu HTML ([`docs/CONTENT.vi.md`](CONTENT.vi.md)) | 8.061 case INPUT mỗi database đều qua (đợt test 2026-11); SQL viết tay: xem B6 | Thấp |
| T | Upload file mà trình duyệt sẽ chạy (XSS lưu qua file) | Upload chạy dòng dưới giới hạn thân theo route (`kernel/http/upload.rs`); link upload thẳng S3 ký kích thước, kiểu và SHA-256, đối tượng được đọc lại lúc xác nhận (`kernel/data/upload.rs`); khoá lưu trữ do máy chủ sinh và mang tiền tố khách `tenants/<id>/`, từ chối `..` và đường dẫn tuyệt đối (`kernel/contracts/storage.rs`); `media` nhận kiểu thật từ magic byte và markup; file trả kèm `nosniff` và CSP `sandbox` | `files` giữ kiểu client khai; tải HTML hay SVG dạng inline chỉ dựa vào `nosniff` + CSP `sandbox`. Khách nền tảng có tiền tố **rỗng** (`kernel/data/tenancy.rs` `storage_prefix`), nên file của nó chung gốc với `tenants/…` của khách khác và với sao lưu định kỳ dưới `kernel/backups/`; cách ly dựa vào việc người dùng không bao giờ chọn được khoá (chưa thấy chỗ nào) | Thấp |
| R | Người gọi chối đã gửi request | Request id trên mọi response; nhật ký request theo khách với người dùng, API key, loại tác nhân, mẫu route, mã trạng thái, `Idempotency-Key` (`kernel/ops/request_log.rs`); chuỗi audit của mọi thay đổi (B6) | Nhật ký request là cố gắng tối đa: hàng đợi đầy thì bỏ dòng, đọc thành công không ghi trên khách SQLite theo mặc định, giữ 14 ngày; request công khai không ghi; một lô đồng bộ ngoại tuyến là một dòng (chuỗi audit vẫn có từng thay đổi) | Thấp |
| I | Thân lỗi, header hay log lộ nội bộ hay secret | `Problem` theo RFC 9457 với `code` ổn định, không stack hay câu SQL; log ghi mẫu route, không bao giờ ghi đường dẫn thô, query hay thân (`kernel/http/log.rs`); header bảo mật trên mọi response, có CSP `default-src 'none'; sandbox` (`kernel/http/security_headers.rs`) | `/metrics` không có xác thực; mở ra cổng công khai là cấu hình sai đã ghi trong tài liệu (cảnh báo lúc khởi động; `AUTOXIDE_HTTP_METRICS_ADDRESS` chuyển nó sang cổng riêng, người vận hành phải giữ cổng đó kín) | Thấp |
| I | Biết bản ghi hay trường nào tồn tại khi không có quyền | Chốt permission chung đọc `x-permissions` và trả 403 trước khi đọc thân, `If-Match` và tra cứu (`kernel/http/permission_gate.rs`, PT-13/14) | Endpoint có `x-permissions: []` (ai đăng nhập cũng gọi được) vẫn kiểm dữ liệu trước | Thấp |
| I | Đọc bản nháp hay dữ liệu riêng qua route công khai | Danh sách, tìm kiếm, feed, sitemap, phân loại và slug công khai lọc theo trạng thái đã đăng (PT-11 đã sửa); token xem trước ký HMAC, so sánh thời gian hằng (`modules/content/src/publishing/preview.rs`) | Chưa thấy | Thấp |
| D | Thân lớn hay lồng sâu, bom nén | Giới hạn thân theo route (`kernel/http/body_limit.rs`); thân request có `Content-Encoding` không được giải nén; độ sâu JSON do bộ phân tích xử lý (nhóm DOS 2026-11) | Chưa thấy | Thấp |
| D | Kết nối chậm hay để không | Hạn đọc header 30 giây, đóng kết nối rảnh, `AUTOXIDE_HTTP_MAX_CONNECTIONS` (M-5, L-10; `kernel/http/server.rs`) | DoS theo lưu lượng nằm ngoài phạm vi | Thấp |
| D | Dội request từ một client, một key hay một khách | GCRA theo địa chỉ client (`kernel/http/rate_limit.rs`) và theo API key; theo khách (`kernel/http/tenant_rate_limit.rs`) **chỉ khi** `AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` hay `kernel.api_rate_per_minute` của gói đặt mức (tắt mặc định; nhân sự nền tảng và vào hỗ trợ không bao giờ bị đếm); nhiều máy chủ thì giới hạn theo địa chỉ đếm riêng từng tiến trình | Lô đồng bộ ngoại tuyến tính một request cộng một lượt cho mỗi lệnh ghi ở cả ba giới hạn (lệnh chạy qua router con có lớp giới hạn theo địa chỉ, xác thực lại, và đi qua lớp theo khách của route module, như field GraphQL: `kernel/http/sync.rs`, `kernel/http/inner_call.rs`); lệnh vượt giới hạn trả `429` trong kết quả của nó, không chạy. Giới hạn theo địa chỉ vẫn đếm riêng từng tiến trình | Thấp |
| D | Tìm kiếm công khai tốn kém | Trần số lượt cùng lúc mỗi tiến trình, giới hạn theo địa chỉ, giới hạn thời gian (`AUTOXIDE_CONTENT_PUBLIC_SEARCH_*`); chỉ mục đảo bằng bảng `content_published_words` trên cả hai database (PT-15 đã sửa) | Chưa thấy | Thấp |
| D | Dội tra cứu tên miền bằng `Host` ngẫu nhiên | Đã bỏ cache theo `Host`; tra cứu dùng ảnh chụp tên miền đã xác minh chung với CORS (`kernel/data/tenancy/registry.rs`, `verified_domains.rs`) | Trên khoảng 100.000 tên miền đã xác minh, `Host` ngoài ảnh chụp hỏi database mỗi lần | Thấp |
| D | Chi phí proof-of-work và chống spam trên biểu mẫu công khai | Honeypot, token biểu mẫu có ký, nonce dùng một lần, giới hạn theo địa chỉ đã băm; ALTCHA tính trên thread riêng cho việc chặn (`kernel/security/antispam/`) | Chưa thấy | Thấp |
| E | Gọi endpoint khi không có permission | `Principal::require` trong mọi handler (luật 7) cộng chốt `x-permissions` chung; 2.691 case PERM mỗi database đều qua | Chưa thấy | Thấp |
| E | Dùng luồng event để xem event của khách hay nhánh khác | `StreamHub` lọc theo khách, permission và tầm với (`kernel/event/stream.rs`); giới hạn theo người dùng (5), khách (200) và máy chủ; WebSocket kiểm `Origin` (`kernel.ws_origin_not_allowed`); SSE và WebSocket xác thực lại người gọi và dựng lại bộ lọc mỗi `AUTOXIDE_EVENTS_RECHECK_SECONDS` (10 giây): credential hỏng hay không còn event nào được nhận thì đóng luồng (WebSocket 4401 / 4403), quyền hẹp đi thì bộ lọc hẹp theo (`kernel/http/stream.rs`, `kernel/http/ws.rs`) | Thu hồi, gỡ role hay permission, hay điều kiện membership hết thoả có hiệu lực trong một chu kỳ xét lại (mặc định 10 giây), không tức thì; mỗi lần xét lại xác thực một lần cho mỗi luồng đang mở (tính vào rate limit của API key) | Thấp |

## B2. Giao thức cho agent và truy vấn: MCP, OAuth, GraphQL

**Tài sản:** cùng dữ liệu và hành động như REST; mô hình phân quyền; lời hứa "tool MCP hay field GraphQL không bao giờ
làm hơn REST với cùng permission" (luật 8 của CLAUDE.md); sự đồng ý của người dùng với client MCP.

**Điểm vào:**

- `POST /mcp` và `/mcp/<module>` (Streamable HTTP, JSON-RPC): `tools/list`, `tools/call`, `resources/*`,
  `prompts/*`, task, elicitation (`kernel/http/mcp.rs`, `kernel/http/mcp/`). Danh sách ở `docs/mcp-tools.json` (318
  tool).
- Máy chủ uỷ quyền OAuth 2.1 cho client MCP (`modules/auth/src/oauth/`, `modules/auth/src/http/oauth.rs`):
  `/api/v1/auth/oauth/authorize|token|revoke|register`, `/.well-known/oauth-*` (`kernel/http/oauth.rs`).
- `POST /api/v1/graphql` (bật mặc định; `kernel/graphql/`, `kernel/http/graphql.rs`).

**Giả định tin cậy:**

- MCP và GraphQL xác thực y như REST (access token `Authorization: Bearer`, API key hay token OAuth), ở một lớp trước
  code giao thức; token OAuth gắn với một resource (audience theo RFC 8707).
- Handler của tool là lớp chuyển mỏng: gọi cùng hàm service như handler REST, và truyền `Principal` mỗi khi REST giới
  hạn permission đó theo phạm vi.
- Field GraphQL không có resolver riêng: nó chạy handler REST trong tiến trình, qua router của module với mọi chốt.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Gọi tool không có credential hay với credential giả | Cùng bộ xác thực như REST, 401 trước khi xử lý giao thức (`kernel/http/mcp.rs`, `kernel/data/tenancy/request.rs`); kiểm audience `admit_audience`; 312 case MCPAUTH mỗi database đều qua | Chưa thấy | Thấp |
| S | DNS rebinding nhắm vào client MCP cục bộ | `Origin` kiểm với cùng `OriginGrant` như CORS; origin là tên miền của khách gắn với khách đó (`kernel/http/mcp/transport.rs`) | Chưa thấy | Thấp |
| S | Client MCP độc lừa người dùng đồng ý, hay lấy trộm mã uỷ quyền | Bắt buộc PKCE `S256`, chỉ client public, không secret của client; client nhận diện bằng tài liệu metadata tải qua bộ lọc SSRF (≤ 5 KB, không theo chuyển hướng) hay bằng đăng ký động; mỗi lần đồng ý là một grant liệt kê permission; token = grant ∩ quyền hiện tại của người dùng, đọc lại mỗi request (`modules/auth/src/oauth/`) | `client_name` và redirect URI do client chọn: màn hình đồng ý (repo riêng) phải hiện host của redirect; passkey và luồng OAuth chưa được test trọn trong trình duyệt | Thấp |
| T | Tool ghi ra ngoài phạm vi của người gọi (nhánh, bản ghi của mình) | Gate `mcp-principal`: tool có permission mà REST kiểm theo phạm vi phải dùng `Principal` của nó (`crates/cli/src/mcp_principal.rs`); tool gọi hàm service, không gọi bảng | Gate đọc chữ: permission truyền qua biến và hàm handler có tên không được kiểm (giới hạn đã ghi trong luật) | Thấp |
| T | Việc liên quan tiền hay phá huỷ từ một phiên cũ | Step-up áp cho lệnh gọi tool y như REST (`kernel/security/access/`, `modules/auth/src/step_up.rs`; M-3 cho tự động hoá) | API key và agent không bị đòi step-up: việc nhạy cảm của agent đi đường duyệt (B3) | Thấp |
| R | Không quy được hành động của agent cho ai | Một dòng nhật ký request cho mỗi lệnh gọi tool (`mcp:<tool>`, không tham số) kèm API key hay client OAuth; thay đổi vào chuỗi audit với tác nhân và key (`kernel/ops/request_log.rs`) | Chưa thấy | Thấp |
| I | `tools/list` lộ thứ người gọi không được dùng | Danh sách tool, resource, prompt lọc theo permission; tool bị cấm trả lời như tool không tồn tại (`kernel/http/mcp.rs`) | Token OAuth thiếu một scope mà người dùng có thì nhận `insufficient_scope` (403), lộ ra tool đó tồn tại | Thấp |
| I | Tool danh sách trả nhiều dòng hơn REST | Cùng `limit` / `cursor` và `pagination` như REST | 362 case MCPIDOR mỗi database: không trả gì của khách khác | Thấp |
| I | Kết quả tool chứa chữ điều khiển agent gọi nó (prompt injection gián tiếp) | Chữ do người dùng viết trong kết quả tool được bọc trong dấu "chữ chưa tin" (`kernel/untrusted.rs`) | Phụ thuộc agent gọi có tôn trọng dấu đó không | Thấp |
| D | Một request GraphQL toả ra nhiều lệnh gọi REST | Không gộp lô; độ lồng kiểm trước khi phân tích; ≤ 20 field gốc, độ sâu ≤ 10, độ phức tạp ≤ 1.000 sau khi mở fragment, thân ≤ 64 KiB; mỗi request ≤ 50 lệnh gọi REST, ≤ 4 cùng lúc, ≤ 32 MiB đầu ra (`kernel/graphql/limits.rs`, `settings.rs`, `execute.rs`); mỗi lệnh bên trong xác thực lại (kết quả xác thực không được chép, `kernel/graphql/execute.rs`) và bị đếm bởi giới hạn theo địa chỉ, theo key và theo khách (`kernel/http/graphql.rs`) | Một request 64 KiB vẫn tốn 50 lần xác thực và chạy handler cùng 32 MiB đầu ra; code mới, chưa được test từ bên ngoài | Thấp |
| D | Đăng ký client động hàng loạt | Trần mỗi giờ theo địa chỉ và giới hạn thân trên `POST /oauth/register` (`modules/auth/src/oauth/mod.rs`) | Client đã đăng ký lưu ở khách nền tảng; job `auth.cleanup` mỗi giờ xoá client không dùng lần nào trong 30 ngày hay bỏ không 90 ngày (`modules/auth/src/cleanup.rs`) | Thấp |
| E | Tool hay field GraphQL với tới thứ REST cùng permission không với tới | Luật 8; gate `mcp-principal`; L-2 đã sửa; field GraphQL xác thực lại và chạy router REST với chốt permission, giới hạn theo khách, duyệt và gói (`kernel/http/mod.rs`, `kernel/graphql/execute.rs`) | Tool MCP chưa nối với `operationId` REST từng cái một (P17), nên tương đương được kiểm bằng rà soát và test, không bằng máy | Thấp |

## B3. Danh tính, phiên và quyền

Module xác thực `auth` là một module, nhưng bảo đảm của nó ở mức kernel với mô hình này, nên được xét ở đây cùng lớp
phân quyền của kernel (`kernel/security/access/`).

**Tài sản:** tài khoản, mật khẩu, yếu tố thứ hai, phiên, API key, grant OAuth, token SCIM; danh mục permission, việc
gán role và điều kiện của nó; uỷ quyền và lần cấp hỗ trợ; cây tổ chức.

**Điểm vào:** `/api/v1/auth/*` (đăng nhập, refresh, đăng xuất, MFA, passkey, link đăng nhập, mã SMS, đặt lại mật khẩu,
lời mời, OIDC, SCIM, API key, role, uỷ quyền, lần cấp và yêu cầu hỗ trợ, xem như); `/api/v1/kernel/*` (cấu hình, chia
sẻ, duyệt); job nền và tự động hoá chạy thay một người dùng.

**Giả định tin cậy:**

- Module nghiệp vụ chỉ kiểm quyền qua `Principal` (`kernel/security/access/`) và không phụ thuộc `auth`.
- Job và bộ nhận event lấy khách từ dòng đã lưu, không từ request.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Giả access token (nhầm `alg`, `tid` của khách khác) | JWT tự viết chỉ nhận `HS256`, chữ ký so sánh thời gian hằng, khoá dẫn xuất theo khách (`modules/auth/src/token.rs`); token kiểm với phiên còn sống (`modules/auth/src/access.rs`); sống 900 giây theo mặc định | Khách mặc định ký bằng chính `AUTOXIDE_AUTH_TOKEN_SECRET`, không bằng khoá dẫn xuất; 47 case TOKEN mỗi database đều qua | Thấp |
| S | Refresh token bị đánh cắp | Xoay vòng theo họ token, phát hiện dùng lại: dùng lại thì thu hồi cả họ (`modules/auth/src/session/`); chỉ lưu bản băm | Chưa thấy | Thấp |
| S | Đoán mật khẩu | Argon2id theo tham số OWASP (`modules/auth/src/password.rs`); kiểm mật khẩu đã lộ (`modules/auth/src/breached.rs`); hạn mức theo cặp email + địa chỉ cộng trần rộng hơn theo email, đếm trong database (`modules/auth/src/session/throttle.rs`) | Trần theo email cho người lạ khoá một tài khoản khỏi đăng nhập bằng mật khẩu một lúc (khoá nhắm đích) | Thấp |
| S | Vượt yếu tố thứ hai | Mã TOTP dùng một lần mỗi bước, mã khôi phục (`modules/auth/src/mfa/`); role đòi đăng nhập hai bước áp cả khi uỷ quyền và vào hỗ trợ (M-4); tài khoản chỉ có passkey phải dùng passkey (M-8); passkey qua `webauthn_rp` với nghi thức dùng một lần | Passkey và OIDC chưa được test trọn trong trình duyệt | Thấp |
| S | Đoán hay dội mã SMS dùng một lần | Mã sống tối đa 10 phút; lần sai đếm bền theo số + khối client, có trần chung (PT-4, PT-7; NIST SP 800-63B-4) | Trần chung vẫn khoá được một số khỏi đăng nhập SMS một lúc (CGNAT); token thiết bị có ký để sau 1.0 | Thấp |
| S | Token dùng một lần (đặt lại, xác minh, link đăng nhập) dùng lại hay chuyển sang khách khác | 32 byte ngẫu nhiên, lưu SHA-256, gắn mục đích và khách, tiêu thụ nguyên tử (`kernel/security/tokens.rs`); token trong link mang khách (`kernel/data/tenancy/link_token.rs`) | Chưa thấy | Thấp |
| S | API key dùng từ nơi khác hay vượt quyền chủ key | Key = phạm vi ∩ quyền hiện tại của chủ key, danh sách bản ghi và rào IP / CIDR tuỳ chọn, lưu SHA-256, xoay key (`modules/auth/src/api_key/`); key không tạo được key, token SCIM hay nhà cung cấp đăng nhập (P-1, `auth.session_required`); key chỉ liệt kê và thu hồi chính nó; thu hồi key của người khác phải phủ được permission của chủ key (#572) | Chưa thấy | Thấp |
| S | Dùng "xem như" để hành động thay người khác | Token xem như chỉ đọc, sống ngắn, ghi người xem trong `act`, không có refresh token, ký bằng khoá dẫn xuất riêng (`modules/auth/src/view_as.rs`, `token.rs`) | Chưa thấy | Thấp |
| T | Tự trao cho mình hay người khác hơn quyền mình có | "Chỉ trao thứ mình giữ", kể cả cho chính mình, so phạm vi ở mọi chỗ, một mã 403 (PT-9, P16); thay đổi qua SCIM xét theo quyền người tạo token, thành viên nhóm SCIM chờ duyệt, tài khoản được nâng mất các đường vào cũ (PT-1..3) | Chưa thấy | Thấp |
| T | Quyết định trên một đơn vị tổ chức không thuộc khách | `OrgTree::contains` / `ensure_exists` (PT-8); bảng closure (`kernel/data/tenancy/org_tree.rs`) | Dòng tạo trước PT-8 trỏ tới đơn vị lạ vẫn hiện với người đọc toàn khách; lệnh dọn còn mở (P17) | Thấp |
| T | Đổi cấu hình lúc đang chạy | Cấu hình khai một lần bằng `Setting`, đọc qua `ConfigReader` (gate `env-access`); cấu hình secret theo khách chỉ ghi và được niêm phong (`kernel/contracts/provider.rs`, `kernel/data/tenancy/settings.rs`); đổi cấu hình theo khách có audit | API key có `kernel.settings.manage` tắt được step-up của khách (theo thiết kế: key không bị đòi step-up) | Thấp |
| R | Hành động bảo mật không để dấu | Event của đăng nhập, đổi role, trao quyền, uỷ quyền, vào hỗ trợ, đổi key vào chuỗi audit; vào hỗ trợ phải có lý do; khách thấy lần cấp hỗ trợ trong audit của mình (`modules/auth/src/support/`) | Lần cấp `legal_request` có thể giấu khỏi audit của khách (`withhold_notice`) tới khi nền tảng gỡ cờ, và vẫn được khi khách đặt vào hỗ trợ là `disabled` — theo thiết kế cho yêu cầu của cơ quan có thẩm quyền | Thấp |
| I | Dữ liệu cá nhân trong log và bảng hạn mức | Log không có thân, token, query hay IP thô; IP băm HMAC có khoá theo /24 hay /64 khi lưu cho analytics và audit (`kernel/security/ip_hash.rs`); số điện thoại được che trong log; khoá hạn mức (IPv4, khối IPv6 /64, số điện thoại, email) lưu dạng HMAC-SHA256 dưới khoá theo khách dẫn từ khoá gốc (`kernel/security/throttle.rs`) | Bộ đếm lưu trước thay đổi bắt đầu lại từ 0 một lần (chấp nhận). Không đặt `AUTOXIDE_SECRET_KEY` — chỉ được ở máy phát triển — thì khoá gốc nằm trong database, bản dump vẫn tính lại được khoá | Thấp |
| D | Bảng hạn mức lớn không giới hạn | Lượt dọn hằng giờ của job worker (cùng lượt xoá job cũ) chạy trên mọi database, xoá trong mọi bảng `<module>_throttle` (tìm trong danh mục bảng, kể cả module tắt) các dòng bắt đầu cửa sổ quá 25 giờ và không còn bị chặn; cửa sổ tối đa một ngày (`kernel/security/throttle.rs`); module có thể dọn sớm hơn (`Throttle::purge`); dòng idempotency hết hạn sau 24 giờ | Khoá đang bị chặn giữ dòng tới khi hết chặn | Thấp |
| D | Tải thăm dò outbox / job | Lượt rảnh tốn một câu `EXISTS` mỗi database; dừng êm giữa các lô (PT-17) | Chưa thấy | Thấp |
| T | Job hay event xử lý hai lần hay bởi hai worker | Job nhận bằng `SKIP LOCKED` (PostgreSQL) hay một câu nguyên tử (SQLite) sau trait `Claim` (`kernel/job/claim.rs`); event ghi trong transaction nghiệp vụ và nhận bằng câu update có điều kiện (`kernel/event/outbox.rs`, `dispatcher.rs`); bên nhận chịu được nhận lại | Test CI nhiều máy chủ là mục riêng của G13 | Thấp |
| E | Principal hẹp với tới việc quản trị | Permission `<module>.<việc>`, phạm vi theo đơn vị tổ chức, điều kiện membership (dải IP, khung giờ) kiểm mỗi request, `Principal::only` và `bounded_by` cho tự động hoá (ảnh chụp phạm vi) (`kernel/security/access/bound.rs`) | Đường không có request (job, `principal_of`, người mời, chủ SCIM) coi điều kiện là thoả; vào hỗ trợ không theo điều kiện | Thấp |
| E | Tự động hoá vẫn chạy sau khi credential tạo ra nó bị thu hồi | `auth.access_revoked`, `auth.api_key_revoked` và `auth.oauth_revoked` không bao giờ bị bỏ cuộc (`kernel/event/deliveries.rs` `NEVER_GIVE_UP`); thu hồi làm luật tạm dừng (`modules/automations/src/runner/triggers.rs`); mỗi lần dựng quyền của luật (chạy, đọc số liệu, chạy thử) bộ chạy hỏi `Authenticator::credential_active` và tạm dừng luật (`credential_revoked`) khi key hay grant đã bị thu hồi (`modules/automations/src/service/mod.rs`, `runner/mod.rs`) | Credential chỉ hết hạn thì thứ nó dựng vẫn chạy, giới hạn bởi quyền chụp lúc đó (quyết định, xem `docs/DECISIONS.md`) | Thấp |
| E | Lệnh agent đã duyệt gửi lại chạy rộng hơn lúc duyệt | Lệnh agent cần duyệt được chụp lại lúc xin | Gửi lại lệnh đã duyệt không so phạm vi hiện tại của agent với bản chụp (key được nới trong 24 giờ thì "mọi thứ tôi thấy" chạy rộng hơn) (rủi ro còn lại của G4) | Thấp |
| E | Việc tiền hay phá huỷ bằng một phiên cũ bị đánh cắp | Step-up: permission `destructive` / `money` chỉ dùng trong `AUTOXIDE_AUTH_STEP_UP_MINUTES` sau đăng nhập hay `POST /me/reauth`; khách đòi được yếu tố thứ hai (`acr`, RFC 9470) (`modules/auth/src/step_up.rs`) | API key được miễn (đi đường duyệt) | Thấp |
| E | Nhân sự nền tảng đọc dữ liệu khách khi khách không đồng ý | Vào khách cần lần cấp hỗ trợ có hạn kèm lý do; mỗi khách chọn `per_request` (mặc định: khách duyệt từng yêu cầu), `standing` hay `disabled` (`modules/auth/src/support/policy.rs`); lần cấp `read` chỉ giữ permission `risk = read` | Lần cấp `legal_request` (xem dòng R) | Thấp |

## B4. Khách ↔ khách và nhánh ↔ nhánh

**Tài sản:** dữ liệu và file của khách; database và kho file nào giữ mỗi khách; URL kết nối của nơi đặt; ánh xạ tên
miền → khách; cam kết nơi lưu dữ liệu; khách đang được dời, tách hay gộp; sandbox; bản xuất.

**Điểm vào:** mọi truy vấn cấp khách; `autoxide tenant move|split|merge` và các endpoint REST / MCP chỉ cho nền tảng về
nơi đặt, dời và tách gộp (`kernel/data/tenancy/placements*`, `moves*`, `relocate*`; permission
`kernel.placements.read`, `kernel.tenants.move`, `kernel.tenants.relocate`); endpoint tên miền của từng khách; sandbox
(`kernel/data/tenancy/sandbox*`); xuất dữ liệu khách (`kernel/data/tenancy/exports*`); chia sẻ bản ghi.

**Giả định tin cậy:**

- Mọi bảng cấp khách có `tenant_id`; code module chỉ tới database qua `tenant.db()`, tự thêm bộ lọc khách
  (`kernel/data/db.rs`) — kể cả khi khách có database riêng (phòng thủ nhiều lớp).
- Chỉ tài khoản của khách nền tảng được dời, tách, gộp hay xoá khách (`require_platform`); nhân sự vào khách qua lần
  cấp hỗ trợ thì không.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| I | Truy vấn quên lọc khách | Theo cấu trúc từ G2: bản ghi là `#[derive(Record)]`, `tenant.db()` lọc mọi lần đọc, ghi, join và câu con trên bảng khách và từ chối chèn cho khách khác (`kernel/data/db.rs`, `kernel/data/db/`); module không được dùng `sea-orm` / `sea-query` (gate `wrapped-libraries`); phần `TenantScoped` còn lại của kernel do gate `tenant-scope` canh (`crates/cli/src/tenant_scope.rs`) | Lối thoát: `db.sql(…)` viết tay (khoảng 60 chỗ trong module; chốt lúc chạy đòi `<bảng>.tenant_id = :tenant` cho từng lần dùng bảng, ghi rõ là chốt phụ), quét mọi khách `all_tenants("lý do")` (khoảng 100 chỗ, mỗi chỗ có lý do) và code kernel còn dùng thẳng bộ dựng truy vấn (`throttle.rs`, `tokens.rs`, `transfer`, `backup`); 1.119 case REST + 362 case MCP chéo khách mỗi database không thấy gì | Thấp |
| I | Nhánh thấy dữ liệu nhánh khác | `org_id` trên dữ liệu theo đơn vị, phạm vi theo đơn vị tổ chức, bảng closure `OrgTree`; event của dữ liệu theo đơn vị mang `org_id` (P16) | Module tự lọc bằng `Principal::grants()` phải tự xét rào bản ghi (`has_record_fence`); test module dựng bằng `Outbox::standalone` không kiểm `org_id` | Thấp |
| I | Chia sẻ bản ghi lộ cho sai người | Chia sẻ không trao được thứ người chia không có; bản ghi giới hạn theo key bị rào ở mọi đường không xét chia sẻ (`kernel/security/access/share.rs`) | Đồng bộ ngoại tuyến bỏ qua chia sẻ (đóng, không lộ); xoá đơn vị không dọn chia sẻ cho đơn vị đó | Thấp |
| I | Người bị giới hạn theo nhánh nhận event của mọi nhánh qua webhook ra | `webhooks.manage` có phạm vi và endpoint thuộc một nút (`org_id`): tạo hay sửa cần `webhooks.manage` và permission luồng của từng event ở chính nút đó (cả khách với endpoint của cả khách); endpoint của một nút có chủ cùng bản chụp quyền của họ, và mỗi event bộ phát chỉ giao event nêu nút nằm trong nhánh, khi chủ (quyền hiện tại trong giới hạn bản chụp) còn `webhooks.manage` và permission luồng ở đó; mất tài khoản, permission hay credential bị thu hồi thì endpoint tạm dừng (event `webhooks.endpoint_paused`); endpoint của cả khách: đổi địa chỉ, đổi event hay bật lại cũng cần permission luồng của mọi event nó nhận, và API key / grant OAuth đã tạo hay trỏ nó bị thu hồi thì nó tạm dừng; danh sách và lần gửi lọc theo phạm vi (`modules/webhooks/src/scope.rs`, `delivery.rs`, `service.rs`) | Endpoint của cả khách không có chủ và vẫn nhận event của mọi nhánh sau khi người tạo (bằng phiên) rời đi (cấu hình của khách, có chủ ý); endpoint có từ trước bản này thành endpoint của cả khách — quản trị cần rà lại (ghi trong hướng dẫn nâng cấp); event không khai permission luồng chỉ cần `webhooks.manage` ở nút đó; lần gửi đã xếp trước khi chủ mất quyền vẫn được gửi trong các lần thử lại (khoảng hai giờ) | Thấp |
| S | Quản trị viên của khách kích hoạt việc dời hay tách gộp | `require_platform` + `kernel.tenants.move` / `relocate` (`kernel/data/tenancy/moves/http.rs`, `relocate/http.rs`) | Chưa thấy | Thấp |
| T | Mất hay nhân đôi dữ liệu khi dời khách | Mặc định chạy thử; kiểm trước (phiên bản schema, lượt dời đang chạy); chép bằng job qua các pha trạng thái; bảng chép theo `tenant_id` với cột có kiểu (`kernel/data/tenancy/moves/`, `kernel/data/transfer/`) | Dời khi có tải và nơi đặt database riêng chưa được đợt test 2026-11 phủ | Thấp |
| T | Tách hay gộp làm gãy tham chiếu | Mỗi module khai chính sách dời theo bảng (`Manifest::relocation`, `kernel/data/tenancy/relocate/policy.rs`); test của binary chặn bảng chưa khai | Chỉ phủ module trong repo này | Thấp |
| I | Lộ credential của nơi đặt | URL kết nối và cấu hình kho riêng được niêm phong, gắn với id nơi đặt (`kernel/data/tenancy/registry.rs`) | Chưa thấy | Thấp |
| I | Dữ liệu rời khỏi quốc gia đã thoả thuận | Nơi lưu dữ liệu theo khách; dời tới nơi đặt ở nước khác hay chưa rõ nước bị từ chối (`kernel/data/tenancy/residency.rs`) | Quốc gia của nơi đặt do người vận hành khai, không đo | Thấp |
| I | Sandbox chép dữ liệu cá nhân | Sandbox chép cấu hình và, khi được yêu cầu, tối đa `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS` sản phẩm (tối đa 1.000), ở cùng nơi đặt với khách nguồn và có hạn (`kernel/data/tenancy/sandbox.rs`, `sandbox/service.rs`) | Tính trọn vẹn của "chỉ cấu hình và sản phẩm" theo từng module **(cần kiểm chứng)** | Thấp |
| T | Đẩy bản ghi của sandbox về khách thật mà vượt qua chốt kiểm | Đẩy về cần `kernel.sandboxes.manage` (`kernel/data/tenancy/sandbox/promote.rs`); bộ chuyển của từng module ghi qua service của chính nó, nơi kiểm lại (vd `modules/content/src/sandbox.rs`) | Mọi bộ chuyển đều kiểm lại permission và bất biến **(cần kiểm chứng)** | Thấp |
| S | Khách thật nhận kết quả giả của đối tác dành cho sandbox (thanh toán xong, eKYC đạt) | Mọi hợp đồng đối tác được kernel bọc (`kernel/data/tenancy/sandbox/partners.rs`); lớp bọc quyết theo khách trong sổ khách, không theo hình dạng của mã tham chiếu | Chưa thấy | Thấp |
| I | Bản xuất của khách lộ secret hay dữ liệu khách khác | Bản xuất bỏ hàng đợi job, outbox và cột secret; tải về cần request đã đăng nhập hay link có ký 24 giờ; nhân sự nền tảng chỉ qua lần cấp hỗ trợ còn hiệu lực (`kernel/data/tenancy/exports.rs`) | Mọi giá trị đã niêm phong (dấu `sealed:`) ra `null` dù cột tên gì; băm một chiều vẫn bị bỏ **theo tên cột** (`_hash`, `_token`, `secret`, `sealed`, `password` trong `kernel/data/transfer.rs`), nên cột băm đặt tên khác vẫn bị xuất | Thấp |
| D | Mở quá nhiều pool | Tối đa `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES` pool, bỏ pool lâu không dùng nhất (`kernel/data/tenancy/registry.rs`) | Chưa thấy | Thấp |
| D | Cache cũ sau khi ngừng khách hay gỡ tên miền | Xoá cache ngay trên máy chủ đã đổi; máy khác trong `AUTOXIDE_TENANCY_CACHE_SECONDS` | Ngừng khách và gỡ tên miền mất tới một TTL trên máy chủ khác | Thấp |
| E | Khách với tới database của khách khác hay bảng điều khiển | Sổ khách chỉ mở nơi đặt cho khách tìm được từ credential, header hay tên miền đã xác minh; không có chuỗi kết nối do khách gửi; bảng điều khiển (khách, tên miền, nơi đặt, lượt dời) nằm ở database điều khiển, chỉ tới được qua service chỉ cho nền tảng (`kernel/data/tenancy/admin.rs`) | Chưa thấy | Thấp |

## B5. Module ↔ kernel

**Tài sản:** bảng và bất biến của từng module (tồn kho, tiền, trạng thái đăng); hợp đồng giữa các module (trait trong
`api`, event); API Rust công khai mà module ngoài repo dùng.

**Điểm vào:** route, tool, đăng ký nhận event, job của module; `context.require::<dyn Trait>()`;
`Autoxide::new().module(…)` cho module ngoài (`crates/app/src/lib.rs`).

**Giả định tin cậy:**

- Module trong repo này theo luật ranh giới, do `cargo xtask check` canh: module chỉ mở `pub mod api` và `pub fn
  module(…)`, không import phần bên trong của module khác, không truy vấn database trong handler, không đọc biến môi
  trường. Cùng các luật đọc mã nguồn chạy được trên module ở repo khác bằng `cargo autoxide check`
  (`crates/cli/src/check.rs`) — khi tác giả của nó chạy.
- Module sở hữu bảng của mình (`<module>_…`), không foreign key xuyên module, không join vào bảng module khác (luật 1
  và 4); testkit kiểm điều này từ schema.
- **Module ngoài là code được tin.** Chúng được biên dịch vào cùng tiến trình, với cùng kết nối database và khoá.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Module giả làm module khác để phát event hay cung cấp trait | Tên event mang tiền tố module và khai qua `Manifest::events`; trait đăng ký một lần lúc khởi động (`kernel/module/registry/`) | Trong một tiến trình đây là việc của rà soát code, không phải ranh giới lúc chạy | Thấp |
| T | Module ghi bảng của module khác | Tiền tố tên bảng theo module, test sở hữu bảng của testkit, luật ranh giới của `cargo xtask check` | Không áp cho module ngoài trừ khi tác giả chạy `cargo autoxide check` | Thấp |
| T | Bất biến nghiệp vụ gãy do tranh chấp (bán quá tồn kho, dùng mã giảm giá hai lần, quyết toán hai lần) | Câu update nguyên tử có cận và câu nhận có điều kiện (rà soát "Money"; M-2); test đồng thời trên cả hai database | Giá hay khối lượng rất lớn bị bão hoà thay vì bị từ chối ở vài đường (`catalog`, `promotions`; sau 1.0) | Thấp |
| T | Bên nhận tin mù quáng nội dung event | Bên nhận đọc lại trạng thái từ bảng của mình hay trait của bên phát; phải chịu được nhận lại | Chưa thấy | Thấp |
| R | Thay đổi qua một module không lần ra được | `audit` nhận mọi event và nối vào chuỗi băm có khoá (`modules/audit/`) | Chưa thấy | Thấp |
| I | Dữ liệu cá nhân còn sót sau khi xoá tài khoản hay xuất thiếu | Module đăng ký dữ liệu cá nhân của mình để xuất và xoá (`PersonalData`, M-7; `kernel/module/contribute.rs`); event xoá người dùng không bao giờ bị bỏ cuộc | Module mới phải tự đăng ký; chưa gate nào kiểm **(cần kiểm chứng)** | Thấp |
| D | Module đã tắt vẫn với tới được | Module tắt không phục vụ route, tool, job hay event nào (`kernel/module/`, [`docs/MODULES.vi.md`](MODULES.vi.md)) | Chưa thấy | Thấp |
| E | Module thử nghiệm làm yếu core | Tắt mặc định; module chính thức không phụ thuộc module thử nghiệm ([`docs/MODULES.vi.md`](MODULES.vi.md)) | Module thử nghiệm có cùng test tự động nhưng ít được rà hơn | Thấp |
| E | Module ngoài vượt qua các chốt của kernel | Không có lúc chạy: Rust không có sandbox trong tiến trình. [Hướng dẫn viết module](MODULE_GUIDE.vi.md) yêu cầu tác giả dùng `Principal`, `tenant.db()` và hợp đồng `api` | Người cài phải rà module ngoài như mọi thư viện phụ thuộc | Thấp (lựa chọn của người vận hành) |

## B6. Core ↔ database và kho file

**Tài sản:** mọi dữ liệu lưu trữ; tính toàn vẹn của schema; bản sao lưu; lịch sử migration; chuỗi audit và chuỗi sổ
cái; khoá và secret đã niêm phong khi lưu.

**Điểm vào:** kết nối của máy chủ (pool đọc và kết nối ghi cho mỗi database); kho file (thư mục cục bộ hay tương thích
S3); `autoxide migrate`, `backup`, `restore`, `copy`, `secrets reseal`, `keys *` (CLI, B9); sao lưu định kỳ vào kho
file; job xuất dữ liệu khách.

**Giả định tin cậy:**

- Chỉ người vận hành với tới file database, credential, kho file và bản sao lưu.
- Mọi tính năng chạy trên SQLite và PostgreSQL.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| T | Request ghi qua kết nối đọc | Handle đọc chỉ đọc trên cả hai database (SQLite `read_only`, PostgreSQL `BEGIN READ ONLY`); chốt của `db.sql` từ chối câu đổi phiên, transaction hay bảng tạm (`kernel/data/db/sql/session.rs`) | Chốt đọc chữ; ranh giới thật nên là role database chỉ đọc trên PostgreSQL (hôm nay là bước của người vận hành) và SQLite `mode=ro` vẫn ghi được schema temp | Thấp |
| T | Chèn SQL qua câu viết tay | `db.sql` với tham số có tên, bind (`kernel/data/db/sql.rs`); SQL thô chỉ ở chỗ đã đo, ghi lý do trong [`docs/DECISIONS.md`](DECISIONS.md); `cargo xtask check` đếm số chỗ dùng | Bộ thay tham số thay cả `:name` trong chuỗi ký tự (câu sai, không phải chèn mã) | Thấp |
| T | Hai tiến trình chạy migration cùng lúc | Khoá migration: advisory lock của PostgreSQL, khoá file của hệ điều hành cho SQLite (`kernel/data/migration/lock.rs`); migration đã phát hành không bao giờ sửa | Chưa thấy | Thấp |
| T | Sửa dòng audit mà không bị phát hiện | Chuỗi băm; mọi dòng mới và mọi đầu chuỗi là HMAC dưới khoá chuỗi theo khách trong `kernel_data_keys`, bọc bằng khoá cài đặt dẫn xuất từ `AUTOXIDE_SECRET_KEY` (`modules/audit/src/chain.rs`, `kernel/security/keys/`); checkpoint Ed25519 có chữ ký mỗi 15 phút ra ngoài database khi đặt `AUTOXIDE_AUDIT_ANCHOR_DIR` (`modules/audit/src/anchor.rs`); `autoxide doctor` và `autoxide task audit.verify_anchors` đối chiếu | Không có checkpoint (tắt mặc định) thì người ghi được database đặt lại được đầu chuỗi có chữ ký cũ hơn và xoá các dòng sau nó, hay khôi phục bản sao cũ nhất quán. Có checkpoint: **lịch `audit.anchor` nằm trong chính database, nên người ghi được database chặn được job, cắt chuỗi về checkpoint cuối rồi bỏ chặn mà không để dấu** nếu lần chặn ngắn hơn 45 phút, mốc sau đó `doctor` báo dòng chưa có checkpoint (24 giờ khi khách đang dời; chưa có nhịp tim có ký); khoá công khai nằm trong checkpoint nên bên ngoài chưa ghim được; không đặt `AUTOXIDE_SECRET_KEY` (chỉ được ở máy phát triển: production bắt buộc) thì ai đọc được database tính được khoá chuỗi (`doctor` cảnh báo) | Trung bình |
| T | Sửa bút toán ngoài module | Bút toán chỉ thêm, đảo bút toán thay vì sửa, chuỗi băm niêm phong mỗi 10 giây (`modules/ledger/src/chain.rs`) | **Chuỗi sổ cái là SHA-256 trơn, không khoá và không có checkpoint ngoài: người ghi được database mà không phải người vận hành (xem Phạm vi) sửa bút toán rồi tính lại chuỗi mà không bị phát hiện** | Trung bình |
| T | Đánh tráo secret đã niêm phong trong database | AES-256-GCM gắn mục đích, khách và dòng (`kernel/security/seal.rs`) | Giá trị không có tiền tố `sealed:` bị từ chối; URL nơi đặt (`kernel/data/tenancy/registry.rs`) vẫn nhận URL chữ trơn ghi tay vào bảng control-plane | Thấp |
| R | Việc người vận hành làm trên database không được ghi | Ngoài phạm vi (người vận hành được tin) | — | Thấp |
| I | Đọc secret từ bản dump database | Secret TOTP, secret webhook, khoá nhà cung cấp và URL nơi đặt được niêm phong (`kernel/security/seal.rs`), xoay khoá bằng `autoxide secrets reseal`; tenant key ở kho khoá ngoài database (`AUTOXIDE_KEY_STORE`, `kernel/security/keys/`); xoá khách huỷ khoá của khách | `AUTOXIDE_SECRET_KEY` bắt buộc ở production (URL công khai `https://`) và ở chế độ `multi`: thiếu thì máy chủ từ chối khởi động (`kernel/ops/builtin.rs`). Máy phát triển được chạy không có, khi đó khoá gốc nằm trong database và bản sao lưu (`doctor` cảnh báo) | Thấp |
| I | Đọc dữ liệu cá nhân từ bản dump hay bản sao lưu bị lấy | Thư mục sao lưu `0700` (`kernel/data/backup.rs`); mật khẩu đã băm; secret đã niêm phong | **Chưa có mã hoá theo trường cho dữ liệu cá nhân nhạy cảm** (cây khoá đã có; bộ mã hoá trường để sau 1.0); **máy chủ không mã hoá bản sao lưu**, và sao lưu định kỳ vào kho file dùng chung dưới tiền tố `kernel/backups/` (`kernel/data/backup/scheduled.rs`; có thể là S3) nơi `0700` không áp dụng; mã hoá trước khi chép ra ngoài là bước của người vận hành ([`docs/DEPLOY.vi.md`](DEPLOY.vi.md)) | Trung bình |
| I | `autoxide copy` trộn dữ liệu vào database đang dùng | Đích phải mới, một transaction, cùng phiên bản schema (`kernel/data/transfer/`) | Chưa thấy | Thấp |
| D | Tranh chấp ghi trên SQLite | Một kết nối ghi, lệnh ghi xếp hàng trong ứng dụng; không lỗi `busy` dưới 1.024 kết nối (đợt test 2026-11) | Sức chứa theo database ghi ở [`docs/CAPACITY.vi.md`](CAPACITY.vi.md) | Thấp |
| D | Danh sách không giới hạn hay offset sâu | Chỉ chia trang keyset (`Find::page`, không `OFFSET`), index cho mỗi cột sắp; gate `api-unpaged-list` | Danh sách cũ còn chờ trong `xtask/api-shape-allow.txt` | Thấp |

## B7. Core ↔ nhà cung cấp bên ngoài

**Tài sản:** dòng tiền (thanh toán, hoàn tiền, tiền vào ngân hàng — core không bao giờ giữ tiền người mua); trạng thái
vận đơn; hoá đơn thuế; credential nhà cung cấp theo khách; secret của webhook ra; vị trí mạng của máy chủ (SSRF).

**Điểm vào:**

- **Vào:** `/api/v1/ledger/webhooks/{provider}/{hook}`, `/api/v1/ledger/bank-feeds/{provider}/{hook}`,
  `/api/v1/shipping/webhooks/{carrier_code}/{hook}/{token}`, và dạng cũ không có `{hook}`
  (`/ledger/webhooks/{provider}`, `/ledger/bank-feeds/{provider}`, `/shipping/webhooks/{carrier_code}/{token}`);
  `POST /api/v1/compliance/kyc/callbacks/{provider}`; `POST /api/v1/plans/store/notifications/{store}` (App Store /
  Google Play, kiểm bằng một bản cài `StorePurchases` — repo chỉ có bản giả cho test); `POST
  /api/v1/conversations/voice/webhooks/{provider}/{line_token}` (thử nghiệm); IPN của MoMo, sao kê SePay, callback
  trạng thái GHN (`modules/momo`, `modules/sepay`, `modules/ghn`). Thân đến dạng `RawBody` dưới giới hạn thân của route
  (`kernel/http/raw_body.rs`).
- **Ra:** thanh toán, vận chuyển, SMS (`modules/esms`), hoá đơn điện tử (`modules/einvoice_sepay`), mail
  (`modules/mail`, SMTP của khách), webhook ra (`modules/webhooks`, chữ ký Standard Webhooks), dò OIDC, tài liệu
  metadata của client OAuth, web push (hợp đồng `WebPushSender`).
- **Địa chỉ do người dùng chọn:** đích webhook, issuer OIDC, host SMTP, endpoint đăng ký push, id client OAuth,
  `return_url` của thanh toán và KYC.

**Giả định tin cậy:**

- Mỗi tài khoản nhà cung cấp thuộc một khách và do khách đó cấu hình; máy chủ không bao giờ lùi về tài khoản của khách
  khác (`kernel/contracts/provider.rs`).
- Năm bộ nối nhà cung cấp trong repo này là **thử nghiệm**: viết theo tài liệu công khai, chưa chạy với dịch vụ thật
  (đầu `lib.rs` của từng bộ nối).

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Giả callback thanh toán, ngân hàng, vận chuyển hay KYC | Tìm khách trước từ mã định danh theo khách không đoán được trong URL, rồi kiểm chữ ký nhà cung cấp bằng secret của khách đó, so sánh thời gian hằng (`kernel/contracts/provider.rs`, `modules/momo/src/gateway.rs`, `modules/sepay/src/feed.rs`) | Route cũ không có `{hook}` lấy khách từ `Host` hay `Autoxide-Tenant` (`modules/ledger/src/http_payments.rs`); chữ ký vẫn kiểm bằng secret của khách đó. Callback KYC được kiểm bằng credential nhà cung cấp chung của máy chủ, không theo khách, và lưu vào khách do `Host` hay header nêu (`modules/compliance/src/kyc.rs`); job hỏi lại nhà cung cấp về lượt xác minh và tìm lượt theo mã tham chiếu duy nhất toàn cục chỉ trong khách đó, nên gửi lại vào khách khác không khớp gì ở đó (đã kiểm 05/12). Chữ ký thật của nhà cung cấp chưa được test (chỉ bản giả) | Thấp |
| S | Callback từ tài khoản hãng vận chuyển của người bán này cập nhật vận đơn của người bán khác | Cập nhật chỉ khớp vận đơn đặt qua đúng tài khoản hãng nhận callback (H-1, `modules/shipping/src/webhooks.rs`) | Chưa thấy | Thấp |
| T | Callback gửi lại | Lưu trước khi xử lý với khoá unique và xử lý bằng job: thanh toán theo (khách, nhà cung cấp, id event của nhà cung cấp) (`modules/ledger/src/payments.rs`), tiền vào ngân hàng theo (khách, nhà cung cấp, id giao dịch) (`modules/ledger/src/bank.rs`), vận đơn theo `event_key` và bảng chuyển trạng thái (`modules/shipping/src/webhooks.rs`) | Chữ ký không gắn thời gian, nên một callback cũ với id event mới sẽ được nhận nếu nhà cung cấp từng ký như vậy; rà id của từng nhà cung cấp theo từng bộ nối **(cần kiểm chứng)** | Thấp |
| T | Lệch số tiền, tiền tệ hay tài khoản mà vẫn quyết toán | Số tiền và tiền tệ so với thanh toán đã lưu; tiền vào phải tới đúng tài khoản ngân hàng của thanh toán (M-1); mục đối soát được nhận trước khi quyết toán (M-2); hoàn tiền không quá số đã thu (L-6); nhà cung cấp hoàn tiền phải khớp (I-1) | Thanh toán ngoại tệ sau đối soát vào dead letter mà chưa có hướng dẫn cho người vận hành (P17) | Thấp |
| R | Tranh chấp về điều nhà cung cấp đã báo | Callback thô giữ trong bảng event của cổng; lệnh gọi nhà cung cấp ghi log không secret, có số đo; bút toán chỉ thêm | Chuỗi sổ cái không có khoá (B6) | Thấp |
| I | Lộ secret của nhà cung cấp | Cấu hình secret niêm phong theo khách và dòng, chỉ ghi qua API cấu hình (`kernel/contracts/provider.rs`) | Chưa thấy | Thấp |
| I | Chuyển hướng mở sau thanh toán hay xác minh danh tính | `return_url` của thanh toán và KYC phải là `https://` trên tên miền đã xác minh của khách hay origin đã khai (P-5, L-11; `kernel/data/tenancy/return_url.rs`, `ledger.return_url_not_allowed`, `compliance.return_url_not_allowed`) | Chưa thấy: `return_url` bị từ chối dừng checkout bằng 422 trước khi tạo đơn (`orders.return_url_not_allowed` / `orders.return_url_invalid`) | Thấp |
| I | SSRF: máy chủ gọi tới địa chỉ nội bộ | Bộ lọc chung `kernel/security/net.rs`: IP không công khai bị từ chối lúc lưu; tên phân giải qua `PublicOnly` lúc kết nối (chống DNS rebinding), tắt chuyển hướng, bỏ qua proxy hệ thống (L-4); dùng cho webhook ra, gửi mail, OIDC, metadata client OAuth, nhà cung cấp; giao thức không phải HTTP phân giải một lần và kết nối tới đúng IP đó | 65 case SSRF mỗi database: không chạm được listener cục bộ | Thấp |
| I | Web push tới địa chỉ nội bộ | Đăng ký push chỉ nhận host công khai; hợp đồng `WebPushSender` đòi kết nối tới IP công khai (PT-10, `kernel/contracts/push.rs`) | Repo này chưa có bộ gửi web push thật | Thấp |
| D | Lệnh gọi ra treo hay trả thân rất lớn | `http_client` có hạn giờ, không theo chuyển hướng; thân response giới hạn bởi `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` (I-2); thân webhook giới hạn theo route | Chưa thấy | Thấp |
| D | Lạm dụng chi phí SMS (mỗi tin do cửa hàng trả) | Giới hạn theo số, theo khối client và theo giờ (P-2, PT-4) | Chưa thấy | Thấp |
| E | Lệnh gọi nhà cung cấp trong transaction ghi khoá database | Luật: không gọi mạng trong transaction ghi (CLAUDE.md "Luật dữ liệu") | Canh bằng rà soát, chưa có gate | Thấp |
| E | Webhook ra lộ event mà chủ bên nhận không được xem | Tạo webhook đòi permission luồng của event ở nút của endpoint; endpoint của một nút chỉ nhận event của nhánh khi chủ còn được xem; payload có ký (`modules/webhooks/src/signature.rs`) | Xem B4 | Thấp |

## B8. Core ↔ nhà cung cấp AI

**Tài sản:** nội dung của khách gửi cho mô hình; ngân sách mô hình của người vận hành hay khách; tính toàn vẹn của thứ
được đăng; chỉ dẫn cho mô hình.

**Điểm vào:** tính năng gọi `TextModel` hay `Embedder` (`kernel/contracts/ai.rs`, do `modules/ai` cung cấp): gợi ý SEO
và chữ thay ảnh (`media`, `content`), bản dịch, bản nháp sản phẩm từ chữ hay ảnh (`catalog`), bản nháp trả lời hỗ trợ
(`modules/support/src/ai.rs`), tóm tắt đánh giá (`modules/orders/src/reviews.rs`), bản nháp hội thoại, bộ lọc danh sách
bằng lời thường (`kernel/ops/filter_parse.rs`), tìm theo nghĩa. AI agent với vai client API thuộc B1–B3.

**Giả định tin cậy:**

- AI tắt cho tới khi người vận hành cấu hình nhà cung cấp ([`docs/AI.vi.md`](AI.vi.md)).
- Kết quả của mô hình là dữ liệu chưa tin: phải khớp JSON Schema và chỉ thành **gợi ý hay bản nháp**; người (hay agent
  có permission đăng) quyết.
- Luật cho mô hình ở `instructions`; dữ liệu người dùng chỉ ở `input`.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Nội dung kẻ tấn công kiểm soát (đánh giá, phiếu hỗ trợ, mô tả sản phẩm) bảo mô hình làm việc khác (prompt injection) | Tách chỉ dẫn và dữ liệu vào; kết quả phải khớp JSON Schema (`ai.output_invalid`); mô hình không có tool, không có credential; kết quả chỉ là bản nháp; bộ lọc danh sách phân tích xong được kiểm với schema bộ lọc và không bao giờ chạy lệnh | Injection vẫn làm lệch được bản nháp; người duyệt là control. Mục do AI tạo mang `ai_generated`, lúc đăng ghi `ai_reviewed` ([`docs/AI.vi.md`](AI.vi.md)) | Thấp |
| T | Bản nháp đè lên chỉnh sửa của người | Bản dịch chỉ lưu nếu không ai đổi bản đích từ lúc xin (`content.translation_conflict`) | Chưa thấy | Thấp |
| T | Kết quả mô hình mang markup hay link không an toàn | Bản nháp chỉ thành nội dung khi lưu qua API thường, nơi nó được kiểm như dữ liệu người nhập (văn bản định dạng là JSON ProseMirror theo danh sách cho phép, từ chối link `javascript:`); bản dịch giữ link, ảnh và id của bản gốc | Bản nháp dạng chữ trơn (trả lời hỗ trợ, tóm tắt) lưu dạng chữ: client hiển thị dạng HTML phải escape **(cần kiểm chứng theo từng tính năng)** | Thấp |
| R | Ai đã đăng chữ do AI viết | `ai_reviewed` kèm người và thời điểm lúc đăng; chuỗi audit | Chưa thấy | Thấp |
| I | Gửi dữ liệu cá nhân hay riêng tư cho nhà cung cấp | Danh sách thứ được gửi có ghi trong tài liệu; ảnh riêng chỉ gửi khi `AUTOXIDE_MEDIA_AI_SEND_PRIVATE=true`; lịch sử hỗ trợ gửi không kèm email và số điện thoại; prompt, nội dung và key không bao giờ ghi log ([`docs/AI.vi.md`](AI.vi.md)) | Nhà cung cấp do người vận hành chọn; thoả thuận xử lý dữ liệu là việc của họ | Thấp |
| D | Cạn ngân sách | Hạn mức token mỗi ngày theo khách từ gói (`ai.daily_tokens`) hay `AUTOXIDE_AI_DAILY_TOKEN_LIMIT`, đếm trong database chung các máy chủ (`modules/ai/src/usage.rs`); giới hạn theo key | Kiểm trước khi gọi và ghi lượng dùng sau khi gọi, nên các lệnh gọi đồng thời có thể vượt hạn mức ngày vài lần gọi | Thấp |
| E | AI agent đăng hay xoá vượt vai của nó | Permission `_own` giới hạn key của agent vào mục tạo bằng cùng key; không lưu trữ / xoá khi không có permission (`content.write_own`, `content.publish_own`) | Chưa thấy | Thấp |

## B9. Người vận hành ↔ máy chủ

**Tài sản:** môi trường và secret; kho khoá; quyền của CLI trên mọi khách; log, số đo và trace.

**Điểm vào:** CLI `autoxide` (`docs/cli.json`): `serve`, `migrate`, `backup`, `restore`, `copy`, `upgrade`, `rollback`,
`doctor`, `healthcheck`, `config`, `task`, `demo`, `ai check`, `secrets reseal`, `keys init|status|rotate-kek`, `tenant
*` (tạo, cấp phát, dời, tách, gộp, ngừng, chỉ đọc, xoá bản chép…), `placement add|storage|check|country|list`, `user
create|invite|reset-mfa|remove-passkeys`, `initial-password`, `jobs failed|retry`; biến môi trường, gồm
`AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL` / `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD[_FILE]` (tạo quản trị viên lúc khởi động); xuất
OTLP và log drain (`crates/host`).

Người vận hành được tin, nên ranh giới này nói về **nhầm lẫn** và về **thứ rời máy chủ** qua telemetry.

| STRIDE | Mối đe doạ | Control đang có | Rủi ro còn lại | Mức |
| ------ | ---------- | --------------- | -------------- | --- |
| S | Secret yếu hay secret mẫu ở production | Giá trị mẫu bị từ chối lúc khởi động; độ dài tối thiểu (`kernel/security/secret.rs`); `autoxide doctor` báo vấn đề cấu hình | `AUTOXIDE_SECRET_KEY` vẫn có thể để trống (xem B6) | Thấp |
| T | Lệnh CLI đánh nhầm khách hay database | Mặc định chạy thử khi dời khách; kiểm trước; `copy` từ chối đích đã dùng; migration có khoá | Chưa thấy | Thấp |
| T | Hai thao tác khoá cùng lúc làm hỏng kho khoá | File khoá ghi không đè, ghi dấu vân tay (`kernel/security/keys/`) | `keys rotate-kek` chạy cùng lúc xoá khách có thể ghi lại file khoá vừa huỷ (đừng chạy song song) | Thấp |
| R | Việc khôi phục tài khoản của người vận hành không hiện với khách | `user reset-mfa` và `remove-passkeys` đi qua service với tác nhân hệ thống và phát event (`modules/auth/src/recovery.rs`) | Việc người vận hành làm thẳng trên database không được ghi (được tin) | Thấp |
| I | Telemetry lộ dữ liệu khách | Span mang mẫu route và id khách, không đường dẫn thô; nhãn số đo là tập nhỏ cố định (method, route, status); số điện thoại được che trong log (`crates/host/`, `kernel/http/log.rs`) | `traceparent` của client chỉ thành link của span request; với `AUTOXIDE_OTEL_TRUST_TRACEPARENT=true` (máy chủ sau gateway của chính người vận hành) mới thành cha | Thấp |
| D | Việc nền ngừng mà không ai biết | `autoxide doctor` kiểm database, migration, khoá gốc, khoá, chuỗi audit và checkpoint của nó, tuổi bản sao lưu; `autoxide jobs failed` và `retry`; số đo và cảnh báo ([`docs/DEPLOY.vi.md`](DEPLOY.vi.md)) | Chưa thấy | Thấp |

---

## Ngoài phạm vi

- Người vận hành: ai có shell, môi trường, database, kho file hay bản sao lưu. Các cấu hình sai mà
  [`SECURITY.vi.md`](../SECURITY.vi.md) liệt kê (CORS `*`, `/metrics` công khai, rate limit bằng `0`, header địa chỉ
  client khi không có proxy, secret để trống).
- DoS theo lưu lượng; khuếch đại rẻ bằng một request **thì** trong phạm vi.
- Quản trị viên làm điều quản trị viên được làm trong khách của mình.
- Giao diện người dùng và bên dùng SDK (repo riêng), reverse proxy, cấu hình TLS, hệ điều hành, môi trường chạy
  container, DNS của tên miền khách.
- Tài khoản thật ở nhà cung cấp (thanh toán, ngân hàng, SMS, vận chuyển, hoá đơn điện tử, định danh) và nhà cung cấp
  AI; bảo mật của chính họ.
- Module ngoài do người cài biên dịch vào binary.
- Chuỗi cung ứng ngoài phần `cargo deny`, `gitleaks`, action đã ghim và bản phát hành có ký phủ
  ([`docs/VERIFYING.vi.md`](VERIFYING.vi.md)).
- Bản thân việc tuân thủ pháp luật (xem [`docs/COMPLIANCE.vi.md`](COMPLIANCE.vi.md)); mô hình này chỉ xét control kỹ
  thuật của nó.

## Trách nhiệm của người vận hành

Các control này không nằm trong máy chủ; nhiều dòng ở trên dựa vào chúng. [`docs/DEPLOY.vi.md`](DEPLOY.vi.md) có các
bước.

| Trách nhiệm | Vì sao | Dòng dựa vào |
| ----------- | ------ | ------------ |
| Kết thúc TLS ở reverse proxy; chỉ mở proxy ra ngoài | Máy chủ nói HTTP trơn | B1 (credential trên đường truyền) |
| Chỉ đặt `AUTOXIDE_HTTP_CLIENT_IP_HEADER` / `AUTOXIDE_HTTP_TRUSTED_PROXIES` khi đứng sau proxy mình kiểm soát | Nếu không, client nào cũng tự chọn địa chỉ và né giới hạn theo địa chỉ | B1 S, B3 S |
| Đặt `AUTOXIDE_SECRET_KEY` và `AUTOXIDE_AUTH_TOKEN_SECRET` giá trị ngẫu nhiên, ngoài database và bản sao lưu của nó | Để trống khoá gốc thì một bản sao database mở được mọi secret đã niêm phong và khoá chuỗi audit | B3, B6 |
| Đặt `AUTOXIDE_KEY_STORE`, chạy `autoxide keys init` sau khi tạo khách, sao lưu kho khoá tách khỏi database | Tenant key không được đi theo bản sao lưu database | B6 |
| Đặt `AUTOXIDE_AUDIT_ANCHOR_DIR` vào nơi lưu mà người ghi database không viết lại được (máy khác, ổ ghi một lần) | Không có checkpoint thì chuỗi audit bị cắt ngắn không bị phát hiện | B6 |
| Mã hoá bản sao lưu trước khi rời máy; hạn chế quyền tới nơi sao lưu (cả bucket S3 của sao lưu định kỳ) | Máy chủ không mã hoá bản sao lưu | B6 |
| Chỉ máy chủ với tới database, kho file và mạng nội bộ; trên PostgreSQL, trỏ `DATABASE_READ_URL` vào một role chỉ đọc được (DEPLOY chưa có bước này; SQLite không có role) | Kết nối chỉ đọc được ép ở phiên, không ở role database | B6 |
| Giữ `/metrics` (`AUTOXIDE_HTTP_METRICS`) và `/api/docs` khỏi internet (`AUTOXIDE_HTTP_METRICS_ADDRESS` trên giao diện mạng riêng), giữ CORS là danh sách, giữ rate limit bật | Cấu hình sai đã ghi trong tài liệu | B1 |
| Tắt các công tắc `AUTOXIDE_*_ALLOW_PRIVATE_NETWORKS` (webhook, mail, OIDC, OAuth) ở production | Mỗi công tắc tắt bộ lọc SSRF cho lệnh gọi ra của nó | B7 |
| Đặt giới hạn theo khách (`AUTOXIDE_HTTP_RATE_LIMIT_TENANT_PER_MINUTE` hay theo gói) trên máy chủ dùng chung; nhiều máy chủ thì dùng `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` | Giới hạn theo khách tắt mặc định; giới hạn trong bộ nhớ nhân lên theo số máy chủ (giới hạn theo địa chỉ luôn theo tiến trình) | B1 D |
| Để tự đăng ký (`AUTOXIDE_PLANS_SIGNUP`) tắt trừ khi bán cho công chúng; bảo vệ `AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD[_FILE]` | Khách vãng lai tạo được khách mới; mật khẩu khởi tạo tạo ra quản trị viên | B1, B9 |
| Rà module ngoài như mọi thư viện phụ thuộc; chạy `cargo autoxide check` trên chúng | Không có sandbox trong tiến trình | B5 |
| Chọn nhà cung cấp AI và nhắn tin, ký thoả thuận xử lý dữ liệu với họ | Nội dung của khách rời máy chủ | B7, B8 |
| Chạy nhiều máy chủ cùng cấu hình và `AUTOXIDE_TENANCY_CACHE_SECONDS` ngắn nếu cần ngừng khách có hiệu lực nhanh | Cache theo từng tiến trình | B4 |
| Vá hệ điều hành, môi trường container và PostgreSQL; không giữ log lâu hơn cần | Ngoài máy chủ | — |

## Rủi ro còn lại chưa có control đủ

Các dòng mức **Trung bình** ở trên. Không có mục Cao ở thời điểm viết. Trạng thái từng mục ở
[`docs/ROADMAP.md`](ROADMAP.md); ở đây chỉ nêu loại — chi tiết của lỗi chưa sửa chỉ chia sẻ riêng, qua kênh trong
[`SECURITY.vi.md`](../SECURITY.vi.md).

| # | Rủi ro | Ranh giới | Vì sao không phải Thấp |
| - | ------ | --------- | ---------------------- |
| 1 | Chuỗi băm sổ cái không khoá, không checkpoint ngoài database | B6 | Sổ sách tiền bị người ghi database không phải người vận hành (credential lộ, chèn mã) viết lại mà không phát hiện |
| 2 | Checkpoint audit: lịch neo nằm trong database (chặn, cắt, bỏ chặn trong khung giờ của `doctor` không để dấu); khoá công khai chưa ghim ở ngoài | B6 | Làm mất ý nghĩa của việc neo trước người ghi database như vậy |
| 3 | Chưa mã hoá theo trường dữ liệu cá nhân nhạy cảm; máy chủ không mã hoá bản sao lưu, sao lưu định kỳ nằm ở kho file dùng chung | B6 | Bảo vệ bản dump hay bản sao lưu bị lấy chỉ dựa vào bước của người vận hành |

## Dùng tài liệu này cho đợt kiểm thử bên ngoài

**Dựng môi trường.** Dùng `AUTOXIDE_TENANCY_MODE=multi`, ít nhất hai khách cộng khách nền tảng, cây tổ chức với nhân sự
theo đơn vị và điều kiện membership, và cả hai database. Script của đợt tháng 11/2026
([`docs/security/pentest-2026-11/scripts/`](security/pentest-2026-11/scripts/)) dựng môi trường như vậy và một ma trận
case; dùng lại làm mốc thay vì lặp lại các nhóm đã sinh. Trỏ mọi nhà cung cấp vào bản giả cục bộ hay tài khoản sandbox
của chính bạn; chỉ test bản cài của chính bạn.

**Trọng tâm gợi ý, giá trị cao trước:**

1. **Bề mặt mới từ sau đợt tháng 11:** GraphQL (tương đương permission với REST từng field, toả rộng trong giới hạn,
   fragment và alias), máy chủ uỷ quyền OAuth cho client MCP (đồng ý, PKCE, redirect URI, đăng ký động, gắn audience,
   thu hồi), lô đồng bộ ngoại tuyến (giới hạn, idempotency, permission từng lệnh), webhook ra do nhân sự theo nhánh
   tạo, tự đăng ký khách khi bật, bộ lọc khách theo cấu trúc của `tenant.db()` và các lối thoát của nó (`db.sql`,
   `all_tenants`).
2. **Phần các đợt trước chưa phủ:** passkey và OIDC trọn trong trình duyệt; callback thanh toán, sao kê và vận chuyển
   với chữ ký thật (tài khoản sandbox); dời, tách, gộp khách giữa các database khi có tải; khách có database riêng; upload
   file và media ở giới hạn kích thước và với nội dung HTML / SVG; `ai` với mô hình thật.
3. **Logic trao quyền và phạm vi (B3):** role, điều kiện membership, uỷ quyền, lần cấp và yêu cầu hỗ trợ, chia sẻ bản
   ghi, SCIM, phạm vi API key ∩ chủ key, grant OAuth, `run_as` của tự động hoá, step-up, duyệt — mọi đường mà một
   principal có hơn người tạo hay người giữ nó, hoặc giữ quyền sau khi bị thu hồi.
4. **Cách ly khách và nhánh (B4):** SQL viết tay và quét chéo khách; tool MCP so với endpoint REST từng cái; xuất dữ
   liệu, sandbox và dời khách.
5. **Xác định khách theo host và CORS (B1):** tên miền đã xác minh, `?site=`, tên miền đổi giữa các khách, TTL cache
   trên nhiều máy chủ, khách đã ngừng, `Origin` của WebSocket.
6. **Đường tiền (B5, B7):** kiểm số tiền và tiền tệ trên mọi đường thanh toán, hoàn tiền, POS, ví trả trước và khuyến
   mãi; tranh chấp trên cả hai database; gửi lại callback.
7. **Rủi ro còn lại ở trên:** xác nhận hay bác bỏ từng dòng Trung bình bằng một case cụ thể.
8. **Từng control ghi (cần kiểm chứng)** dưới đây.

**Báo cáo.** Dùng thang mức độ của [đợt rà soát tháng 11/2026](security/review-2026-11.md#severity) và kênh riêng trong
[`SECURITY.vi.md`](../SECURITY.vi.md). Nêu ranh giới (B1–B9) và loại STRIDE theo tài liệu này.

## Control cần kiểm chứng

Control do thiết kế hay tài liệu mô tả nhưng chưa được lần theo trọn trong code khi viết tài liệu này:

1. Mọi module giữ dữ liệu cá nhân đều đăng ký để xuất và xoá; chưa có gì ép module mới (B5).
2. Sandbox chỉ chép cấu hình và sản phẩm, ở mọi module; mọi bộ chuyển khi đẩy sandbox về kiểm lại permission và bất
   biến (B4).
3. Callback vào từ nhà cung cấp: id event hay id giao dịch của từng bộ nối đúng là id duy nhất của chính nhà cung cấp (B7).
4. Bản nháp AI lưu dạng chữ trơn: mọi trường đưa cho client đều ghi rõ là chữ, không phải HTML (B8).

## Giữ tài liệu này cập nhật

Sửa file này trong cùng pull request với thay đổi thêm một ranh giới, một loại điểm vào (loại credential mới, callback
vào mới, giao thức ra mới) hay một control nêu ở đây, và giữ bản tiếng Anh khớp.

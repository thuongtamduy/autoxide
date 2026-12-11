# Nhật ký audit

[English](AUDIT.md)

Module `audit` giữ **bản ghi chỉ thêm của mọi thay đổi**: ai làm (một người, một AI agent, chương trình
khác, nhân sự nền tảng, hệ thống), việc gì, với bản ghi nào, lúc nào, trạng thái trước và sau. Không module
nào gọi nó: mọi module phát event về thay đổi của mình, nhật ký audit ghi mỗi event thành một dòng. Module
bạn thêm vào được ghi audit mà không phải sửa `audit`.

## Đọc nhật ký

| Việc | REST | Tool MCP | Permission |
|---|---|---|---|
| Danh sách, mới nhất trước, phân trang | `GET /api/v1/audit` | `audit.list_entries` | `audit.read` |
| Một dòng | `GET /api/v1/audit/{id}` | `audit.get_entry` | `audit.read` |
| Xuất một khoảng thời gian ra file | `GET /api/v1/audit/export` | — (dùng `list_entries`) | `audit.read` |
| Kiểm không có gì bị sửa | `GET /api/v1/audit/verification` | `audit.verify_chain` | `audit.verify` |
| Hoạt động gần đây dạng câu | `GET /api/v1/audit/activity` | — | đã đăng nhập |
| Hoạt động của một bản ghi | `GET /api/v1/kernel/records/{kind}/{id}/activity` | — | đọc được bản ghi |

Các bộ lọc kết hợp bằng AND, như nhau ở danh sách, bản xuất và tool:

| Bộ lọc | Ví dụ |
|---|---|
| `actor_user_id` | thay đổi do người này làm |
| `actor_kind` | `agent,service` — `user`, `agent`, `service`, `support`, `app`, `scim`, `system`, `public` |
| `subject` | `auth.user:<id>` — thay đổi của một bản ghi |
| `action` | `auth.user_updated` — một loại thay đổi (tên event) |
| `module` | `auth` |
| `from`, `to` | `2026-12-01T00:00:00Z` — lúc thay đổi xảy ra; gồm `from`, không gồm `to` |

`include=actor` (tool: `include_actor: true`) thêm tên hiển thị của người làm. Giá trị lọc vô nghĩa (loại
bên làm lạ, `to` không sau `from`, `subject` sai dạng) trả `422 validation_failed` kèm mọi lỗi một lần, không
bao giờ trả danh sách rỗng.

### Ai thấy gì

`audit.read` được cấp **ở một nút của cây tổ chức**, như mọi permission dữ liệu. Mỗi dòng nhớ nút của bản ghi
nó nói tới (`org_id`; bản ghi không thuộc nút nào thì là nút gốc của khách):

- độ sâu `tenant`: mọi dòng của khách;
- độ sâu `subtree` / `unit`: dòng về bản ghi ở nút đó (và các nút dưới);
- độ sâu `own`: dòng của thay đổi do chính người gọi làm.

Dòng ngoài phạm vi coi như không có: danh sách bỏ qua, `GET /api/v1/audit/{id}` trả 404. API key "chỉ bản ghi đã chọn" không thấy dòng nào: dòng audit chứa dữ liệu của mọi bản ghi, không
chỉ bản ghi được chia sẻ. Giá trị trước / sau
của event mang dữ liệu cá nhân bị bỏ (`null`) trừ khi bạn có thêm permission đọc dữ liệu cá nhân không che của
module đó **tại nút của dòng**.

### Xuất file

`GET /api/v1/audit/export?format=ndjson|csv` trả một file, dòng cũ nhất trước, cùng bộ lọc, phạm vi và cách
che như danh sách. NDJSON mỗi dòng một đối tượng JSON (đúng trường của API); CSV có hàng tiêu đề, giá trị
trước / sau / chi tiết là JSON dạng chữ. Ô mà bảng tính sẽ hiểu là công thức (mở đầu bằng `=`, `+`, `-`,
`@`) được thêm `'` phía trước. Tối đa 20000 dòng và 32 MB dữ liệu trước / sau / chi tiết một file: nhiều hơn trả `422 audit.export_too_large` — chia
khoảng thời gian bằng `from` / `to`.

## Chống sửa lén

Các dòng của một khách nối thành **chuỗi băm**: mỗi dòng mang HMAC-SHA256 của nội dung và của dòng trước,
dưới khoá của khách mà database không giữ ở dạng rõ. Sửa, xoá hay chèn một dòng làm đứt chuỗi từ chỗ đó. Khi
đặt `AUTOXIDE_AUDIT_ANCHOR_DIR` (hay có module bộ nối), một job ký **checkpoint** của mọi chuỗi mỗi 15 phút và
lưu ngoài database, nên dựng lại cả chuỗi cũng bị phát hiện (xem [DEPLOY](DEPLOY.vi.md)).

Ba cách kiểm:

- `GET /api/v1/audit/verification` (permission `audit.verify` ở nút gốc của khách; không qua API key chỉ
  bản ghi đã chọn) hay tool `audit.verify_chain`: kiểm khách của
  người gọi, trả `intact` kèm số dòng, hoặc `broken` kèm dòng đầu tiên không khớp và lý do. Đọc cả nhật ký nên
  chậm với khách lớn; không đổi gì.
- `autoxide doctor`: kiểm mọi khách và checkpoint mới nhất.
- task `audit.verify_anchors`: kiểm mọi khách với mọi checkpoint.

Muốn xoay khoá chuỗi của mọi khách: dừng mọi máy chủ đang ghi vào database, rồi chạy
`autoxide task audit.rotate_chain_key confirm=true`. Task kiểm mọi chuỗi và checkpoint mới nhất trước (một chuỗi
không khớp thì không đổi gì), rồi với từng khách: cho khoá cũ nghỉ, ký lại bằng khoá mới các bằng chứng giữ cho tài
khoản đã xoá (ghi nhận, giữ quá thời hạn lưu, rằng dữ liệu của các dòng về tài khoản đó được bỏ có chủ ý) và thêm dòng
`audit.chain_key_changed`. Từ đó kiểm chuỗi chỉ nhận bằng chứng ký bằng khoá đang dùng. Task dừng giữa chừng thì
dòng mới và việc dọn theo thời hạn bị từ chối, `autoxide doctor` báo: chạy lại task với `resume=true` — chỉ khi chính
bạn đã bắt đầu lượt xoay đó (không có nơi lưu checkpoint thì thêm `without_checkpoints=true`). Event audit bị
từ chối trong lúc đó được giao lại, quá 10 lần thì nằm trong nhóm event giao hỏng.

## Dữ liệu nhạy cảm trong dòng audit

- Trường có tên cho thấy chứa bí mật được lưu thành `"[redacted]"`, ở mọi độ sâu của payload: tên có một
  trong các từ `password`, `passwd`, `passphrase`, `secret`, `token`, `apikey`, `otp`, `totp`, `pin`, `cvv`,
  `cvc`, `credential(s)`, `cookie`, `authorization`, hay các cặp `api key`, `private key`, `access key`,
  `signing key`, `secret key`, `encryption key`, `recovery code(s)`, `card number` — từ tách ở `_`, `-` và
  chỗ camelCase, nên `client_secret`, `refreshToken`, `password_hash`, `pin_code` đều tính. Tên có từ cuối
  chỉ mô tả bí mật (`id`, `ids`, `at`, `count`, `changed`, `kind`, `type`, `name`, `expires`, `hint`, `set`,
  `enabled`, ví dụ `token_id`, `password_changed_at`) và giá trị `true` / `false` / `null` được giữ. Module
  không bao giờ nên đưa bí mật vào event; đây là lưới an toàn.
- Email của người chưa có tài khoản (lời mời, thư gửi lỗi) chỉ lưu bản băm SHA-256.
- Khi tài khoản bị xoá, giá trị trước / sau / chi tiết của mọi dòng về tài khoản đó bị xoá; ai làm gì lúc nào
  vẫn còn, chuỗi vẫn kiểm được.

## Giữ bao lâu

`AUTOXIDE_AUDIT_RETENTION_MONTHS` tháng (mặc định và tối thiểu 12; một tháng tính 31 ngày). Nghị định
333/2026/NĐ-CP (hiệu lực từ 19/08/2026, quy định chi tiết Luật An ninh mạng 116/2025/QH15) yêu cầu nhật ký hệ
thống truy xuất được ít nhất 12 tháng (Điều 16 khoản 6 điểm c; Điều 20 khoản 3), nên đặt thấp hơn thì chương
trình không khởi động; đặt cao hơn khi luật khác buộc giữ lâu hơn.

Job hằng ngày (`audit.purge`) xoá dòng cũ hơn ở **đầu** chuỗi của từng khách, theo lô, không bao giờ xoá giữa
chuỗi. Trước khi xoá một lô, job kiểm lô đó với chuỗi (lô đã bị sửa thì không xoá, job báo lỗi); đầu chuỗi
ghi lại chỗ kết thúc của phần đã xoá, nằm trong chữ ký của nó, nên `GET /api/v1/audit/verification`,
`autoxide doctor` và checkpoint vẫn kiểm được phần còn lại. Kết quả kiểm có `removed_before` khi đã xoá dòng.
Dòng xoá tài khoản được giữ tới khi các dòng đã bỏ dữ liệu sau nó cũng đủ cũ. Dữ liệu cá nhân trong dòng được
hạn chế như trên, theo nguyên tắc hạn chế lưu trữ của Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15.

## Cho người viết module

Không phải gọi gì. Khai event (`Manifest::events`), ghi cùng transaction với thay đổi (`Outbox::record`) với
`{"before": …, "after": …}` và `org_id` của bản ghi, là chúng có trong nhật ký. Event có payload mang dữ liệu
cá nhân thì đánh dấu `EventInfo::personal(…)`; muốn hiện trong hoạt động gần đây thì cho câu bằng
`EventInfo::activity(…)`.

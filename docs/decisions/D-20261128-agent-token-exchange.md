## D-20261128-agent-token-exchange · Uỷ quyền cho agent: đổi token RFC 8693 thành grant con hẹp quyền, sống ngắn, chết theo grant cha — 2026-11-28 — agent quyết

Chủ đề: Xác thực, phân quyền, bảo mật

Quyết định:

- `POST /api/v1/auth/oauth/token` nhận `grant_type=urn:ietf:params:oauth:grant-type:token-exchange` (RFC 8693):
  `subject_token` là access token OAuth (`axo1_…`) của một grant người đã duyệt, `subject_token_type` là
  `urn:ietf:params:oauth:token-type:access_token`, `client_id` phải là client của grant đó, `scope` bắt buộc và là tập
  con permission của grant. Tham số mở rộng `actor_name` (1–100 ký tự) đặt tên agent nhận token; `actor_token` không
  nhận.
- Kết quả là **grant con** (`auth_oauth_grants.parent_grant_id`, `actor_name`), cùng người duyệt, cùng resource: chỉ một
  access token, không refresh token, sống tối đa `access_ttl` và không quá hạn của token gốc lẫn grant cha; `resource`
  gửi kèm phải khớp resource của grant cha (`invalid_target`). Xác thực token con kiểm cả grant cha còn sống. Grant con không đổi tiếp được
  (một tầng). Một grant cha giữ tối đa 20 grant con còn sống. Thu hồi grant cha (người dùng, quản trị, phát hiện dùng
  lại, khoá tài khoản) thu hồi mọi grant con trong cùng transaction; lần đổi giữ dòng cha bằng `UPDATE … WHERE
  revoked_at IS NULL` trước khi ghi con, nên đổi đồng thời với thu hồi không để lại grant con sống. Grant con hết hạn quá
  30 ngày bị việc dọn của `auth` xoá.
- "Agent nào làm thay ai": người = `user_id` của grant, agent = id grant con (credential của request, ghi ở audit, nhật
  ký request, giới hạn tốc độ theo credential) + `actor_name` + `parent_grant_id` trong danh sách lần duyệt. Hạn mức theo
  agent = giới hạn tốc độ theo credential sẵn có của kernel (mỗi grant con một hạn mức riêng; một client nhiều nhất 21
  hạn mức — grant gốc và 20 grant con — chấp nhận được vì mỗi grant con vẫn chịu giới hạn theo khách). API key loại `agent`
  (gắn một người, permission là tập con, có hạn, thu hồi được, có duyệt của quản trị) vẫn là đường cho agent không dùng
  OAuth.

Lý do: agent hay giao việc cho agent khác; đưa nguyên token của mình là đưa toàn bộ quyền và hạn của nó. RFC 8693 là chuẩn
cho đúng việc này, và client OAuth đã có sẵn ở đây (D-20261126-mcp-oauth), nên token con chỉ là một dòng grant nữa đi qua
cùng đường kiểm (`within_scope`, step-up, guardrail) — không có đường xác thực mới.

Đã cân nhắc: token tự chứa (JWT có claim `act`) — loại vì không thu hồi tức thì được và thêm khoá ký; nhận cả JWT phiên
đăng nhập làm `subject_token` — để sau (phiên người dùng dùng API key loại `agent` hay luồng OAuth đầy đủ); cho đổi nhiều
tầng — loại cho 1.0 vì chuỗi thu hồi và hiển thị phức tạp mà chưa có nhu cầu; ngân sách tiền theo agent — chưa có module
nào tính tiền theo lời gọi, nên chỉ có hạn mức tốc độ.

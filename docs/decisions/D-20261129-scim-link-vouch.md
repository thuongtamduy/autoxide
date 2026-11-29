## D-20261129-scim-link-vouch · Luật nhóm SCIM chỉ cấp role mà người bảo lãnh tài khoản cấp được; còn lại chờ duyệt — 2026-11-29 — agent quyết

Chủ đề: Xác thực, phân quyền, bảo mật

Quyết định (module `auth`, P16 của bước 70):

1. `auth_scim_users.created_by` là **người bảo lãnh** tài khoản và email của nó: người tạo token đã tạo hay nhận về
   liên kết, đã đổi email qua SCIM gần nhất, hay đã duyệt tài khoản. Luật ánh xạ của nhóm chỉ cấp (nút, role) khi
   CẢ người đưa vào nhóm (`added_by`) LẪN người bảo lãnh cấp được (`ScimService::wanted_grants`); còn lại chờ duyệt
   (không cấp, không gỡ). NULL (dòng cũ) không cấp được gì.
2. Lần đồng bộ **không còn tự thu hồi rồi nâng** (bỏ `guard_link_raise` của D-20261128-scim-owners mục 2): nâng tài khoản
   lên trên người bảo lãnh chỉ đi qua duyệt. `POST …/scim/groups/{id}/members/{user_id}/approve`: khi người bảo lãnh cũ
   không cấp được role của nhóm, người duyệt nhận bảo lãnh và mọi cửa vào cũ bị thu hồi (`lock_out_in`) trong CÙNG
   transaction, dưới khoá dòng người dùng. Hệ thống danh tính gửi email bằng token mạnh thì người tạo token đó thành
   người bảo lãnh (đổi email vốn thu hồi cửa vào cũ). Hướng dẫn dặn xem email trước khi duyệt.
3. Lần cấp dưới khoá dòng người dùng kiểm lại: người bảo lãnh và email (`ScimLink`, lệch thì xét lại — 409
   `auth.scim_link_changed` sau 3 lần) và **dòng thành viên làm căn cứ** cho từng cặp còn nguyên (`ScimTarget::basis`):
   bị gỡ khỏi nhóm, hay gỡ rồi thêm lại (dòng mới, chưa duyệt) trong khe thì không cấp.

Lý do: kiểm độc lập #635 chỉ ra R1 chưa đóng về hậu quả: lần đồng bộ xét lại sau khi token quyền thấp đổi email vẫn thu
hồi rồi cấp admin cho tài khoản mang email kẻ tấn công, mà đặt lại mật khẩu không chặn tài khoản SCIM — cùng lỗ với
biến thể (i) của D-20261125-scim-sync-report mục 7. Thu hồi credential không đủ khi email (đường đặt lại mật khẩu) do
người không bảo lãnh đặt; cho cặp đó chờ duyệt đóng trọn mà không phải thêm trạng thái "email chưa bảo lãnh" vào
luồng đặt lại mật khẩu, link đăng nhập, OIDC.

Đã cân nhắc:
- Ghi người đặt email riêng và chặn đặt lại mật khẩu / link đăng nhập tới khi bảo lãnh: chạm nhiều luồng ngoài SCIM
  (reset, login link, xác minh email, OIDC tự liên kết) — dễ sót đường.
- Token mạnh gửi lại `User` (không đổi email) thì tự bảo lãnh: hệ thống danh tính gửi lại định kỳ, mọi tài khoản token
  thấp tạo sẽ được bảo lãnh ngầm kèm thu hồi lặp lại — loại; bảo lãnh qua đổi email hay duyệt.
- Giữ thu hồi-rồi-cấp tự động và chỉ bỏ xác minh email: không chặn đặt lại mật khẩu — không đóng.

Hệ quả: tài khoản do token quyền thấp tạo rồi được token admin đưa vào nhóm admin phải được duyệt (trước đây: thu hồi
rồi cấp tự động); tài khoản liên kết trước m0049 cần duyệt cho role mới qua SCIM.

Thay: phần "thu hồi trước lần cấp" (mục 2) và câu về biến thể (i) của D-20261128-scim-owners

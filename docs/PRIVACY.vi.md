# Tuân thủ dữ liệu cá nhân (`privacy`)

[English](PRIVACY.md)

Module `privacy` giúp một khách (bên kiểm soát dữ liệu) làm đúng nghĩa vụ của Luật Bảo vệ dữ liệu cá nhân số
91/2025/QH15 và Nghị định 356/2025/NĐ-CP (cùng hiệu lực từ 01/01/2026). Module trung lập: sản phẩm nào cũng dùng
được. Mọi route nằm dưới `/api/v1/privacy`; hợp đồng đầy đủ ở tài liệu OpenAPI.

Các thời hạn dưới đây là **dữ liệu có ngày hiệu lực**, không viết cứng trong code: `GET /api/v1/privacy/rules` liệt
kê mọi phiên bản và văn bản luật mỗi phiên bản theo. Yêu cầu hay sự cố giữ phiên bản có hiệu lực vào ngày nhận hay
ngày phát hiện (`rule_version`). Đây không phải tư vấn pháp lý; khách tự chịu trách nhiệm tuân thủ của mình.

## Đồng ý

1. Nhân sự có `privacy.purposes.manage` khai từng **mục đích** xử lý (`POST /purposes`): `key` ổn định
   (`marketing.email`), tên và **thông báo** người dùng đọc — dữ liệu xử lý, mục đích, bên kiểm soát, quyền của họ
   (Luật 91/2025 Điều 9). Nội dung mới là **phiên bản** mới (`POST /purposes/{id}/notices`); phiên bản không bao giờ
   sửa.
2. Người dùng tự trả lời: `PUT /me/consents/{purpose_id}` với `granted` và `notice_version` họ đã đọc. Đồng ý phải
   theo phiên bản hiện hành (không thì `409 privacy.notice_outdated`); rút đồng ý luôn được. Im lặng không bao giờ là
   đồng ý: chưa trả lời nghĩa là `false`.
3. Mỗi câu trả lời được thêm vào lịch sử không sửa được (`GET /me/consents/history`): bằng chứng bên kiểm soát phải
   giữ (Nghị định 356/2025 Điều 6). Nhân sự ghi thay câu trả lời bằng giấy hay điện thoại với
   `privacy.consents.record` (`channel`, `evidence`), và xem của mọi người với `privacy.consents.read`.
4. Module khác hỏi trước khi xử lý:

   ```rust
   let consents = context.require::<dyn autoxide_privacy::api::Consents>()?;
   if consents.has_consent(&tenant, user_id, "marketing.email").await? { /* gửi */ }
   ```

   Module xử lý liên tục (danh sách gửi thư, xuất định kỳ) nghe event `privacy.consent_recorded` và dừng khi
   `autoxide_privacy::api::withdrawal(&event)` trả về người và mục đích.

## Yêu cầu của chủ thể dữ liệu

Người dùng gửi yêu cầu bằng `POST /me/requests` (`access`, `provide`, `rectify`, `delete`, `restrict`, `object`,
`withdraw_consent`, `protect`); nhân sự ghi yêu cầu nhận qua kênh khác bằng `POST /requests` (`received_at` có thể
ở quá khứ). Mỗi yêu cầu có hai hạn lấy từ bảng thời hạn (Nghị định 356/2025 Điều 5):

| Loại | Phản hồi đầu tiên | Thực hiện | Cần bên xử lý / bên thứ ba | Gia hạn một lần, tối đa |
| --- | --- | --- | --- | --- |
| `withdraw_consent`, `restrict`, `object` | 2 ngày làm việc | 15 ngày | 20 ngày | 15 ngày |
| `access`, `rectify`, `provide` | 2 ngày làm việc | 10 ngày | 15 ngày (`rectify`), 10 ngày (`access`, `provide`) | 10 ngày |
| `delete` | 2 ngày làm việc | 20 ngày | 30 ngày | 20 ngày |
| `protect` | 2 ngày làm việc | 15 ngày | 15 ngày | 15 ngày |

Ngày làm việc bỏ thứ Bảy, Chủ nhật (giờ Việt Nam); máy chủ không biết ngày lễ, nên hạn tính ra chỉ có thể sớm hơn
hạn thật. Nhân sự có `privacy.requests.manage`:

- ghi đã phản hồi lần đầu, người xử lý, hay cần bên thứ ba (`PATCH /requests/{id}`);
- gia hạn một lần kèm lý do, trước khi hết hạn (`POST /requests/{id}/extend`);
- trả lời `access` / `provide` bằng đúng bản xuất người dùng tự lấy ở `GET /api/v1/auth/me/export`
  (`POST /requests/{id}/export`, permission `privacy.requests.export`, có ghi audit log; AI agent gọi thì chờ
  người duyệt);
- đóng là `completed` hay `rejected` (`POST /requests/{id}/close`). Đóng `completed` một yêu cầu `withdraw_consent`
  có mục đích thì ghi luôn việc rút đồng ý vào lịch sử.

Yêu cầu `delete` được thực hiện bằng cách xoá tài khoản theo đường thường (`DELETE /api/v1/auth/users/{id}`, hay
người dùng tự `DELETE /api/v1/auth/me`): event `auth.user_deleted` đóng các yêu cầu còn mở của người đó (`delete` là
`completed`, còn lại `cancelled`), xoá nội dung tự do và bỏ trạng thái đồng ý hiện tại. Lịch sử đồng ý giữ lại, chỉ còn ID của người đó.

## Sổ sự cố lộ lọt

Nhân sự có `privacy.breaches.manage` ghi một sự cố (`POST /breaches`) với nội dung thông báo cho cơ quan chức năng
phải có (Nghị định 356/2025 Điều 28): mô tả, loại dữ liệu, số lượng bị ảnh hưởng, hậu quả có thể xảy ra, biện pháp,
liên lạc. Máy chủ đặt:

- `authority_due_at`: 72 giờ sau khi phát hiện, để báo cơ quan chuyên trách bảo vệ dữ liệu cá nhân (Luật 91/2025
  Điều 23);
- `subjects_due_at`: khi có dữ liệu vị trí hay sinh trắc học (`special_data`), 72 giờ để báo người bị ảnh hưởng
  (Nghị định 356/2025 Điều 29).

Ghi mỗi lần báo bằng `POST /breaches/{id}/notifications` (`authority` kèm số tiếp nhận, hay `subjects` với
`individual` / `public`); lần báo không được ghi lùi trước lúc phát hiện, không ghi đè được. Sự cố chỉ đóng được
khi đã ghi đủ các lần báo bắt buộc. Hồ sơ sự cố được giữ cả khi khách
bị xoá (Điều 29 đòi giữ 5 năm sau khi khắc phục xong).

## Tách và gộp khách

Khi một nhánh tách thành khách riêng, mọi hồ sơ `privacy` ở lại khách nguồn: khách mới là bên kiểm soát khác, tự
khai mục đích và tự xin đồng ý lại. Khi một khách gộp vào khách khác, mục đích, thông báo, lịch sử đồng ý, yêu cầu
và sự cố của nó chuyển sang khách nhận (hạn còn mở vẫn được nhắc); trạng thái đồng ý hiện tại thì không — đồng ý cho
bên kiểm soát này không phải đồng ý cho bên kia. Mục đích nhập về có `inherited: true` và không nhận đồng ý mới cho
tới khi khách nhận đăng phiên bản thông báo của chính mình. Hai khách cùng khai một `key` mục đích thì kế hoạch gộp
báo trùng: ở khách sắp bị gộp, tắt mục đích rồi đổi khoá bằng `PATCH /purposes/{id}` trước.

## Nhắc hạn

Job `privacy.remind` chạy mỗi giờ, ghi event `privacy.request_deadline` và `privacy.breach_deadline` trước hạn (48
giờ với yêu cầu, 24 giờ với sự cố) và khi quá hạn (`overdue: true`). Audit log, webhook và mọi bên nghe event đều
nhận.

## Permission

Mọi permission của nhân sự áp cho cả khách và phải cấp ở nút gốc; grant ở một nhánh bị từ chối với
`org_out_of_scope`. Đọc mục đích, tự trả lời và gửi yêu cầu của chính mình chỉ cần đăng nhập.

| Permission | Cho phép |
| --- | --- |
| `privacy.purposes.manage` | Khai mục đích, đăng thông báo |
| `privacy.consents.read` | Xem đồng ý và lịch sử của mọi người |
| `privacy.consents.record` | Ghi thay đồng ý nhận qua kênh khác |
| `privacy.requests.read` | Xem mọi yêu cầu |
| `privacy.requests.manage` | Ghi, xử lý, gia hạn, đóng yêu cầu |
| `privacy.requests.export` | Xuất toàn bộ dữ liệu của chủ thể một yêu cầu `access` / `provide` (nhạy cảm: đòi xác nhận lại khi khách bật) |
| `privacy.breaches.read` | Xem sổ sự cố |
| `privacy.breaches.manage` | Ghi và cập nhật sự cố, các lần báo |

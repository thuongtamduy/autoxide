# Thông báo

[English](NOTIFICATIONS.md)

Module `notifications` gửi thông báo **bảo mật và giao dịch** tới người dùng qua **email, SMS, web
push, đẩy tới ứng dụng di động và hộp thư trong ứng dụng**. Module khác khai loại thông báo mình gửi; người
dùng chọn loại nào mình nhận. Nhân sự nền tảng gửi được thông báo tới quản trị viên của mọi khách. Module
không gửi tin quảng cáo: không có nhóm quảng cáo, không có sổ đồng ý, không có link huỷ nhận. Module của bạn
mà gửi quảng cáo thì cần sổ đồng ý riêng và phải theo luật về tin quảng cáo (ở Việt Nam: Nghị định
91/2020/NĐ-CP).

## Loại và nhóm

Mỗi thông báo thuộc một **loại** do module khai, vd `notifications.platform_notice` hay, trong module của bạn, `notes.note_shared`. Một loại có:

| Trường | Nghĩa |
|---|---|
| nhóm | `security` (đăng nhập, mật khẩu: luôn gửi, không tắt được) hay `transactional` (do việc người dùng làm: bật trừ khi họ tắt) |
| kênh | nơi có thể gửi: `email`, `sms`, `web_push`, `in_app`, `mobile_push` |
| câu mặc định | tiêu đề, nội dung và bản ngắn (SMS, đẩy) bằng tiếng Anh, có chỗ điền `{tên}`; bản dịch tiếng Việt nằm ở `locales/vi.json` của module khai |

`GET /api/v1/notifications/kinds` liệt kê mọi loại (người đã đăng nhập), để giao diện dựng trang tuỳ chọn.

## Một thông báo được gửi thế nào

1. Module gọi `Notifier::notify` (từ handler event hay job, không bao giờ trong transaction ghi của
   mình) với loại, người nhận (một người dùng, một email, một số điện thoại, hay mọi quản trị viên của
   khách), giá trị điền vào câu, link (tuỳ chọn) và `dedupe_key` **bắt buộc**.
2. Module chọn kênh: các kênh của loại, bỏ kênh người dùng đã tắt (tin bảo mật bỏ qua tuỳ chọn), bỏ
   kênh không có địa chỉ (email của tài khoản, số điện thoại, đăng ký đẩy), bỏ kênh máy chủ đã tắt (không có bên
   gửi, xem dưới). Mỗi người nhận tối đa `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` (20) tin giao dịch mỗi giờ.
3. Mỗi kênh một tin trong nhật ký gửi kèm một job gửi, trong một transaction. Cùng `dedupe_key` lần nữa
   trả lại các tin đã có, không gửi thêm — gọi lại an toàn.
4. Job gửi đọc lại tin, dựng câu (câu của khách, không
   có thì bản dịch, không có nữa thì tiếng Anh) và đưa cho bên gửi. Lỗi tạm thời được thử lại (giãn dần, tối
   đa 10 lần chạy); lỗi vĩnh viễn, và lỗi tạm thời ở lần chạy cuối, đánh dấu tin `failed` kèm `error_code`.
   `POST /messages/{id}/retry` gửi lại một tin lỗi (vd sau khi sửa tài khoản nhà cung cấp).
5. **Giờ yên lặng** và **gom email** của người nhận (xem dưới) có thể giữ tin giao dịch lại: SMS hay tin đẩy
   chờ tới hết giờ yên lặng (`deliver_after` trong nhật ký gửi); email ở trạng thái `batched` tới mail tổng hợp
   kế tiếp. Tin bảo mật không bao giờ bị giữ.

Kênh bị bỏ qua có trong kết quả (`skipped`) và trong nhật ký gửi, kèm lý do: `preference_off`,
`no_address`, `channel_disabled`, `throttled`.

## Kênh và bên gửi

| Kênh | Bên gửi (trait của kernel) | Địa chỉ |
|---|---|---|
| `email` | `Mailer` (module `mail`) | email của tài khoản, hay email được nêu |
| `sms` | `SmsSender` | số điện thoại được nêu |
| `web_push` | `WebPushSender` | các trình duyệt người dùng đã đăng ký (`POST /me/push-subscriptions`) |
| `mobile_push` | `MobilePushSender` | các thiết bị người dùng đã đăng ký (`POST /me/device-tokens`) |
| `in_app` | có sẵn | hộp thư của người dùng (`GET /me/inbox`) |

Bên gửi SMS, web push và đẩy di động là module của bạn cài trait của kernel và cần khoá của nhà cung
cấp; core không kèm bên nào (test dùng bản giả). Email cần một `Mailer`, do module `mail` cung cấp. **Kênh
không có bên gửi trên máy chủ thì tắt:** không module nào cung cấp trait của kênh (`Mailer`, `SmsSender`,
`WebPushSender`, `MobilePushSender`), nên tin của kênh được ghi `skipped` với lý do `channel_disabled` và có
trong `skipped` của kết quả. Đây không phải lỗi và không bao giờ được thử lại; các kênh khác của thông báo
vẫn gửi như thường. Secret của đẩy
(khoá `auth` của trình duyệt, token thiết bị) được lưu đã mã hoá. Dịch vụ đẩy báo đăng ký hay token đã
mất thì nó bị xoá.

Đẩy di động: ứng dụng đăng ký token FCM / APNs bằng `POST /me/device-tokens`
(`{"platform": "android", "token": "…", "app_id": "com.example.shop"}`; đăng ký lại cùng token thì cập
nhật), xem các thiết bị của người dùng bằng `GET /me/device-tokens` (không bao giờ trả token) và gỡ một
thiết bị bằng `DELETE /me/device-tokens/{id}`. Đẩy di động theo cùng luật như web push: tuỳ chọn nhận theo
loại. Token nhà cung cấp báo đã mất hay từ chối bị xoá ngay; token
lỗi 10 lần liên tiếp cũng bị xoá. Module nhà cung cấp cài trait `MobilePushSender` của kernel; bộ nối
Firebase Cloud Messaging và Apple Push Notification service cần khoá của nhà cung cấp, không có trong core.

## Cho người dùng: hộp thư và tuỳ chọn

- `GET /me/inbox` (một trang, mới nhất trước), `GET /me/inbox/unread-count`, `POST /me/inbox/{id}/read`,
  `POST /me/inbox/read-all`. Bộ lọc: `state` (mặc định `inbox`: chưa xong; `done`, `saved`, `all`),
  `unread=true`, `kind`, `category`, `reason`.
- Mỗi thông báo nói **vì sao** bạn nhận (`reason`): `security`, `activity` (việc bạn làm hay yêu cầu),
  `assigned`, `mentioned`, `subscribed` (thứ bạn đã đăng ký theo dõi), `role` (gửi mọi quản trị viên) hay
  `manual` (gửi tay). Module nêu bằng `Notification::reason`; không nêu thì suy từ nhóm và người nhận.
- `PATCH /me/inbox/{id}` với `{"done": true}` đánh dấu xong (kèm đã đọc): tin rời hộp thư chính và số chưa
  đọc, bị xoá sau 90 ngày. `{"saved": true}` giữ tin tới khi bỏ lưu, vượt mọi hạn lưu. `{"done": false}` đưa
  tin trở lại. `{"read": false}` đánh dấu lại là chưa đọc, `{"read": true}` là đã đọc.
- **Thời gian thực**: ứng dụng giữ hộp thư và số chưa đọc luôn mới mà không cần hỏi vòng, bằng cách mở luồng event
  ([`guides/realtime-events.vi.md`](guides/realtime-events.vi.md)) với `names=notifications.*`.
  `notifications.inbox_received` tới khi một thông báo vào hộp thư của bạn (`id`, `kind`, `category`, `reason`:
  đọc tiêu đề và nội dung bằng `GET /me/inbox`); `notifications.inbox_updated` khi bạn đánh dấu một tin đã đọc,
  chưa đọc, xong hay lưu (`id`, `read`, `done`, `saved`), từ bất kỳ thiết bị nào; `notifications.inbox_all_read` sau
  `POST /me/inbox/read-all` (`changed`). Các event này chỉ tới bạn, không cần permission, không vào audit và không
  đi webhook. Mất kết nối rồi nối lại bằng `Last-Event-ID` thì nhận lại tin lỡ trong 7 ngày gần nhất; quá đó thì
  nhận `event: reset` và tải lại hộp thư. Gọi lại với cùng trạng thái thì không gửi gì.
- Mỗi loại thông báo đi kênh nào là phần tuỳ chọn bên dưới.
- `GET /me/preferences` liệt kê mọi loại với từng kênh bật hay tắt; `PUT /me/preferences` nhận
  `{"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]}`. Đích là
  `kind:<khoá>` hay `category:<nhóm>`; cài theo loại thắng cài theo nhóm. Tắt thông báo bảo mật trả
  `notifications.preference_locked`.
- `GET /public/web-push-key` cho khoá dùng với `PushManager.subscribe`.

### Giờ yên lặng và gom email

`GET /me/delivery-settings` và `PUT /me/delivery-settings` (ai đăng nhập cũng được, cho chính mình):

```json
{"quiet_start": "22:00", "quiet_end": "07:00", "time_zone": "Asia/Ho_Chi_Minh", "digest": "daily"}
```

- **Giờ yên lặng** (`quiet_start`, `quiet_end`, dạng `HH:MM`; giờ kết thúc sớm hơn giờ bắt đầu nghĩa là qua nửa
  đêm): SMS, web push và tin đẩy di động loại giao dịch gửi trong khung này chờ tới khi hết. Email và hộp thư
  không làm phiền nên không bị giữ.
- **Gom email** (`off`, `hourly`, `daily`): email giao dịch được giữ lại rồi gửi thành một mail tổng hợp loại
  `notifications.digest`: đầu giờ kế tiếp, hay 08:00 mỗi ngày. Hộp thư vẫn nhận từng tin ngay. Khách tự soạn được
  mẫu cho mail tổng hợp (biến `count`, `items`); tắt email của `notifications.digest` trong tuỳ chọn thì các email
  đang giữ bị bỏ (`preference_off`).
- `time_zone` (IANA) là múi giờ của các giờ trên; không nêu thì theo múi giờ của tài khoản, không có nữa thì UTC.
- `PUT` thay mọi trường (trường không gửi trở về mặc định). Tin bảo mật không bao giờ bị giữ.

## Cho quản trị viên

| Endpoint | Permission |
|---|---|
| `POST /messages` — gửi thông báo | `notifications.send` |
| `GET /messages`, `GET /messages/{id}` — nhật ký gửi | `notifications.messages.read` |
| `POST /messages/{id}/retry` — gửi lại một tin `failed` | `notifications.send` |
| `POST /platform-notices` — thông báo tới quản trị viên mọi khách (nhân sự nền tảng) | `notifications.platform_notices.send` |

Thông báo của nền tảng chạy nền, mỗi lượt 50 khách, tới hộp thư và email của mọi quản trị viên còn hoạt
động; chạy lại không bao giờ gửi trùng. `category` là `transactional` (quản trị viên tắt được) hay
`security`.

Tool MCP: `notifications.list_kinds`, `notifications.send_notification`, `notifications.list_messages`,
`notifications.retry_message`, `notifications.list_my_inbox`, `notifications.mark_inbox_read`,
`notifications.update_inbox_item`, `notifications.get_my_delivery_settings`,
`notifications.set_my_delivery_settings`, `notifications.list_my_devices`,
`notifications.get_template_schema`,
`notifications.preview_template`, `notifications.update_template_draft`.

## Thông báo dựng sẵn

Module nghe event của các module chính thức khác và tự gửi những tin sau, chỉ trong khách của event. Event giao lại
không bao giờ sinh tin thứ hai.

| Event | Loại | Ai nhận | Kênh |
|---|---|---|---|
| `kernel.job_finished` | `notifications.job_finished` | người yêu cầu job | trong ứng dụng |
| `auth.emergency_sign_in` | `notifications.emergency_sign_in` | mọi admin của khách | trong ứng dụng, email |
| `auth.password_changed` | `notifications.password_changed` | chủ tài khoản (bỏ qua khi tài khoản đã xoá) | email |
| `auth.support_access_requested` | `notifications.support_access_requested` | mọi admin của khách (một lần mỗi yêu cầu) | trong ứng dụng, email |
| `privacy.request_deadline` | `notifications.privacy_request_due_soon` / `_overdue` | mọi admin của khách | trong ứng dụng, email |
| `privacy.breach_deadline` | `notifications.privacy_breach_due_soon` / `_overdue` | mọi admin của khách | trong ứng dụng, email |

Trừ `job_finished`, mọi loại trên thuộc nhóm `security`: không tắt được, không bị giới hạn số tin mỗi giờ, không bị
giờ yên lặng giữ lại, để không lỡ hạn luật định hay yêu cầu truy cập. Mail đổi mật khẩu không mang token hay mật khẩu.
"Mọi admin" là người dùng đang hoạt động giữ role `admin` (mọi permission), nên có cả `privacy.*` và
`auth.support_access.approve`; người chỉ giữ các permission đó mà không là admin chưa nhận được.

Các loại trên, `notifications.digest` và `notifications.platform_security_notice` chỉ máy chủ gửi: `POST /messages` và
tool MCP từ chối (422, lỗi `automatic` ở `kind`), để người được gửi thông báo không giả được mail "mật khẩu của bạn vừa
đổi" kèm link của họ.

## Mẫu do khách tự soạn

Khách tự soạn mẫu cho từng loại, kênh và ngôn ngữ, theo cú pháp của bộ dựng mẫu dùng chung: `{{ code }}`,
`{% if link %}…{% endif %}`, `{% for line in lines %}…{% endfor %}`, bộ lọc `money`, `number`, `date`. Mẫu là
dữ liệu không tin cậy: không đọc file, không gọi mạng, giới hạn độ dài, số bước chạy và kết quả
(`template.limit_exceeded`), và mọi giá trị chèn vào HTML đều được thoát.

| Endpoint (dưới `/templates/{kind}/{channel}/{locale}`) | Permission |
|---|---|
| `GET /kinds/{kind}/schema` — biến mẫu được dùng (đánh dấu biến bắt buộc) và dữ liệu mẫu | đăng nhập |
| `GET` / `PUT` / `DELETE …/draft` — bản nháp; lưu thì kiểm cú pháp, biến lạ và biến bắt buộc, báo mọi lỗi một lần kèm dòng và cột | xem: `notifications.templates.read`; ghi: `notifications.templates.manage` |
| `POST …/publish` — bản nháp thành phiên bản mới (không đổi được nữa) và được dùng từ tin kế tiếp | `notifications.templates.manage` |
| `GET …/versions` — 20 phiên bản gần nhất, `live` đánh dấu bản đang dùng; `POST …/rollback {"version": 1}` dùng lại bản cũ; `DELETE …/published` thôi dùng mẫu | xem / `notifications.templates.manage` |
| `POST …/preview {"source": "draft", "data": {…}}` — dựng bằng dữ liệu mẫu hay giá trị của bạn (chỉ biến của loại); không gửi gì | `notifications.templates.read` |
| `POST …/test-send` — chỉ gửi tới chính bạn: email đã xác minh (`email`) hay hộp thư của bạn (`in_app`); 10 lần mỗi giờ | `notifications.templates.manage` |
| `GET` / `PUT /branding` — tên, logo (https), màu, chân thư của mail HTML | xem / `notifications.branding.manage` |

Trường: `subject` (chủ đề email, tiêu đề đẩy và hộp thư), `body_text` (chữ thuần: phần chữ của email, hộp
thư), `body_html` (chỉ email; bỏ trống → sinh từ `body_text`), `short` (SMS, đẩy).

Mọi email có phần HTML trong khung MJML có thương hiệu (dựng bằng `mrml`, chạy đúng trên Outlook, Gmail và
điện thoại) và phần chữ thuần. Chân thư là chân thư của thương hiệu. Câu chữ dùng khi gửi: mẫu đã xuất bản đang dùng, không có thì câu mặc định theo ngôn ngữ của người nhận. Mẫu đã xuất bản không dựng được với dữ liệu thật
thì dùng câu mặc định; tin vẫn gửi và ghi `error_code = template_fallback`.

Module khai biến của loại bằng `.variables(&[Variable::required("link", "…")])` và dữ liệu mẫu bằng
`.sample(r#"{"link": "https://…"}"#)`; không khai thì được dùng chỗ điền `{tên}` của câu mặc định và
`link`.

## Khai một loại trong module

Module của bạn khởi động sau `notifications` (module chính thức khởi động trước), nên lấy được `dyn Notifier`:

```rust
use autoxide_notifications::api::{Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient};

const SHARED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    NotificationTemplate::new(
        "notes.note_shared",
        "A note was shared with you",
        "{name} shared the note {title} with you.",
        "Note {title} shared",
    ),
);

// Trong Module::start:
let notifier = context.require::<dyn Notifier>().ok();
if let Some(notifier) = &notifier {
    notifier.declare(SHARED)?;
}

// Trong handler event hay job:
let notification = Notification::new(SHARED.key(), Recipient::User(user_id), json!({"name": name, "title": title}), event.id.to_string())
    .link(format!("/notes/{id}"));
// Tuỳ chọn: vì sao người nhận nhận tin (mặc định suy từ nhóm và người nhận).
// let notification = notification.reason(Reason::Assigned);
notifier.notify(tenant_id, notification).await?;
```

Thêm `notes.note_shared.title`, `.body` và `.short` vào `locales/vi.json` của module (`cargo xtask
check` đòi đủ).

## Cấu hình

| Biến | Mặc định | Nghĩa |
|---|---|---|
| `AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS` | 90 | số ngày giữ địa chỉ và giá trị của tin trong nhật ký gửi |
| `AUTOXIDE_NOTIFICATIONS_INBOX_RETENTION_DAYS` | 180 | số ngày một thông báo nằm trong hộp thư |
| `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` | 20 | số tin giao dịch mỗi người nhận mỗi giờ |

Một job hằng ngày (`notifications.purge`) áp các hạn lưu này và xoá tin đã đánh dấu xong quá 90 ngày; tin đã
lưu được giữ. Hộp thư, tuỳ chọn, cài đặt giờ yên lặng / gom email, thiết bị và nhật ký gửi của
một người nằm trong bản xuất dữ liệu cá nhân của họ; tài khoản bị xoá thì chúng bị xoá (nhật ký gửi giữ dòng nhưng
bỏ địa chỉ và giá trị).

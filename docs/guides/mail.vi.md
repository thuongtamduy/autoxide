# Mail: gửi, thư bị dội, danh sách chặn và thư thử

Tiếng Anh: [`mail.md`](mail.md). Ví dụ dùng `curl` với biến `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`). Chúng chạy như test với mỗi bản build, nên khớp máy chủ của phiên bản này.

Mọi module gửi mail qua module `mail`: thư vào hàng đợi, được gửi nền và thử lại khi lỗi tạm thời. Có `AUTOXIDE_MAIL_SMTP_URL` thì thư đi qua máy chủ SMTP đó (`AUTOXIDE_MAIL_FROM` là người gửi); không có thì thư được ghi thành file `.eml` vào `AUTOXIDE_MAIL_FILE_DIR` (khi phát triển). Một khách có thể dùng máy chủ SMTP và người gửi riêng: cài đặt khách `mail.connection.smtp.url` và `mail.connection.smtp.from`.

Hướng dẫn này gồm:

| Việc | Endpoint | Permission |
|---|---|---|
| Gửi thư thử | `POST /api/v1/mail/test` | `mail.test` |
| Xem địa chỉ bị dội, bị chặn | `GET /api/v1/mail/bounces`, `GET /api/v1/mail/bounces/stats` | `mail.bounces.read` |
| Chặn tay một địa chỉ | `POST /api/v1/mail/bounces/suppress` | `mail.bounces.manage` |
| Gỡ một địa chỉ khỏi danh sách chặn | `POST /api/v1/mail/bounces/{id}/release` | `mail.bounces.manage` |
| Xoá dữ liệu đang giữ về một địa chỉ | `DELETE /api/v1/mail/bounces/{id}` | `mail.bounces.manage` |
| Báo dội / khiếu nại từ nhà cung cấp | `POST /api/v1/mail/feedback` | `mail.feedback.write` |

Các việc này cũng là tool MCP cho AI agent (`mail.send_test_mail`, `mail.list_mail_bounces`, `mail.suppress_mail_address`…, xem [mcp.vi.md](mcp.vi.md)).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Kiểm thư có tới nơi

`POST /api/v1/kernel/settings/{name}/test` chỉ mở kết nối SMTP. Thư thử kiểm cả đường đi: hàng đợi, máy chủ SMTP của khách (hay của máy chủ), và hộp thư người nhận. Tiêu đề và nội dung cố định (theo ngôn ngữ của `Accept-Language`), nên endpoint này không dùng để gửi thư của bạn được. Tối đa 10 thư thử mỗi giờ cho mỗi khách (`429`, mã `mail.test_throttled`, kèm `Retry-After`).

<!-- example: test-mail -->
```bash
curl -sS "$API/api/v1/mail/test" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"to":"ops@example.com"}'
# expect: 202
```

Thư không tới: trạng thái kết nối trong cài đặt khách cho thấy lỗi SMTP cuối, job `mail.send` (`GET /api/v1/kernel/jobs`) cho thấy các lần thử lại, và địa chỉ đang bị chặn thì thư bị bỏ (xem dưới).

## Hạn mức gửi theo khách

Mỗi khách gửi tối đa `AUTOXIDE_MAIL_TENANT_PER_MINUTE` thư mỗi phút (mặc định 60) và `AUTOXIDE_MAIL_TENANT_PER_HOUR` thư mỗi giờ (mặc định 1000); `0` tắt hạn mức đó. Thư vượt mức không bị bỏ và không tính là một lần thử thất bại: thư chờ trong hàng đợi và đi khi phút hay giờ đã hết lượt qua đi. Nhiều máy chủ gửi cùng lúc dùng chung một bộ đếm, lưu trong database của khách, nên cộng lại không bao giờ gửi quá mức.

- Gói của khách đặt được mức riêng bằng hạn mức `mail.rate_per_minute` và `mail.rate_per_hour` (không giới hạn thì bỏ hạn mức; `0` giữ mọi thư); gói không đặt thì giữ mức của máy chủ.
- Khách tự hạ mức của mình, không nâng được, bằng cấu hình khách `mail.rate.per_minute` và `mail.rate.per_hour` (1 tới 1000000), ví dụ để không vượt hạn mức của máy chủ SMTP riêng:

<!-- example: lower-sending-limit -->
```bash
curl -sS -X PUT "$API/api/v1/kernel/settings/mail.rate.per_minute" -H "Authorization: Bearer $TOKEN" \
  --json '{"value":"20"}'
```

Thư chờ theo thứ tự vào hàng: một đợt lớn (bản tin gửi mọi khách hàng) làm chậm thư xếp sau nó, kể cả thư đặt lại mật khẩu, tới khi đợt đó gửi xong. Đặt hạn mức bằng mức nhà cung cấp SMTP cho phép, hay `0` nếu họ không giới hạn.

Số đo `mail_rate_limited_total` đếm thư bị trả về hàng đợi vì khách đã chạm mức.

## Nhật ký thư

Mỗi thư có một dòng trong nhật ký của khách: người nhận đã che bớt (`a***@example.com`), mẫu thư (phần đầu khoá của bên gửi, như `auth.password_reset`), trạng thái, thời điểm và mã do máy chủ nhận hay nhà cung cấp mail trả. Tiêu đề và nội dung thư không bao giờ được lưu. Trạng thái: `queued`, `waiting` (đang chờ hạn mức gửi ở trên), `sent`, `failed` (mọi lần thử đều lỗi), `bounced` (bị từ chối hẳn, hay nhà cung cấp báo dội), `complained` (người nhận báo spam) và `skipped` (địa chỉ đang bị chặn, ở dưới). Đọc nhật ký cần `mail.messages.read`; tool MCP là `mail.list_mail_messages` và `mail.get_mail_message`.

Lọc theo `status`, theo lúc thư vào hàng (`since`, `until`, RFC 3339) và theo người nhận (`email`): nhật ký giữ mã băm có khoá của từng địa chỉ (HMAC-SHA256, khoá riêng của khách dẫn xuất từ `AUTOXIDE_SECRET_KEY`), nên trả lời được "thư tới người này đã đi chưa" mà không lưu địa chỉ. Dòng bị xoá sau `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` ngày (mặc định 90) kể từ lúc thư vào hàng.

<!-- example: mail-log -->
```bash
curl -sS "$API/api/v1/mail/messages?status=waiting" -H "Authorization: Bearer $TOKEN"
```

## Thư bị dội và danh sách chặn

Một địa chỉ bị **chặn** ở một khách (khách khác không bị ảnh hưởng), thư tới nó không còn được gửi, khi:

- máy chủ nhận từ chối chính địa chỉ đó `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` lần (mặc định 3), mỗi lần cách nhau ít nhất 24 giờ (mã SMTP mở rộng 5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10; hộp thư đầy hay lỗi phía người gửi không bao giờ tính) — `suppressed_reason: "bounces"`;
- nhà cung cấp mail báo người nhận đánh dấu thư là spam — `"complaint"`, chặn ngay;
- quản trị viên chặn tay — `"manual"`, ví dụ khi chủ địa chỉ xin không nhận thư nữa.

Gửi tới địa chỉ đang chặn vẫn trả lời như thường (để form quên mật khẩu không lộ địa chỉ nào bị chặn), nhưng thư bị bỏ và được đếm trên bản ghi (`skipped`, `last_skipped_source`). Mỗi lần chặn mới phát event `mail.address_suppressed` kèm `reason`.

<!-- example: suppress -->
```bash
curl -sS "$API/api/v1/mail/bounces/suppress" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"email":"no-more-mail@example.com"}'
# save: BOUNCE=.data.id
```

Trả lời "vì sao người này không nhận được thư?" bằng cách lọc theo địa chỉ:

<!-- example: find -->
```bash
curl -sS "$API/api/v1/mail/bounces?email=no-more-mail@example.com" -H "Authorization: Bearer $TOKEN"
```

Khi địa chỉ dùng lại được (hộp thư đã tạo, lỗi gõ đã sửa, chủ địa chỉ muốn nhận thư lại), gỡ chặn; số lần tính chặn về 0:

<!-- example: release -->
```bash
curl -sS -X POST "$API/api/v1/mail/bounces/$BOUNCE/release" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)"
```

Chủ dữ liệu yêu cầu xoá dữ liệu về một địa chỉ: `DELETE /api/v1/mail/bounces/{id}`. Bản ghi cũng tự xoá sau `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` (365) ngày kể từ sự việc cuối hay lần bỏ thư cuối, trừ địa chỉ bị chặn vì khiếu nại hay chặn tay: lời từ chối nhận thư đó được giữ tới khi gỡ chặn hay xoá bản ghi.

## Dội và khiếu nại do nhà cung cấp mail báo về

Thư bị dội mà máy chủ SMTP báo ngay lúc gửi thì core tự ghi. Nhiều nhà cung cấp báo dội về sau, còn khiếu nại spam thì chỉ báo, qua webhook riêng của họ. Core không đọc định dạng của hãng nào: một **bộ nối nhà cung cấp** (module của bạn, xem [provider-adapters.vi.md](provider-adapters.vi.md)) nhận webhook của hãng, kiểm chữ ký, rồi báo từng sự việc theo một dạng trung lập:

- trong máy chủ, qua trait `autoxide_mail::api::MailFeedback` (`context.require::<dyn MailFeedback>()`, module của bạn đăng ký sau `mail`);
- từ ngoài (một hàm chuyển tiếp nhỏ), bằng API key có `mail.feedback.write`:

<!-- example: feedback -->
```bash
curl -sS "$API/api/v1/mail/feedback" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"email":"angry@example.com","kind":"complaint"}'
```

`kind` là `hard_bounce` (tính như dội lúc gửi) hay `complaint` (chặn ngay); `code` là mã trạng thái của hãng, giữ để người đọc. Đừng báo dội mềm. Gửi cùng một báo cáo hai lần vẫn an toàn.

## Thư người nhận huỷ đăng ký được

Thư người nhận không thật sự cần (mọi thư trừ thư bảo mật và thư giao dịch) nên mang `List-Unsubscribe` và `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058), điều các nhà cung cấp hộp thư lớn bắt buộc với người gửi số lượng lớn. Module đặt chúng trên `Mail` nó gửi (`Mail::header`); chỉ đặt được `List-Unsubscribe`, `List-Unsubscribe-Post`, `List-Id` và `Auto-Submitted`. Bản thân core chỉ gửi thư bảo mật và thư giao dịch.

# Thử thay đổi trong sandbox

Sandbox là bản thử của khách hàng (tenant) của bạn. Sửa role, mẫu thông báo hay cài đặt ở đó, thử
thông báo và webhook mà không chạm tới người thật hay đối tác thật. Sandbox chỉ có khi máy chủ chạy nhiều khách (`AUTOXIDE_TENANCY_MODE=multi`).

English: [`sandbox.md`](sandbox.md).

## Tạo sandbox

Cần permission `kernel.sandboxes.manage` ở khách của bạn. Mỗi khách giữ một sandbox cùng lúc, trừ khi
gói dịch vụ của khách đặt giới hạn `kernel.sandboxes` cao hơn (gói đến từ module của bạn; core không kèm).

```bash
TENANT=$(curl -sS "$API/api/v1/kernel/tenant" -H "Authorization: Bearer $TOKEN" | jq -r .data.id)
curl -sS "$API/api/v1/kernel/tenants/$TENANT/sandboxes" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(openssl rand -hex 16)" \
  --json '{"name": "Try the new theme", "role_id": null}'
```

Trả `201` với sandbox (`status: "provisioning"`) và `job_id`. Theo dõi job ở
`GET /api/v1/kernel/jobs/{job_id}`; xong thì sandbox thành `active`.

**Được sao:** cài đặt không bí mật, role, mẫu thông báo đang dùng, và những gì module của bạn tự sao.
**Không bao giờ sao:** người dùng, thông báo, file riêng tư, secret và thông tin kết nối đối tác, tên miền,
API key.

## Làm việc bên trong

Người giữ role `role_id` ở khách của bạn (mặc định role `admin`) vào sandbox bằng một header; không có tài
khoản riêng:

```bash
curl -sS "$API/api/v1/kernel/tenant" \
  -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

Gửi header với **mọi** lời gọi, kể cả lời gọi công khai: khi không đăng nhập, chính header chọn khách. Ở
đó dùng slug của sandbox cũng được, như id.

Mọi response của sandbox mang `Autoxide-Sandbox: true` và `X-Robots-Tag: noindex, nofollow`.

Trong sandbox:

- **Đối tác luôn là bộ giả.** Kernel đưa module bộ giả thay cho đối tác thật (SMS, web push, push di động,
  mail): không gì tới cổng SMS hay dịch vụ thông báo đẩy, dù khách của bạn đã cấu hình gì. Các kết quả này
  không bao giờ là căn cứ pháp lý.
- **Mail** chỉ tới email đã xác minh của nhân viên vào được sandbox. Mail tới người khác bị giữ lại,
  không gửi.
- **Webhook** chỉ gửi tới URL bắt đầu bằng một tiền tố trong cài đặt khách `kernel.sandbox.webhook_urls`
  (đặt trong sandbox; mặc định rỗng). Lần giao khác nhận trạng thái `sandboxed`. Thân đã ký của mọi lần giao
  có `"sandbox": true` khi gửi từ sandbox (`false` nếu không), để bên nhận phân biệt dữ liệu thử với dữ liệu
  thật: kiểm chữ ký rồi đọc trường này. Lần giao từ sandbox còn mang header `Autoxide-Sandbox: true`, tiện để
  lọc, nhưng header không nằm trong phần ký — đừng chỉ dựa vào nó.

Mọi thứ bị giữ lại nằm trong hộp thư giả của sandbox, theo kênh (`sms`, `push`, `mail`, `webhook`):

```bash
curl -sS "$API/api/v1/kernel/sandbox/messages?channel=mail" \
  -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

## Gia hạn hay xoá

`POST /api/v1/kernel/sandboxes/{id}/extend` cho thêm `AUTOXIDE_TENANCY_SANDBOX_DAYS` ngày (mặc định 30)
tính từ bây giờ. `DELETE /api/v1/kernel/sandboxes/{id}` xoá ngay sandbox và mọi thứ đã thử trong đó.

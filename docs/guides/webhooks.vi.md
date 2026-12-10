# Gửi event tới hệ thống khác bằng webhook

Tiếng Anh: [`webhooks.md`](webhooks.md). Ví dụ dùng `curl` với `API` là máy chủ của bạn (`export API=https://api.example.com`). Các ví dụ chạy như test với mọi bản dựng, nên khớp với máy chủ của phiên bản này.

Một endpoint webhook là địa chỉ `https://` của một hệ thống khác, nhận các event nó đăng ký dưới dạng request `POST` có chữ ký theo [Standard Webhooks](https://www.standardwebhooks.com). Quản lý endpoint cần permission `webhooks.manage`; tạo endpoint, trỏ nó sang địa chỉ khác và thay secret còn cần vừa đăng nhập lại.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## 1. Chọn event và tạo endpoint

`GET /api/v1/webhooks/events` liệt kê mọi event kèm mô tả và JSON Schema của payload. Đăng ký theo tên, hoặc `*` để nhận mọi event.

<!-- example: event-types -->
```bash
curl -sS "$API/api/v1/webhooks/events?limit=5" -H "Authorization: Bearer $TOKEN"
```

<!-- example: create-endpoint -->
```bash
curl -sS "$API/api/v1/webhooks" -H "Authorization: Bearer $TOKEN" \
  --json '{"url":"https://example.com/hooks/autoxide","description":"CRM sync","events":["auth.user_created"]}'
# expect: 201
# save: ENDPOINT=.data.id
```

Câu trả lời mang `secret` (`whsec_…`) **một lần duy nhất**: lưu nó ở bên nhận. Địa chỉ trong mạng riêng hay mạng cục bộ bị từ chối, trừ khi máy chủ đặt `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`.

Khi bên nhận cần thêm header của họ (token, API key), khai trong `headers`, ví dụ `"headers":{"Authorization":"Bearer …"}`: tối đa 10, gửi kèm mọi request. Header máy chủ tự đặt (`webhook-*`, `content-type`, `user-agent`, `traceparent`, `autoxide-*`…) không thay được. Giá trị được lưu đã mã hoá và không bao giờ hiện lại: câu trả lời và event chỉ nêu `header_names`. `PATCH` có `headers` thay cả bộ (`{}` bỏ hết).

Để dựng bên nhận trước khi có event thật, `GET /api/v1/webhooks/events/{name}/example` trả một thân đúng như endpoint sẽ nhận cho event đó, mọi trường của payload điền theo schema của event.

<!-- example: event-example -->
```bash
curl -sS "$API/api/v1/webhooks/events/webhooks.endpoint_created/example" -H "Authorization: Bearer $TOKEN"
```

## 2. Kiểm từng request

Mỗi request có header `webhook-id`, `webhook-timestamp` và `webhook-signature`. Kiểm chúng bằng một thư viện Standard Webhooks và secret, trước khi tin thân request; từ chối timestamp cũ hơn vài phút. Cùng một event có thể tới hai lần (lần thử lại): `webhook-id` giữ nguyên, chỉ xử lý một lần. Trả bất kỳ mã `2xx` nào trong 10 giây (`AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`); việc chậm làm sau.

```js
import { Webhook } from "standardwebhooks";

const wh = new Webhook(process.env.AUTOXIDE_WEBHOOK_SECRET);
// Throws when no signature matches or the timestamp is too old.
const event = wh.verify(rawBody, {
  "webhook-id": req.headers["webhook-id"],
  "webhook-timestamp": req.headers["webhook-timestamp"],
  "webhook-signature": req.headers["webhook-signature"],
});
```

## 3. Gửi event thử

`POST /api/v1/webhooks/{id}/test` gửi một event loại `webhooks.test` chỉ tới endpoint này, có chữ ký và thử lại như mọi event khác; payload không mang dữ liệu nào. Theo dõi lần gửi nó trả về. Mỗi lần gửi thử được ghi vào audit log (`webhooks.test_sent`); tối đa 10 lần mỗi phút cho các endpoint gửi tới cùng một địa chỉ (`scheme://host:port`), quá thì `429 webhooks.rate_limited` kèm `Retry-After`.

<!-- example: send-test -->
```bash
curl -sS -X POST "$API/api/v1/webhooks/$ENDPOINT/test" -H "Authorization: Bearer $TOKEN"
# expect: 202
# save: DELIVERY=.data.id
```

## 4. Xem đã gửi gì và bên nhận trả gì

`GET /api/v1/webhooks/deliveries/{id}` cho xem một lần gửi kèm đúng thân đã gửi (`payload`), trạng thái, mã HTTP của câu trả lời cuối và 2048 byte đầu của thân câu trả lời (`response_body`). `GET /api/v1/webhooks/deliveries/{id}/attempts` liệt kê từng lần thử gửi nó: lúc nào, mã HTTP, mất bao lâu (`duration_ms`) và vì sao hỏng. `GET /api/v1/webhooks/deliveries?status=failed` liệt kê các lần gửi hỏng của mọi endpoint bạn quản lý. Lần gửi được giữ 30 ngày; lần thử giữ `AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS` ngày (mặc định 30, không lâu hơn lần gửi của nó).

<!-- example: get-delivery -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries/$DELIVERY" -H "Authorization: Bearer $TOKEN"
```

<!-- example: delivery-attempts -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries/$DELIVERY/attempts" -H "Authorization: Bearer $TOKEN"
```

<!-- example: failed-deliveries -->
```bash
curl -sS "$API/api/v1/webhooks/deliveries?status=failed" -H "Authorization: Bearer $TOKEN"
```

## 5. Thử lại, tạm dừng và gửi lại

Lần gửi không nhận được `2xx` được thử lại với khoảng chờ tăng dần, 13 lần trong khoảng hai giờ, rồi thành `failed`. Khi không lần gửi nào tới một endpoint thành công suốt **5 ngày** kể từ một lần hỏng hẳn (khách đổi được bằng cài đặt `webhooks.pause_after_days`, 1 tới 90), lần hỏng hẳn kế tiếp làm máy chủ tắt endpoint: `paused_reason` là `delivery_failing` và event `webhooks.endpoint_paused` được ghi. Khi bên nhận chạy lại, bật endpoint (`PATCH` với `"disabled": false`) rồi gửi những gì nó đã lỡ bằng `POST /api/v1/webhooks/{id}/recover`: lệnh này xếp gửi lại các lần gửi hỏng tạo từ `since`, 100 lần mỗi lời gọi (`more: true` nghĩa là gọi tiếp), tối đa 60 lời gọi mỗi giờ cho các endpoint gửi tới cùng một địa chỉ. Gửi lại một lần gửi bằng `POST /api/v1/webhooks/deliveries/{id}/redeliver`, tối đa 60 lần mỗi phút cho mỗi địa chỉ. Cả hai giữ nguyên thân và `webhook-id` ban đầu.

<!-- example: recover -->
```bash
curl -sS "$API/api/v1/webhooks/$ENDPOINT/recover" -H "Authorization: Bearer $TOKEN" \
  --json '{"since":"2026-12-01T00:00:00Z"}'
# expect: 202
```

## 6. Thay secret mà không mất lần gửi nào

`POST /api/v1/webhooks/{id}/secret` trả secret mới, một lần. Có `keep_previous_hours` (tối đa 72), secret cũ vẫn ký kèm tới lúc đó: `webhook-signature` mang hai chữ ký cách nhau một dấu cách, chữ ký mới trước, và thư viện Standard Webhooks chấp nhận request khi một trong hai khớp. Đổi bên nhận sang secret mới lúc nào trong khoảng đó cũng được. Không có thân (hay `0`) thì secret cũ thôi dùng ngay: làm vậy khi secret bị lộ.

<!-- example: rotate-secret -->
```bash
curl -sS "$API/api/v1/webhooks/$ENDPOINT/secret" -H "Authorization: Bearer $TOKEN" \
  --json '{"keep_previous_hours":24}'
```

## AI agent

Các tool MCP `webhooks.list_endpoints`, `webhooks.list_deliveries`, `webhooks.get_delivery`, `webhooks.list_attempts`, `webhooks.get_event_example`, `webhooks.send_test`, `webhooks.recover_deliveries` và `webhooks.redeliver` gọi cùng service với cùng permission. Tạo endpoint và thay secret chỉ có ở REST, sau khi vừa đăng nhập lại.

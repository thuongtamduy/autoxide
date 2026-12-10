# Gói và hạn mức cho khách

Gói nói một khách được dùng gì: module nào, tính năng nào, và mỗi hạn mức được bao nhiêu (dung lượng, số
nhân sự, số request API mỗi tháng…). Gói là dữ liệu: nhân sự nền tảng tạo gói qua API, gán gói cho khách, và
đặt mức riêng cho khách cần nhiều (hay ít) hơn. Core tự cưỡng chế; không phải cài thêm gì.

Bản tiếng Anh: [`plans.md`](plans.md).

Khi chưa có gói: **không gì bị giới hạn**. Khách chưa gán gói, khi không có gói mặc định, dùng mọi thứ không
giới hạn — y như bản cài chỉ có một khách. Khách nền tảng (của chính người vận hành) không bao giờ bị giới hạn,
nên bạn không tự khoá mình được.

Bạn cần tài khoản của khách nền tảng có `kernel.plans.manage` (tạo, sửa, gán) hay `kernel.plans.read` (xem);
role `admin` có cả hai.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Xem có những hạn mức nào

Mỗi module khai hạn mức của mình (`files.storage_bytes`, `auth.members`, `kernel.api_requests`…) kèm mô tả,
loại (`count` đếm bản ghi, `amount` lượng đang dùng theo một đơn vị, `metered` theo tháng) và module. Danh mục
module liệt kê chúng:

<!-- example: list-limits -->
```bash
curl -sS "$API/api/v1/kernel/modules" -H "Authorization: Bearer $TOKEN"
```

## Tạo gói

`modules` và `features` mặc định là `["*"]` (mọi thứ, kể cả thứ module thêm sau này). `limits` đặt mức cho
từng khoá; `null` là không giới hạn. **Hạn mức gói không nêu thì không giới hạn khách** (hạn mức có mặc định
của máy chủ, như `kernel.sandboxes` = 1 hay `kernel.api_rate_per_minute`, giữ mặc định đó).

<!-- example: create-plan -->
```bash
curl -sS "$API/api/v1/kernel/plans" -H "Authorization: Bearer $TOKEN" \
  --json '{"code":"starter","name":"Starter","limits":{"files.storage_bytes":1073741824,"auth.members":5,"kernel.api_requests":100000}}'
# expect: 201
```

Khoá lạ, mức âm hay module lạ bị từ chối `422`, liệt kê mọi lỗi một lần.

<!-- example: list-plans -->
```bash
curl -sS "$API/api/v1/kernel/plans" -H "Authorization: Bearer $TOKEN"
```

Sửa gói bằng `PATCH /api/v1/kernel/plans/{id hay mã}`; gửi `ETag` đã đọc trong `If-Match`. `limits` thay
toàn bộ các mức, nên gửi đủ cả bảng:

<!-- example: read-plan -->
```bash
curl -sS "$API/api/v1/kernel/plans/starter" -H "Authorization: Bearer $TOKEN"
# save: ETAG=header:etag
```

<!-- example: change-plan -->
```bash
curl -sS -X PATCH "$API/api/v1/kernel/plans/starter" -H "Authorization: Bearer $TOKEN" \
  -H "If-Match: $ETAG" \
  --json '{"limits":{"files.storage_bytes":2147483648,"auth.members":10,"kernel.api_requests":100000}}'
```

`"is_default": true` biến gói thành gói của mọi khách chưa gán gói (gói mặc định trước đó thôi là mặc định).
Xoá gói bằng `DELETE /api/v1/kernel/plans/{id hay mã}`; bị từ chối (`409 plan_in_use`) khi còn khách dùng.

## Gán gói cho khách

Việc này cần nhiều khách (`AUTOXIDE_TENANCY_MODE=multi`). `limits` là mức riêng của khách: thay mức của gói
cho các khoá được nêu.

```bash
curl -sS -X PUT "$API/api/v1/kernel/tenants/acme/plan" -H "Authorization: Bearer $TOKEN" \
  --json '{"plan":"starter","limits":{"auth.members":50}}'
```

Trả lời là gói của khách và mọi hạn mức kèm mức (`max`) và lượng đã dùng (`used`). Thứ khách đã có được đếm
ngay (file đã lưu, nhân sự đã có): khách vượt mức mới vẫn giữ dữ liệu nhưng không thêm được tới khi xuống dưới
mức. `GET /api/v1/kernel/tenants/acme/plan` cho cùng nội dung; `DELETE` bỏ gói của khách (khách nhận gói mặc
định, hay không giới hạn). Khách nền tảng không gán gói được (`409 plan_platform_tenant`).

## Khách thấy gì

Ai có `kernel.usage.read` trong một khách đọc được gói và mức dùng của khách mình:

<!-- example: my-plan -->
```bash
curl -sS "$API/api/v1/kernel/plan" -H "Authorization: Bearer $TOKEN"
```

Khi một hạn mức đã dùng hết, API trả:

- `403 limit_exceeded` với hạn mức `count` hay `amount` (kèm `limit`, `used`, `max`): giải phóng bớt, hay
  chuyển gói lớn hơn;
- `429 quota_exhausted` kèm `Retry-After` với hạn mức `metered` như `kernel.api_requests` (request đếm trên
  từng máy chủ và cộng dồn mỗi phút, nên khách có thể vượt một chút trước khi bị chặn); tháng mới bắt đầu ngày
  1 (UTC). Mọi module bị chặn, kể cả module nền; endpoint của chính core (`/api/v1/kernel/…`, như gói và menu)
  vẫn trả lời, và đăng nhập không bị tính;
- `403 module_not_enabled` / `feature_not_enabled` khi gói không có module hay tính năng đó (module nền như
  `auth` và `files` luôn bật).

## Thay đổi có hiệu lực khi nào

Thay đổi có hiệu lực ngay trên máy chủ thực hiện nó, trên các máy chủ khác sau tối đa
`AUTOXIDE_TENANCY_CACHE_SECONDS` (thời gian sống của cache khách). Một job nền mỗi 10 phút trả lại chỗ giữ do
request chết giữa chừng bỏ lại và đếm lại lượng dùng theo dữ liệu thật của các module.

Qua MCP, cùng các thao tác là tool `kernel.list_plans`, `kernel.create_plan`, `kernel.update_plan`,
`kernel.delete_plan`, `kernel.set_tenant_plan`, `kernel.get_tenant_plan`, `kernel.remove_tenant_plan` và
`kernel.my_plan`.

## Tính tiền theo cách của bạn

Gói có sẵn không có giá, thanh toán hay gia hạn. Một module tính tiền của bạn (ở repo riêng) có thể công bố
`dyn Entitlements`; khi đó kernel dùng nó thay thế, và API gói ở trên không được phục vụ.

# API key cho chương trình và AI agent

Tiếng Anh: [`api-keys.md`](api-keys.md). Ví dụ dùng `curl` với biến `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`), và SDK TypeScript (`sdk/typescript`). Chúng chạy như test với mỗi bản build, nên khớp máy chủ của phiên bản này.

Chương trình (bản build của website, script, AI agent) dùng **API key** thay cho đăng nhập. Mỗi key chỉ cấp đúng permission nó cần: key không bao giờ làm được nhiều hơn bạn, và request vượt permission trả `403`.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

## Tạo key

Tạo key phải nhập mật khẩu hiện tại, để access token bị đánh cắp không tự tạo được key sống lâu hơn nó. Thay cho mật khẩu có thể gửi `totp_code` (mã của ứng dụng xác thực, khi đã bật đăng nhập hai bước) hoặc passkey (`passkey_ceremony_id` từ `POST /api/v1/auth/login/passkey/options` và `passkey_credential`, câu trả lời của trình duyệt) — đúng một trong ba. Key chỉ hiện **một lần**: cất ngay.

<!-- example: create-key -->
```bash
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Website build","permissions":["content.read"],"current_password":"correct horse battery staple"}'
# expect: 201
# save: KEY=.data.key
# save: KEY_ID=.data.id
```

## Dùng key

Gửi như token: `Authorization: Bearer axk1_…`. Key có dạng `axk1_<ID khách, 32 chữ hex>_<phần ngẫu nhiên>`: key ghi sẵn khách của nó, nên chạy được mà không cần header `Autoxide-Tenant` hay tên miền của khách. Key do bản cũ tạo bắt đầu bằng `axk_` và vẫn dùng được.

<!-- example: use-key -->
```bash
curl -sS "$API/api/v1/content/entries" -H "Authorization: Bearer $KEY"
```

<!-- example: beyond-its-permissions -->
```bash
curl -sS "$API/api/v1/content/entries" -H "Authorization: Bearer $KEY" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"kind":"post","title":"Not allowed"}'
# expect: 403
```

Request bằng API key có giới hạn riêng (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`, mặc định 120). Vượt thì trả `429` `rate_limited` kèm `Retry-After`, thông báo nói "this API key". Giới hạn là đều 120 request mỗi phút, cho phép dồn 30 request một lúc (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST`). Giới hạn theo địa chỉ client (`AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`, 600 mỗi phút, dồn 60) được kiểm trước, nên một địa chỉ gửi nhanh sẽ thấy "your address" thay vì "API key". Key đã thu hồi hay không tồn tại bị từ chối `401` trước khi tính vào giới hạn của key, trừ khi địa chỉ đó đã vượt giới hạn riêng (khi đó là `429`). Xem [lỗi](errors.vi.md).

## Xem và thu hồi

<!-- example: list-keys -->
```bash
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN"
```

<!-- example: revoke-key -->
```bash
curl -sS -X DELETE "$API/api/v1/auth/api-keys/$KEY_ID" -H "Authorization: Bearer $TOKEN"
# expect: 204
```

<!-- example: revoked-key-is-refused -->
```bash
curl -sS "$API/api/v1/content/entries" -H "Authorization: Bearer $KEY"
# expect: 401
```

## Key của mọi người (quản trị viên)

Có permission `auth.api_keys.manage` thì `GET /api/v1/auth/all-api-keys` (lọc `user_id=`) liệt kê key của mọi người dùng kèm tên và email chủ key, không bao giờ có phần bí mật, và `DELETE /api/v1/auth/all-api-keys/{id}` thu hồi key bất kỳ — vd khi key bị lộ hay chủ của nó rời đi. Audit log ghi ai thu hồi.

## Với SDK

```ts
import { createClient } from "@autoxide/sdk";

// A build script. Never write the key in the code: read it from your secret store.
const api = createClient({ baseUrl: "https://api.example.com", token: "axk1_…" /* read it from your secret store */ });

for await (const entry of api.paginate("/api/v1/content/entries", { query: { status: "published" } })) {
  console.log(entry.title);
}
```

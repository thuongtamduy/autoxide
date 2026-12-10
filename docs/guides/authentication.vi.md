# Đăng nhập và giữ phiên đăng nhập

Tiếng Anh: [`authentication.md`](authentication.md). Ví dụ dùng `curl` với biến `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`), và SDK TypeScript (`sdk/typescript`). Chúng chạy như test với mỗi bản build, nên khớp máy chủ của phiên bản này.

## Đăng nhập

Gửi email và mật khẩu. Câu trả lời có **access token** sống ngắn (gửi kèm mọi request) và **refresh token** (để lấy cặp kế tiếp). Tài khoản bật xác thực hai bước thì trả `202` kèm `mfa_token` (cùng `methods`, `expires_in`); hoàn tất bằng `POST /api/v1/auth/login/mfa` với `{"mfa_token": …, "code": …}`, trong đó `code` là mã 6 số của ứng dụng xác thực hoặc một recovery code chưa dùng. `mfa_token` cho thử vài lần trong `expires_in` giây và hết hiệu lực khi một mã được nhận; sau đó nó trả `401 auth.invalid_mfa_token` (đăng nhập lại). Mã sai trả `401 auth.invalid_mfa_code`. Mã đã được nhận một lần thì không dùng lại được trong cửa sổ 30 giây của nó, mã cũ hơn cũng vậy — đăng nhập hai lần liền nhau thì chờ mã kế tiếp.

Trên máy chủ phục vụ nhiều khách, đăng nhập trên tên miền của khách hoặc kèm header `Autoxide-Tenant`. Token nhận được ghi sẵn khách của nó, nên các request sau — bằng access token, `/refresh`, `/logout`, `/login/mfa`, và link trong mail đặt lại mật khẩu hay xác minh email — không cần header hay tên miền nữa. Gửi token kèm header (hay tên miền) của khách khác thì bị từ chối.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

<!-- example: who-am-i -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $TOKEN"
```

## Đăng nhập bằng link

Khi máy chủ bật (`AUTOXIDE_AUTH_LOGIN_LINK=true`), `POST /api/v1/auth/login/link` với `{"email": …}` gửi một link đăng nhập dùng một lần (sống `AUTOXIDE_AUTH_LOGIN_LINK_MINUTES`, mặc định 15 phút). Endpoint luôn trả 202 như nhau dù email có tài khoản hay không. Hoàn tất bằng `POST /api/v1/auth/login/link/confirm` với `token` trong mail; kết quả như `/login` (token, hay `mfa_token` khi bật xác thực hai bước). Gửi `"bind_device": true` để nhận `device_secret` rồi gửi lại nó cùng token: link khi đó chỉ dùng được trên thiết bị này. Mở link trên tài khoản chưa xác minh email chứng minh email là của bạn: email thành đã xác minh, mật khẩu, phiên, passkey, API key, xác thực hai bước đang bật dở và đăng nhập ngoài đặt trước đó bị gỡ (có thể người khác đã đăng ký bằng email của bạn). Tài khoản mà việc này làm mất bước thứ hai thì giữ nguyên: có TOTP thì link vẫn hỏi mã; passkey là bước thứ hai duy nhất của role đòi xác thực hai bước thì link bị từ chối (`auth.login_link_passkey_required`), hãy đăng nhập bằng passkey.

## Nhân sự và người dùng cuối

Một khách có hai loại tài khoản. **Nhân sự** (`"realm": "staff"`, mặc định) làm việc bằng role và permission. **Người dùng cuối** (`"realm": "end_user"`) là những người khách phục vụ qua sản phẩm của bạn: đăng nhập được, không có permission nào, tách khỏi nhân sự dù trùng email. Gửi `"realm": "end_user"` tới `/registrations`, `/login`, `/password-reset` và `/login/link` để làm việc với tài khoản người dùng cuối. Khách cho người dùng cuối tự tạo tài khoản trừ khi tắt cài đặt tổ chức `auth.end_user_registration`; nhân sự có `auth.end_users.read` / `auth.end_users.manage` xem và quản lý họ dưới `/api/v1/auth/end-users`.

## Chống spam ở form công khai

Khi `AUTOXIDE_AUTH_ANTISPAM=true` (mặc định tắt; `antispam` trong `GET /api/v1/kernel/client-config` cho biết), tạo tài khoản, xin mail đặt lại mật khẩu hay link đăng nhập, và nhận lời mời khi chưa đăng nhập cần **token form**. Lúc hiện form, lấy token từ `GET /api/v1/antispam/token?scope=…` (`auth:registration`, `auth:password-reset`, `auth:login-link`, `auth:invitation`) rồi gửi trong trường `form_token` cùng form. Khi máy chủ đặt thêm `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`, token đi kèm `challenge`: giải bằng widget ALTCHA và gửi lời giải trong trường `challenge`. Token thiếu, sai, hết hạn hay của form khác trả 400 (`antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `antispam.challenge_required`, `antispam.challenge_failed`): lấy token mới rồi gửi lại. Mỗi token dùng một lần — gửi lại thì trả lời như lần đầu mà không làm gì (nhận lời mời trả `auth.form_token_used`) — nên mỗi lần gửi lấy token mới, kể cả sau câu trả lời 422 (mật khẩu yếu). Mỗi form còn bị giới hạn theo mạng (khối IPv4 /24 hay IPv6 /64, `AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR`, mặc định 30) và, khi máy chủ đặt, theo email (`AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR`, mặc định tắt) mỗi giờ: vượt thì trả 429 `auth.form_rate_limited` — báo người dùng phải chờ bao lâu (`Retry-After`, tính bằng giây) và giữ nguyên form.

## Làm mới trước khi access token hết hạn

`expires_in` cho biết access token sống bao nhiêu giây. Trước lúc đó một chút, đổi refresh token lấy cặp mới. Mỗi refresh token chỉ dùng được **một lần**: giữ lại cái mới.

<!-- example: refresh -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$REFRESH"'"}'
# save: TOKEN=.data.access_token
# save: NEW_REFRESH=.data.refresh_token
```

Gửi lại refresh token cũ trông như token bị đánh cắp: máy chủ từ chối (`auth.refresh_token_reused`) **và kết thúc cả phiên**, nên refresh token mới nhất cũng thôi dùng được. Đăng nhập lại.

<!-- example: refresh-token-reused -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$REFRESH"'"}'
# expect: 401
```

<!-- example: session-ended -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$NEW_REFRESH"'"}'
# expect: 401
```

## Đăng xuất

Kết thúc một phiên bằng refresh token của nó. Access token của phiên thôi dùng được ngay (mã `auth.session_ended`), không chờ hết hạn; cũng vậy khi bạn kết thúc một phiên trong danh sách bên dưới, đổi mật khẩu, hay quản trị viên đăng xuất hoặc khoá tài khoản của bạn.

<!-- example: sign-in-again -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

<!-- example: sign-out -->
```bash
curl -sS "$API/api/v1/auth/logout" --json '{"refresh_token":"'"$REFRESH"'"}'
# expect: 204
```

<!-- example: signed-out-token -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $TOKEN"
# expect: 401
```

## Các phiên của bạn

`GET /api/v1/auth/me/sessions` liệt kê các thiết bị đang đăng nhập tài khoản: `user_agent`, `sign_in_method` (`password`, `password_and_mfa`, `passkey`, `email_link`, `password_change`) và, khi reverse proxy của máy chủ cho biết (`AUTOXIDE_AUTH_COUNTRY_HEADER`, vd `CF-IPCountry`), quốc gia gần đúng `country`. Địa chỉ IP không bao giờ được lưu. Phiên lạ thì kết thúc bằng `DELETE /api/v1/auth/me/sessions/{id}`.

## Tài khoản của bạn

`PATCH /api/v1/auth/me` đổi tên hiển thị (`name`), ngôn ngữ ưa thích (`locale`: `en` hay `vi`) và múi giờ (`time_zone`, theo IANA, vd `Asia/Ho_Chi_Minh`); `null` bỏ đặt ngôn ngữ hay múi giờ. Mail gửi sau (đặt lại mật khẩu, báo đổi email) dùng ngôn ngữ ưa thích của bạn.

Thay đổi quan trọng — tạo API key, đổi email, bật xác thực hai bước, thêm passkey, xoá tài khoản — cần chứng minh đó là bạn. Gửi `current_password`, hoặc trước đó lấy token xác nhận ngắn hạn bằng `POST /api/v1/auth/me/reauth` (`{"method": "password" | "totp" | "passkey" | "email_link", …}`) rồi gửi nó trong `reauth_token`. Mỗi token dùng một lần, trong `AUTOXIDE_AUTH_REAUTH_MINUTES` (mặc định 10 phút). Tài khoản không có mật khẩu dùng `passkey`, `totp` hay `email_link`.

Một role có thể bắt buộc xác thực hai bước (`requires_mfa`, cả với role `admin` dựng sẵn). Khi tài khoản chưa bật ứng dụng xác thực hay thêm passkey, permission của role đó bị bỏ ra và `GET /api/v1/auth/me` trả `mfa_required: true`; request cần một permission như vậy bị từ chối `403` với code `mfa_enrollment_required` (không phải `permission_denied`), kèm tên permission.

## Với SDK

Đưa client một hàm trả token, để mỗi request đọc token hiện tại:

```ts
import { createClient } from "@autoxide/sdk";

let tokens = { access: "", refresh: "" };
const api = createClient({ baseUrl: "https://api.example.com", token: () => tokens.access });

const signedIn = await api.post("/api/v1/auth/login", {
  body: { email: "admin@example.com", password: "correct horse battery staple" },
});
if ("access_token" in signedIn) {
  tokens = { access: signedIn.access_token, refresh: signedIn.refresh_token };
}

const me = await api.get("/api/v1/auth/me");
console.log(me.email, me.permissions);

const next = await api.post("/api/v1/auth/refresh", { body: { refresh_token: tokens.refresh } });
tokens = { access: next.access_token, refresh: next.refresh_token };
```

Hoặc để client tự refresh: có hàm `refresh`, request gặp `401 auth.token_expired` sẽ chờ một lần refresh — dùng
chung cho mọi request lỗi cùng lúc, vì refresh token chỉ dùng được một lần — rồi được gửi lại.
[Dựng ứng dụng web](web-app.vi.md) có cách làm đầy đủ, gồm cả lưu token và nhiều tab.

```ts
import { createClient } from "@autoxide/sdk";

let tokens = { access: "", refresh: "" };
const signIn = createClient({ baseUrl: "https://api.example.com" });
const api = createClient({
  baseUrl: "https://api.example.com",
  token: () => tokens.access,
  refresh: async () => {
    const next = await signIn.post("/api/v1/auth/refresh", { body: { refresh_token: tokens.refresh } });
    tokens = { access: next.access_token, refresh: next.refresh_token };
  },
});

const me = await api.get("/api/v1/auth/me");
console.log(me.all_permissions || me.permissions.includes("auth.users.manage"));
```

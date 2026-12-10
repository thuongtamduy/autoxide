# Dựng ứng dụng web với Autoxide

Tiếng Anh: [`web-app.md`](web-app.md). Ví dụ dùng `curl` với `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`), và SDK TypeScript (`sdk/typescript`). Chúng chạy như test với mỗi bản build, nên khớp máy chủ của phiên bản này.

Hướng dẫn này cho người làm frontend — trang quản trị, cửa hàng, website — chạy trong trình duyệt, bằng
React, Vue, Svelte hay TypeScript thuần. Autoxide chỉ là API; ứng dụng của bạn là một dự án riêng. Cuối trang
có cả một file `api.ts` để chép vào ứng dụng.

- [1. Cho trình duyệt gọi API (CORS)](#1-cho-trình-duyệt-gọi-api-cors)
- [2. Tạo client](#2-tạo-client)
- [3. Đăng nhập, giữ phiên, đăng xuất](#3-đăng-nhập-giữ-phiên-đăng-xuất)
- [4. Chỉ hiện việc người dùng được làm](#4-chỉ-hiện-việc-người-dùng-được-làm)
- [5. Sửa bản ghi mà không ghi đè người khác (ETag)](#5-sửa-bản-ghi-mà-không-ghi-đè-người-khác-etag)
- [6. Lỗi và gọi lại](#6-lỗi-và-gọi-lại)
- [7. Tải file lên và hiện file](#7-tải-file-lên-và-hiện-file)
- [8. Cập nhật tức thời](#8-cập-nhật-tức-thời)
- [9. Endpoint công khai: ngôn ngữ và website](#9-endpoint-công-khai-ngôn-ngữ-và-website)
- [10. Việc nào gọi endpoint nào](#10-việc-nào-gọi-endpoint-nào)
- [11. Cả file `api.ts`](#11-cả-file-apits)

## 1. Cho trình duyệt gọi API (CORS)

Một trang ở origin khác (`http://localhost:5173` khi phát triển, `https://admin.example.com` về sau) chỉ gọi
được API khi máy chủ liệt kê origin đó trong `AUTOXIDE_HTTP_CORS_ORIGINS` (ngăn cách bằng dấu phẩy; `*` cho mọi
origin, không dùng cho production). Thiếu biến này, trình duyệt chặn câu trả lời và console báo "blocked by CORS
policy". Với bản demo:
```bash
AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173 ./autoxide demo
```

Với Docker, truyền bằng `-e AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173`. Xem thêm ở
[Bắt đầu](../GETTING-STARTED.vi.md#gọi-api-từ-trình-duyệt-cors).

Thông tin đăng nhập gửi trong header `Authorization`, không bao giờ qua cookie, nên không cần cấu hình gì cho
cookie (không cần `credentials: "include"`). JavaScript đọc được các header sau của câu trả lời: `ETag`,
`Location`, `Retry-After`, `X-Request-Id`, `Idempotent-Replayed`, `Content-Disposition`, `Content-Range`,
`Accept-Ranges`, `Link`, `Deprecation`, `Sunset` và `Mcp-Session-Id`.

## 2. Tạo client

Chép `sdk/typescript/src` vào dự án hoặc cài gói của bản phát hành ứng với máy chủ (xem
[README của SDK](../../sdk/typescript/README.vi.md)). Đường dẫn, tham số, thân request và câu trả lời có kiểu
lấy từ hợp đồng API, nên trình soạn thảo tự gợi ý.
```ts
import { createClient } from "@autoxide/sdk";

// Public endpoints need no token.
const api = createClient({ baseUrl: "https://api.example.com", language: "vi" });

const provinces = await api.get("/api/v1/address/provinces", { query: { limit: 10 } });
console.log(provinces.data.map((province) => province.name));
```

`language` chọn ngôn ngữ của thông báo lỗi (`detail`): `en` (mặc định) hoặc `vi`. Câu trả lời `{"data": …}` trả
về phần `data`; danh sách giữ nguyên `data` và `pagination` (xem [Đọc danh sách dài](pagination.vi.md)).

## 3. Đăng nhập, giữ phiên, đăng xuất

`POST /api/v1/auth/login` trả `200` với access token (khoảng 15 phút, `expires_in` giây) và refresh token,
hoặc `202` với `mfa_token` khi tài khoản bật đăng nhập hai bước: hỏi mã 6 số rồi gửi cả hai tới
`POST /api/v1/auth/login/mfa`. Chi tiết: [Đăng nhập](authentication.vi.md).

**Lưu token ở đâu.** API dùng bearer token, không dùng cookie. Giữ access token trong bộ nhớ. Refresh token
phải còn sau khi tải lại trang thì người dùng mới không bị đăng xuất: `localStorage` làm được, nhưng mọi script
chạy trên trang đều đọc được nó, nên đừng nạp script bên thứ ba trên các trang giữ token và đặt Content Security
Policy chặt. `sessionStorage` kết thúc phiên khi đóng tab. Nếu framework có máy chủ riêng (Next.js, Nuxt,
SvelteKit), máy chủ đó có thể giữ refresh token trong cookie `HttpOnly` của chính nó và gọi API thay trình duyệt.

**Refresh khi access token hết hạn.** Access token hết hạn trả `401` với mã `auth.token_expired`. Truyền cho
client một hàm `refresh`: client sẽ gọi nó, rồi gửi lại request một lần với token mới. Refresh token chỉ dùng
được **một lần**. Hai request cùng refresh một lúc bằng cùng một refresh token thì máy chủ coi là token bị dùng
lại, từ chối (`auth.refresh_token_reused`) và **kết thúc cả phiên**. Client chỉ chạy một `refresh` cho các
request lỗi cùng lúc; các tab đang mở dùng chung token đã lưu, nên `api.ts` bên dưới còn giữ một
[Web Lock](https://developer.mozilla.org/docs/Web/API/Web_Locks_API) quanh lần refresh và đọc refresh token đã
lưu ngay bên trong lock, để không tab nào refresh bằng token mà tab khác đã dùng.
```ts
import { createClient } from "@autoxide/sdk";

let access: string | undefined;
let refreshToken = localStorage.getItem("refresh_token") ?? undefined;

// Login, refresh and logout go through a client without a token.
const auth = createClient({ baseUrl: "https://api.example.com" });

const api = createClient({
  baseUrl: "https://api.example.com",
  token: () => access,
  // Called once for all the requests that got `auth.token_expired` together; they are then sent again.
  // `token` is a function (the client reads the new token), and `/refresh` goes through `auth`, a client
  // without `refresh`: a client waiting for its own refresh would never finish.
  refresh: async () => {
    if (!refreshToken) throw new Error("signed out");
    const next = await auth.post("/api/v1/auth/refresh", { body: { refresh_token: refreshToken } });
    access = next.access_token;
    refreshToken = next.refresh_token;
    localStorage.setItem("refresh_token", refreshToken);
  },
});

const me = await api.get("/api/v1/auth/me");
console.log(me.name);
```

Mã `401` khác không refresh: `auth.session_ended` (đã đăng xuất, đổi mật khẩu, phiên bị thu hồi),
`auth.invalid_token`, `auth.missing_token`, và `auth.refresh_token_reused` hay `auth.invalid_refresh_token` do
chính `/refresh` trả. Khi đó quên token và hiện trang đăng nhập.

Ba luật cho `refresh`:

- `token` phải là một **hàm** đọc token hiện tại: với chuỗi cố định, sau khi refresh client vẫn gửi token cũ và
  lại nhận `401`.
- Gọi `/refresh` qua một client **không** có tuỳ chọn `refresh` (`auth` ở trên): client chờ chính lần refresh của
  nó sẽ không bao giờ xong.
- Lưu refresh token mới **trước khi** `refresh` kết thúc. Nếu một lần refresh thất bại, request hết hạn kế tiếp
  sẽ refresh lại bằng token đã lưu; nếu thất bại đó chỉ là mất câu trả lời trong khi máy chủ đã refresh, token đó
  đã bị dùng và máy chủ trả `auth.refresh_token_reused` (phiên kết thúc). Vì vậy coi refresh thất bại là tạm thời
  trừ khi nó là `401`, và đưa người dùng về trang đăng nhập khi gặp `401` — như `api.ts` bên dưới.

**Đăng xuất** bằng `POST /api/v1/auth/logout` với refresh token (`204`). Access token của phiên ngừng dùng được
ngay. Quên cả hai token kể cả khi lệnh gọi lỗi (mất mạng): phiên sẽ tự kết thúc khi refresh token hết hạn.

## 4. Chỉ hiện việc người dùng được làm

`GET /api/v1/auth/me` liệt kê `permissions` của người dùng (tên như `auth.users.manage`;
[tài liệu OpenAPI](../openapi.json) và hướng dẫn của từng module nêu permission mỗi endpoint cần). Khi
`all_permissions` là `true` (role `admin`), `permissions` **rỗng** và người dùng được làm mọi việc: kiểm
`all_permissions` trước.
```ts
import { createClient } from "@autoxide/sdk";

const api = createClient({ baseUrl: "https://api.example.com", token: () => sessionStorage.getItem("access") ?? undefined });

const me = await api.get("/api/v1/auth/me");
const can = (permission: string) => me.all_permissions || me.permissions.includes(permission);

const inviteButton = document.querySelector<HTMLButtonElement>("#invite");
if (inviteButton) inviteButton.hidden = !can("auth.users.manage");
if (me.mfa_required) {
  // A role of this user needs two-step sign-in: until it is on, that role's permissions are left out.
}
```

- Ẩn nút chỉ để dễ dùng: máy chủ kiểm mọi request và trả `403` (`permission_denied`) khi thiếu permission.
- Tài khoản tự đăng ký (`POST /api/v1/auth/registrations`, bật khi máy chủ đặt
  `AUTOXIDE_AUTH_SELF_REGISTRATION=true`) **không có role và permission nào** cho tới khi quản trị viên gán role
  (`PUT /api/v1/auth/users/{id}/roles`, permission `auth.roles.manage`). Với người dùng đó, hiện màn hình "đang
  chờ cấp quyền" thay vì trang quản trị trống.
- Đọc lại `/auth/me` sau khi đổi role; không cần access token mới.
- Permission có thể chỉ được cấp ở một số đơn vị tổ chức (role ở một chi nhánh): khi đó `can` vẫn trả đúng, và
  `403` của máy chủ (`org_out_of_scope`) quyết với bản ghi của đơn vị khác.
- `POST /api/v1/auth/registrations` luôn trả `202` với cùng một thân cho request hợp lệ, dù email đã có tài khoản
  hay chưa (chủ email nhận thư báo thay vào đó), nên không bao giờ lộ ai đã đăng ký. Bảo người dùng xem thư, rồi
  đăng nhập.

## 5. Sửa bản ghi mà không ghi đè người khác (ETag)

Đọc một bản ghi trả phiên bản của nó trong header `ETag`. Sửa bản ghi thì gửi lại phiên bản đó trong `If-Match`:
bản ghi đã bị người khác sửa trong lúc đó trả `412` (`precondition_failed`), và endpoint bắt buộc header này trả
`428` (`precondition_required`) khi thiếu. `requestWithHeaders` cho bạn header, còn `ifMatch` gửi phiên bản:
```ts
import { AutoxideError, createClient } from "@autoxide/sdk";

const api = createClient({ baseUrl: "https://api.example.com", token: () => sessionStorage.getItem("access") ?? undefined });

async function rename(id: string, name: string) {
  const { data: unit, etag } = await api.requestWithHeaders("get", "/api/v1/organizations/units/{id}", { path: { id } });
  console.log("was", unit.name);
  try {
    return await api.patch("/api/v1/organizations/units/{id}", { path: { id }, ifMatch: etag, body: { name } });
  } catch (error) {
    if (error instanceof AutoxideError && error.code === "precondition_failed") {
      // Someone saved first: read again, show their version, let the user apply the change again.
    }
    throw error;
  }
}
```

Câu trả lời của lệnh sửa cũng mang `ETag` mới (`requestWithHeaders("patch", …)`), nên có thể lưu hai lần liên
tiếp mà không cần đọc lại. Xem thêm [Đọc lỗi](errors.vi.md#sửa-một-bản-ghi-if-match-428-và-412).

## 6. Lỗi và gọi lại

Mọi lỗi là một Problem có `code` ổn định; SDK ném nó thành `AutoxideError` (`status`, `code`, `detail`,
`errors`, `retryAfter`, `requestId`). [Bảng mã lỗi cho ứng dụng](errors.vi.md#ứng-dụng-nên-làm-gì) liệt kê các
mã thường gặp và cách xử lý từng mã. Tóm tắt:

| Status | Làm gì |
| ------ | ------ |
| `401` | `auth.token_expired`: refresh (client làm khi có `refresh`). Mã khác: về trang đăng nhập. `step_up_required`: hỏi lại mật khẩu hay mã (`POST /api/v1/auth/me/reauth`) |
| `403` | Không được phép: ẩn thao tác, hoặc bảo người dùng xin quyền |
| `404` | Đã mất hoặc chưa từng có: tải lại danh sách |
| `412` / `428` | Đọc lại bản ghi, rồi áp thay đổi lên bản vừa đọc |
| `422` | Hiện `errors[]` cạnh trường tương ứng (`field` là đường dẫn như `items[0].url`) |
| `429` | Chờ `Retry-After` giây; không bao giờ tự đăng nhập lại |

Lệnh ghi lỗi mạng có thể vẫn đã chạy. Gửi `idempotencyKey` (một `crypto.randomUUID()` mới cho mỗi thao tác của
người dùng, **cùng** key cho mọi lần gọi lại thao tác đó): lần lặp lại trả kết quả đầu tiên thay vì làm hai lần.
Xem [Gọi lại an toàn](retries.vi.md).
```ts
import { AutoxideError, createClient } from "@autoxide/sdk";

const api = createClient({ baseUrl: "https://api.example.com", token: () => sessionStorage.getItem("access") ?? undefined });

async function withRetry<T>(send: () => Promise<T>, tries = 3): Promise<T> {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await send();
    } catch (error) {
      const busy = error instanceof AutoxideError && (error.status === 429 || error.status === 503);
      const network = error instanceof TypeError; // fetch failed: offline, DNS, connection reset
      if (attempt >= tries || !(busy || network)) throw error;
      const seconds = error instanceof AutoxideError ? (error.retryAfter ?? 1) : attempt;
      await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
    }
  }
}

const key = crypto.randomUUID(); // one key for this one action, reused by every retry
const created = await withRetry(() =>
  api.post("/api/v1/organizations/groups", { body: { name: "Hello" }, idempotencyKey: key }),
);
console.log(created.id);
```

## 7. Tải file lên và hiện file

Bắt đầu một lượt tải lên với tên, loại và cỡ của file, gửi nội dung tới địa chỉ trong câu trả lời (bucket trên
S3 hay R2, hay chính API này khi lưu trên ổ đĩa — cùng một đoạn code), rồi hoàn tất; chi tiết, kể cả file lớn
theo từng phần, ở [hướng dẫn tải file](files.vi.md). File là riêng tư: chỉ người tải lên (và người có
`files.manage`) đọc được, và tải về cần header `Authorization`, nên `<img src>` không trỏ thẳng tới được. Tải
về bằng `fetch` rồi hiện từ một blob URL:

```ts
import { createClient } from "@autoxide/sdk";

const API_URL = "https://api.example.com";
const api = createClient({ baseUrl: API_URL, token: () => sessionStorage.getItem("access") ?? undefined });

/** Uploads a file of up to `part_size` bytes (32 MiB by default); larger files go in parts (files guide). */
async function uploadFile(file: File) {
  const upload = await api.post("/api/v1/files/uploads", {
    body: { name: file.name, content_type: file.type || "application/octet-stream", size: file.size },
    idempotencyKey: crypto.randomUUID(),
  });
  const target = upload.target;
  if (!target) throw new Error("this file goes in parts: see docs/guides/files.md");
  const headers = { ...target.headers };
  delete headers["content-length"]; // the browser sets it
  const url = target.url.startsWith("/") ? API_URL + target.url : target.url;
  const sent = await fetch(url, { method: target.method, headers, body: file });
  if (!sent.ok) throw new Error(`upload failed: ${sent.status}`);
  const done = await api.post("/api/v1/files/uploads/{id}/complete", { path: { id: upload.id } });
  return done.file!;
}

/** A URL an `<img>` or a download link can use; call `URL.revokeObjectURL` when done. */
async function fileUrl(id: string) {
  const answer = await fetch(`${API_URL}/api/v1/files/${id}/content`, {
    headers: { Authorization: `Bearer ${sessionStorage.getItem("access")}` },
  });
  if (!answer.ok) throw new Error(`download failed: ${answer.status}`);
  return URL.createObjectURL(await answer.blob());
}

const input = document.querySelector<HTMLInputElement>("input[type=file]");
const file = input?.files?.[0];
if (file) {
  const saved = await uploadFile(file);
  console.log(saved.id, saved.size, saved.sha256, await fileUrl(saved.id));
}
```

File lớn hơn `part_size` thì gửi theo từng phần: xem [Tải file lên](files.vi.md). File ai cũng
xem được trên trang công khai thuộc về một module của bạn, module đó quyết ai được đọc.

## 8. Cập nhật tức thời

Màn hình cần làm mới ngay khi có việc xảy ra thì đọc luồng event (`GET /api/v1/kernel/events/stream`,
Server-Sent Events) bằng `fetch`, vì `EventSource` của trình duyệt không gửi được header `Authorization`.
Máy chủ phải đặt `AUTOXIDE_EVENTS_STREAM=true`, và chỉ event mà module khai là stream được mới được gửi (ví dụ
nêu event của module mẫu `notes`). Nối lại không mất event và giới hạn:
[Nhận event theo thời gian thực](realtime-events.vi.md).

```ts
export const API_URL = "https://api.example.com";

const answer = await fetch(`${API_URL}/api/v1/kernel/events/stream?names=notes.*`, {
  headers: { Authorization: `Bearer ${sessionStorage.getItem("access")}` },
});
const reader = answer.body!.pipeThrough(new TextDecoderStream()).getReader();
for (;;) {
  const { value, done } = await reader.read();
  if (done) break; // closed by the server: reconnect with the last `id` in `Last-Event-ID`
  console.log(value); // frames of `id:`, `event:` and `data:` lines, separated by a blank line
}
```

## 9. Endpoint công khai: ngôn ngữ và website

Endpoint công khai không cần đăng nhập: trong các module nền là đơn vị hành chính (`/api/v1/address/…`).

- Thông báo theo `Accept-Language` (`language` khi tạo client): mặc định `en`, hoặc `vi`.
- `site` chọn website (một đơn vị tổ chức) cho endpoint công khai của module bạn có nhận nó, khi trang của bạn
  không chạy trên tên miền riêng của website đó; trên tên miền đã gắn với một đơn vị thì tên miền chọn.
- Khi không đăng nhập, khách được xác định theo tên miền hay header `Autoxide-Tenant`.

## 10. Việc nào gọi endpoint nào

API có vài trăm endpoint, chia theo module (mỗi module một tag trong `/api/docs`). Những endpoint ứng dụng
web cần nhiều nhất:

| Việc | Endpoint | Permission |
| ---- | -------- | ---------- |
| Đăng nhập / bước hai / refresh / đăng xuất | `POST /api/v1/auth/login`, `/login/mfa`, `/refresh`, `/logout` | — |
| Tạo tài khoản (khi được phép) | `POST /api/v1/auth/registrations` (luôn `202`) | — |
| Quên mật khẩu | `POST /api/v1/auth/password-reset`, rồi `/password-reset/confirm` với token trong thư | — |
| Tôi là ai, được làm gì | `GET /api/v1/auth/me` | đã đăng nhập |
| Đổi tên, ngôn ngữ, múi giờ của tôi | `PATCH /api/v1/auth/me` | đã đăng nhập |
| Các thiết bị đang đăng nhập | `GET /api/v1/auth/me/sessions` | đã đăng nhập |
| Người dùng và role của họ | `GET /api/v1/auth/users`, `PUT /api/v1/auth/users/{id}/roles` | `auth.users.read`, `auth.roles.manage` |
| Role | `GET`/`POST /api/v1/auth/roles` | `auth.roles.read`, `auth.roles.manage` |
| Đơn vị tổ chức (chi nhánh, cửa hàng) | `GET`/`POST /api/v1/organizations/units`, `PATCH /api/v1/organizations/units/{id}` | `organizations.units.read`, `organizations.units.write` |
| Tải lên, liệt kê, tải về file | `POST /api/v1/files/uploads` (rồi `…/complete`), `GET /api/v1/files`, `GET /api/v1/files/{id}/content` | `files.upload` |
| Thông báo của tôi | `GET /api/v1/notifications/me/inbox`, `/me/inbox/unread-count`, `/me/preferences`, `/me/delivery-settings` | đã đăng nhập |
| Audit log | `GET /api/v1/audit` | `audit.read` |
| Webhook tới hệ thống khác | `GET`/`POST /api/v1/webhooks` | `webhooks.manage` |
| Tỉnh và xã (công khai) | `GET /api/v1/address/provinces`, `/address/provinces/{code}/communes` | — |
| Cập nhật trực tiếp | `GET /api/v1/kernel/events/stream` ([Server-Sent Events](realtime-events.vi.md)) | đã đăng nhập |

Việc khác thì tìm danh từ bạn cần trong `docs/openapi.json` (hay `/api/docs`); mỗi module có một hướng dẫn trong
[`docs/`](../MODULES.vi.md).

## 11. Cả file `api.ts`

Một file cho ứng dụng: client, đăng nhập (kèm bước hai), refresh an toàn giữa các tab, đăng xuất, permission,
lưu với `If-Match`, gọi lại và file. Đổi `API_URL`.
```ts
// api.ts — the Autoxide API for a web app.
import { AutoxideError, createClient } from "@autoxide/sdk";

export const API_URL = "https://api.example.com";
const REFRESH_KEY = "autoxide.refresh_token";

let access: string | undefined;
let signedOutListener: () => void = () => {};

/** Called when the session ends (signed out elsewhere, refresh refused): show the sign-in page. */
export function onSignedOut(listener: () => void) {
  signedOutListener = listener;
}

function storedRefresh(): string | undefined {
  try {
    return localStorage.getItem(REFRESH_KEY) ?? undefined;
  } catch {
    return undefined; // storage blocked (private mode): the session lasts as long as the page
  }
}

function keep(tokens: { access_token: string; refresh_token: string } | undefined) {
  access = tokens?.access_token;
  try {
    if (tokens) localStorage.setItem(REFRESH_KEY, tokens.refresh_token);
    else localStorage.removeItem(REFRESH_KEY);
  } catch {
    // storage blocked: keep the access token in memory only
  }
}

const language = navigator.language.toLowerCase().startsWith("vi") ? "vi" : "en";

/** For sign-in, refresh, sign-out and public pages: no token. */
export const publicApi = createClient({ baseUrl: API_URL, language });

/** Runs `refresh` in one tab at a time (Web Locks), so two tabs never spend the same refresh token. */
async function oneTabAtATime(work: () => Promise<void>) {
  if (typeof navigator !== "undefined" && "locks" in navigator) {
    await navigator.locks.request("autoxide-refresh", work);
  } else {
    await work();
  }
}

async function refresh() {
  await oneTabAtATime(async () => {
    // Read inside the lock: a tab that refreshed just before saved the newest refresh token here.
    const current = storedRefresh();
    if (!current) throw new Error("signed out");
    try {
      keep(await publicApi.post("/api/v1/auth/refresh", { body: { refresh_token: current } }));
    } catch (error) {
      // Only a 401 means the refresh token is spent, expired or revoked. A network error, 429 or 503 is
      // temporary: keep the tokens, so the user stays signed in and the next request tries again.
      if (error instanceof AutoxideError && error.status === 401) {
        keep(undefined);
        signedOutListener();
      }
      throw error;
    }
  });
}

/** For everything that needs a signed-in user. */
export const api = createClient({ baseUrl: API_URL, language, token: () => access, refresh });

export type SignIn = { signedIn: true } | { signedIn: false; mfaToken: string; methods: string[] };

export async function signIn(email: string, password: string): Promise<SignIn> {
  const answer = await publicApi.post("/api/v1/auth/login", { body: { email, password } });
  if ("mfa_token" in answer) return { signedIn: false, mfaToken: answer.mfa_token, methods: answer.methods };
  keep(answer);
  return { signedIn: true };
}

/** The second step: the 6-digit code of the authenticator app, or a recovery code. */
export async function signInWithCode(mfaToken: string, code: string) {
  keep(await publicApi.post("/api/v1/auth/login/mfa", { body: { mfa_token: mfaToken, code } }));
}

/** After a reload: `signed-in`, `signed-out` (show the sign-in page) or `unavailable` (offline or busy: retry later). */
export async function resume(): Promise<"signed-in" | "signed-out" | "unavailable"> {
  if (!storedRefresh()) return "signed-out";
  try {
    await refresh();
    return "signed-in";
  } catch (error) {
    return error instanceof AutoxideError && error.status === 401 ? "signed-out" : "unavailable";
  }
}

export async function signOut() {
  const refreshToken = storedRefresh();
  keep(undefined);
  if (refreshToken) {
    await publicApi.post("/api/v1/auth/logout", { body: { refresh_token: refreshToken } }).catch(() => undefined);
  }
}

/** `can("auth.users.manage")`: for showing or hiding buttons. The server still checks every request. */
export async function permissions() {
  const me = await api.get("/api/v1/auth/me");
  return {
    me,
    can: (permission: string) => me.all_permissions || me.permissions.includes(permission),
    waitingForAccess: !me.all_permissions && me.permissions.length === 0,
  };
}

/** Retries a request on 429, 503 and network errors. Give writes an `idempotencyKey`. */
export async function withRetry<T>(send: () => Promise<T>, tries = 3): Promise<T> {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await send();
    } catch (error) {
      const busy =
        error instanceof AutoxideError &&
        (error.status === 503 || (error.status === 429 && error.code !== "auth.login_throttled"));
      if (attempt >= tries || !(busy || error instanceof TypeError)) throw error;
      const seconds = error instanceof AutoxideError ? (error.retryAfter ?? 1) : attempt;
      await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
    }
  }
}

/** The fields a form shows next to its inputs, from a 422. */
export function fieldErrors(error: unknown): Record<string, string> {
  const out: Record<string, string> = {};
  if (error instanceof AutoxideError) for (const field of error.errors) out[field.field] = field.detail;
  return out;
}

/** Renames an organization unit with the version just read; `false` when someone saved first (412). */
export async function renameUnit(id: string, name: string): Promise<boolean> {
  const { etag } = await api.requestWithHeaders("get", "/api/v1/organizations/units/{id}", { path: { id } });
  try {
    await api.patch("/api/v1/organizations/units/{id}", { path: { id }, ifMatch: etag, body: { name } });
    return true;
  } catch (error) {
    if (error instanceof AutoxideError && error.code === "precondition_failed") return false;
    throw error;
  }
}

/** Uploads a file of up to `part_size` bytes; every step is safe to retry. */
export async function uploadFile(file: File) {
  const key = crypto.randomUUID();
  const body = { name: file.name, content_type: file.type || "application/octet-stream", size: file.size };
  const upload = await withRetry(() => api.post("/api/v1/files/uploads", { body, idempotencyKey: key }));
  const target = upload.target;
  if (!target) throw new Error("this file goes in parts: see docs/guides/files.md");
  const headers = { ...target.headers };
  delete headers["content-length"]; // the browser sets it
  const url = target.url.startsWith("/") ? API_URL + target.url : target.url;
  const sent = await withRetry(() => fetch(url, { method: target.method, headers, body: file }));
  if (!sent.ok) throw new Error(`upload failed: ${sent.status}`);
  const done = await withRetry(() =>
    api.post("/api/v1/files/uploads/{id}/complete", { path: { id: upload.id } }),
  );
  return done.file!;
}

/** A blob URL of a file, for an `<img>` or a download link; revoke it with `URL.revokeObjectURL`. */
export async function fileUrl(id: string) {
  const answer = await fetch(`${API_URL}/api/v1/files/${id}/content`, {
    headers: access ? { Authorization: `Bearer ${access}` } : {},
  });
  if (!answer.ok) throw new Error(`download failed: ${answer.status}`);
  return URL.createObjectURL(await answer.blob());
}
```

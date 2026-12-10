# Building a web app with Autoxide

Vietnamese: [`web-app.vi.md`](web-app.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`), and the TypeScript SDK (`sdk/typescript`). They run as tests against every build, so they match the server of this version.

This guide is for people who build the front end — an admin screen, a shop, a website — in the browser,
with React, Vue, Svelte or plain TypeScript. Autoxide is only the API; your app is a separate project.
At the end there is a whole `api.ts` you can copy into your app.

- [1. Let the browser call the API (CORS)](#1-let-the-browser-call-the-api-cors)
- [2. Create the client](#2-create-the-client)
- [3. Sign in, stay signed in, sign out](#3-sign-in-stay-signed-in-sign-out)
- [4. Show only what the user may do](#4-show-only-what-the-user-may-do)
- [5. Change a record without overwriting someone else (ETag)](#5-change-a-record-without-overwriting-someone-else-etag)
- [6. Errors and retries](#6-errors-and-retries)
- [7. Upload a file and show it](#7-upload-a-file-and-show-it)
- [8. Live updates](#8-live-updates)
- [9. Public endpoints: language and website](#9-public-endpoints-language-and-website)
- [10. Which endpoint for which task](#10-which-endpoint-for-which-task)
- [11. The whole `api.ts`](#11-the-whole-apits)

## 1. Let the browser call the API (CORS)

A page on another origin (`http://localhost:5173` while you develop, `https://admin.example.com` later)
may call the API only when the server lists it in `AUTOXIDE_HTTP_CORS_ORIGINS` (comma-separated; `*` for
any origin, not for production). Without it the browser blocks the answer, and the console says
"blocked by CORS policy". For the demo:

```bash
AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173 ./autoxide demo
```

With Docker, pass it with `-e AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173`. More in
[Getting started](../GETTING-STARTED.md#calling-the-api-from-a-browser-cors).

Credentials are sent in the `Authorization` header, never in cookies, so there is nothing to set for
cookies (`credentials: "include"` is not needed). JavaScript can read these headers of an answer: `ETag`,
`Location`, `Retry-After`, `X-Request-Id`, `Idempotent-Replayed`, `Content-Disposition`, `Content-Range`,
`Accept-Ranges`, `Link`, `Deprecation`, `Sunset` and `Mcp-Session-Id`.

## 2. Create the client

Copy `sdk/typescript/src` into your project or install the package of your server's release (see the
[SDK README](../../sdk/typescript/README.md)). Paths, parameters, bodies and answers are typed from the
API contract, so your editor completes them.

```ts
import { createClient } from "@autoxide/sdk";

// Public endpoints need no token.
const api = createClient({ baseUrl: "https://api.example.com", language: "vi" });

const provinces = await api.get("/api/v1/address/provinces", { query: { limit: 10 } });
console.log(provinces.data.map((province) => province.name));
```

`language` chooses the language of error messages (`detail`): `en` (the default) or `vi`. A `{"data": …}`
answer gives you the `data`; a list keeps `data` and `pagination` (see [Reading long lists](pagination.md)).

## 3. Sign in, stay signed in, sign out

`POST /api/v1/auth/login` answers `200` with an access token (about 15 minutes, `expires_in` seconds)
and a refresh token, or `202` with an `mfa_token` when the account has two-step sign-in: ask for the
6-digit code and send both to `POST /api/v1/auth/login/mfa`. Details: [Signing in](authentication.md).

**Where to keep the tokens.** The API uses bearer tokens, not cookies. Keep the access token in memory.
The refresh token must survive a reload to keep the user signed in: `localStorage` does that, but any
script that runs on your page can read it, so keep third-party scripts off the pages that hold it and set a
strict Content Security Policy. `sessionStorage` ends the session with the tab. If your framework has its
own server (Next.js, Nuxt, SvelteKit), it can keep the refresh token in an `HttpOnly` cookie of its own and
call the API for the browser instead.

**Refresh when the access token expires.** An expired access token answers `401` with code
`auth.token_expired`. Give the client a `refresh` function: the client then calls it, and sends the
request once more with the new token. A refresh token works **once**. If two requests refresh at the same
time with the same refresh token, the server sees a reused token, refuses it
(`auth.refresh_token_reused`) and **ends the whole session**. The client runs one `refresh` at a time for
the requests that fail together; open tabs share the stored token, so the `api.ts` below also takes a
[Web Lock](https://developer.mozilla.org/docs/Web/API/Web_Locks_API) around the refresh and reads the
stored refresh token inside it, so a tab never refreshes with a token another tab has already spent.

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

Other `401` codes do not refresh: `auth.session_ended` (signed out, password changed, session revoked),
`auth.invalid_token`, `auth.missing_token`, and `auth.refresh_token_reused` or
`auth.invalid_refresh_token` from `/refresh` itself. Then forget the tokens and show the sign-in page.

Three rules for `refresh`:

- `token` must be a **function** that reads the current token: with a fixed string the client would send the
  old token again after refreshing, and get `401` again.
- Call `/refresh` through a client **without** the `refresh` option (`auth` above): a client that waits for
  its own refresh never finishes.
- Store the new refresh token **before** `refresh` resolves. If a refresh fails, the next expired request
  refreshes again with the stored token; when the failure was only a lost answer and the server did refresh,
  that token is already spent and the server answers `auth.refresh_token_reused` (the session ends). So treat
  a failed refresh as temporary unless it is a `401`, and send the user to sign in on a `401` — as `api.ts`
  below does.

**Sign out** with `POST /api/v1/auth/logout` and the refresh token (`204`). The session's access tokens
stop working at once. Forget both tokens even if the call fails (no network): the session then ends by
itself when the refresh token expires.

## 4. Show only what the user may do

`GET /api/v1/auth/me` lists the user's `permissions` (names such as `auth.users.manage`; the
[OpenAPI document](../openapi.json) and the module guides name the permission each endpoint needs).
When `all_permissions` is `true` (the `admin` role), `permissions` is **empty** and the user may do
everything: check `all_permissions` first.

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

- Hiding a button is for comfort only: the server checks every request and answers `403`
  (`permission_denied`) when the permission is missing.
- An account made by self-registration (`POST /api/v1/auth/registrations`, on when the server sets
  `AUTOXIDE_AUTH_SELF_REGISTRATION=true`) has **no role and no permission** until an administrator gives it
  a role (`PUT /api/v1/auth/users/{id}/roles`, permission `auth.roles.manage`). Show such users a
  "waiting for access" screen instead of an empty admin.
- Read `/auth/me` again after a role change; a new access token is not needed.
- A permission may be given only at some organization units (a role at one branch): `can` then says yes,
  and the server's `403` (`org_out_of_scope`) decides for records of other units.
- `POST /api/v1/auth/registrations` always answers `202` with the same body for a valid request, whether or
  not the email already has an account (the owner gets a notice by mail instead), so it never reveals who
  is registered. Tell the user to check their mail, then sign in.

## 5. Change a record without overwriting someone else (ETag)

Reading one record returns its version in the `ETag` header. Changing it takes that version back in
`If-Match`: a record someone changed meanwhile answers `412` (`precondition_failed`), and endpoints that
require it answer `428` (`precondition_required`) without it. `requestWithHeaders` gives you the
headers, and `ifMatch` sends the version:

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

The answer to a change carries the new `ETag` too (`requestWithHeaders("patch", …)`), so you can save
twice in a row without reading again. More in [Reading errors](errors.md#changing-a-record-if-match-428-and-412).

## 6. Errors and retries

Every error is a Problem with a stable `code`; the SDK throws it as an `AutoxideError` (`status`, `code`,
`detail`, `errors`, `retryAfter`, `requestId`). The [error table for apps](errors.md#what-your-app-should-do)
lists the common codes and what to do with each. In short:

| Status | What to do |
| ------ | ---------- |
| `401` | `auth.token_expired`: refresh (the client does it with `refresh`). Other codes: back to sign-in. `step_up_required`: ask for the password or code again (`POST /api/v1/auth/me/reauth`) |
| `403` | Not allowed: hide the action, or tell the user to ask for access |
| `404` | Gone or never existed: refresh the list |
| `412` / `428` | Read the record again, then apply the change to what you read |
| `422` | Show `errors[]` next to their fields (`field` is a path such as `items[0].url`) |
| `429` | Wait `Retry-After` seconds; never retry a sign-in automatically |

A write that fails on the network may still have happened. Send an `idempotencyKey` (a new
`crypto.randomUUID()` for each user action, the **same** one on each retry of it): a repeat returns the
first result instead of doing it twice. See [Retrying safely](retries.md).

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

## 7. Upload a file and show it

Start an upload with the file's name, type and size, send the bytes to the address in the answer (the bucket
on S3 or R2, or this API on disk — the same code either way), then complete it; the
[files guide](files.md) has the details, large files in parts included. A file is private: only the person who
uploaded it (and holders of `files.manage`) can read it, and downloading it needs the `Authorization`
header, so an `<img src>` cannot point at it directly. Download it with `fetch` and show it from a blob URL:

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

Files larger than `part_size` go in parts: see [Uploading files](files.md). Files that
everyone may see on a public page belong to a module of yours that decides who may read them.

## 8. Live updates

A screen that must refresh as things happen reads the event stream (`GET /api/v1/kernel/events/stream`,
Server-Sent Events) with `fetch`, because the browser's `EventSource` cannot send the `Authorization`
header. The server must set `AUTOXIDE_EVENTS_STREAM=true`, and only the events modules declare streamable
are sent (the example names the events of the sample module `notes`). Reconnecting without losing
events and limits: [Receiving events in real time](realtime-events.md).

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

## 9. Public endpoints: language and website

Public endpoints need no sign-in: in the foundation modules, the administrative units
(`/api/v1/address/…`).

- Messages follow `Accept-Language` (`language` when you create the client): `en` by default, or `vi`.
- `site` chooses the website (an organization unit) for public endpoints of your modules that take it, when
  your pages are not served on that website's own domain; on a domain bound to a unit, the domain chooses it.
- Without a sign-in, the tenant comes from the domain or from the `Autoxide-Tenant` header.

## 10. Which endpoint for which task

The API has several hundred endpoints, grouped by module (each module's tag in `/api/docs`). The
ones a web app needs most:

| Task | Endpoint | Permission |
| ---- | -------- | ---------- |
| Sign in / second step / refresh / sign out | `POST /api/v1/auth/login`, `/login/mfa`, `/refresh`, `/logout` | — |
| Create an account (when allowed) | `POST /api/v1/auth/registrations` (always `202`) | — |
| Forgot password | `POST /api/v1/auth/password-reset`, then `/password-reset/confirm` with the token from the mail | — |
| Who am I, what may I do | `GET /api/v1/auth/me` | signed in |
| Change my name, language, time zone | `PATCH /api/v1/auth/me` | signed in |
| My signed-in devices | `GET /api/v1/auth/me/sessions` | signed in |
| Users and their roles | `GET /api/v1/auth/users`, `PUT /api/v1/auth/users/{id}/roles` | `auth.users.read`, `auth.roles.manage` |
| Roles | `GET`/`POST /api/v1/auth/roles` | `auth.roles.read`, `auth.roles.manage` |
| Organization units (branches, stores) | `GET`/`POST /api/v1/organizations/units`, `PATCH /api/v1/organizations/units/{id}` | `organizations.units.read`, `organizations.units.write` |
| Upload, list, download files | `POST /api/v1/files/uploads` (then `…/complete`), `GET /api/v1/files`, `GET /api/v1/files/{id}/content` | `files.upload` |
| My notifications | `GET /api/v1/notifications/me/inbox`, `/me/inbox/unread-count`, `/me/preferences`, `/me/delivery-settings` | signed in |
| Audit log | `GET /api/v1/audit` | `audit.read` |
| Webhooks to other systems | `GET`/`POST /api/v1/webhooks` | `webhooks.manage` |
| Provinces and communes (public) | `GET /api/v1/address/provinces`, `/address/provinces/{code}/communes` | — |
| Live updates | `GET /api/v1/kernel/events/stream` ([Server-Sent Events](realtime-events.md)) | signed in |

For everything else, search `docs/openapi.json` (or `/api/docs`) for the noun you need; each module has a
guide in [`docs/`](../MODULES.md).

## 11. The whole `api.ts`

One file for your app: the client, signing in (with the second step), refreshing safely across tabs,
signing out, permissions, saving with `If-Match`, retries and files. Change `API_URL`.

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

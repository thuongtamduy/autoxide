# Building a web app

Read when: you build a browser front end (React, Vue, Svelte, plain TypeScript) on the Autoxide API.

## CORS

- The server must list your page's origin in `AUTOXIDE_HTTP_CORS_ORIGINS` (comma-separated; `*` not for production), e.g. `AUTOXIDE_HTTP_CORS_ORIGINS=http://localhost:5173 ./autoxide demo`. Otherwise the browser says "blocked by CORS policy". More: [Getting started](../GETTING-STARTED.md#calling-the-api-from-a-browser-cors).
- Credentials go in `Authorization`, never cookies: no `credentials: "include"`.
- Readable answer headers: `ETag`, `Location`, `Retry-After`, `X-Request-Id`, `Idempotent-Replayed`, `Content-Disposition`, `Content-Range`, `Accept-Ranges`, `RateLimit`, `RateLimit-Policy`, `Link`, `Deprecation`, `Sunset`, `Mcp-Session-Id`.

## Client

- Copy `sdk/typescript/src` or install the package of your server's release ([SDK README](../../sdk/typescript/README.md)); paths, bodies and answers are typed from the OpenAPI contract.
- `language` (`en` default, `vi`) sets `Accept-Language`, the language of `detail`. A `{"data": …}` answer yields `data`; a list keeps `data` + `pagination` ([conventions](../openapi.json)).
- Endpoints by task: `/api/docs` (one tag per module) or [`docs/openapi.json`](../openapi.json).

## Tokens

Sign-in flow, codes, refresh-once rule: [authentication](authentication.md#refresh-before-the-access-token-expires). Web-specific rules:

- Keep the access token in memory. The refresh token must survive a reload: `localStorage` works but any script on the page can read it — keep third-party scripts off those pages and set a strict CSP. `sessionStorage` ends with the tab. A framework server (Next.js, Nuxt, SvelteKit) can keep it in its own `HttpOnly` cookie instead.
- Give the client a `refresh` function: on `401 auth.token_expired` it runs one refresh for all requests that failed together, then resends them.
  - `token` must be a **function** (a fixed string resends the old token).
  - Call `/refresh` through a client **without** `refresh` (a client waiting for its own refresh never finishes).
  - Store the new refresh token before `refresh` resolves. Tabs share the stored token: take a [Web Lock](https://developer.mozilla.org/docs/Web/API/Web_Locks_API) and read the stored token inside it, or two tabs spend the same token → `auth.refresh_token_reused` → session ended.
  - Only a `401` from `/refresh` means signed out; a network error, `429` or `503` is temporary — keep the tokens.
- Sign out: `POST /api/v1/auth/logout` with the refresh token; forget both tokens even if the call fails. If the page
  subscribed to web push, first remove the browser's subscription (`DELETE /api/v1/notifications/me/push-subscriptions/{id}`
  with the id from when it subscribed, then `PushSubscription.unsubscribe()`), or the next person on this browser gets
  the previous account's notifications.

## Permissions

- `GET /api/v1/auth/me` → `can` in `api.ts` (`all_permissions`, `permissions`; rules: [authentication](authentication.md#staff-and-end-users), [`mfa_required`](authentication.md#your-account)). Hiding a button is cosmetic; the server still answers `403`.
- An account with no permission (e.g. just self-registered): show "waiting for access", not an empty admin.
- After a role change, read `/auth/me` again; no new token needed.

## Saving, errors, retries

- Change with the version read: `requestWithHeaders` gives the `ETag`, `ifMatch` sends it; `412` → read again, reapply ([details](errors.md#changing-a-record-if-match-428-and-412)).
- Errors throw `AutoxideError` (`status`, `code`, `detail`, `errors`, `retryAfter`, `requestId`); what to do per code: [errors](errors.md#what-your-app-should-do).
- Writes: a signed-in `POST` **must** carry `Idempotency-Key` (`400 idempotency_key_required` without it); `PUT`, `PATCH` and `DELETE` may. Pass one `idempotencyKey` (`crypto.randomUUID()`) per user action, the same on every retry ([conventions](../openapi.json)). The SDK invents a new key for a `POST` that has none, so a retry with the same key needs your own. Never retry a sign-in automatically.

## Files and live updates

- Upload: start → send bytes to `target` → complete ([files](files.md)). Downloads need `Authorization`, so `<img src>` cannot point at `/content`: fetch it into a blob URL, or use a short-lived `download-url`.
- Live updates: [realtime events](realtime-events.md) (read with `fetch`; `EventSource` cannot send `Authorization`).
- Public endpoints (e.g. `/api/v1/address/…`) need no sign-in; the tenant comes from the domain or `Autoxide-Tenant`; `site` picks the website (organization unit) when the page is not on that unit's own domain.

## The whole `api.ts`

Client, sign-in with the second step, refresh across tabs, sign-out, permissions, `If-Match`, retries, files. Change `API_URL`.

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

/** Uploads a file of up to `part_size` bytes; every step is safe to retry. Larger files: docs/guides/files.md. */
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

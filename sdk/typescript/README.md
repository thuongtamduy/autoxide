# Autoxide TypeScript SDK

Typed, dependency-free client for the Autoxide HTTP API, shipped as TypeScript source (`.ts`) for projects that compile
TypeScript (Vite, Next.js, `tsc`, Bun, Deno; TypeScript **5.0+**, checked at 5.0.4, 5.9.3, 6.0.3 and 7.0.2;
`moduleResolution: "Bundler"` needs 5.0). `src/schema.ts` is generated from `docs/openapi.json` by `cargo xtask sdk`.
Use the SDK version matching your server.

## Install

```sh
npm install @autoxide/sdk@X.Y.Z   # on npm once the project publishes packages
```

Version not on npm: copy `sdk/typescript/src` into your project, or install the package attached to the release
(the same file as on npm):
`npm install https://github.com/thuongtamduy/autoxide/releases/download/vX.Y.Z/autoxide-sdk-X.Y.Z.tgz`.

## Use

```ts
import { AutoxideError, createClient } from "./autoxide/src/index"; // the folder you copied; with the release package: "@autoxide/sdk"

const api = createClient({ baseUrl: "https://api.example.com", token: "axk1_…", language: "en" });

// Path and query parameters, bodies and results are typed from the API contract.
const unit = await api.get("/api/v1/organizations/units/{id}", { path: { id: unitId } });

// Writes can be retried safely with an idempotency key.
await api.post("/api/v1/organizations/units", {
  body: { parent_id: unitId, unit_type: "branch", name: "Hanoi" },
  idempotencyKey: crypto.randomUUID(),
});

// Every item of a list, page after page.
for await (const item of api.paginate("/api/v1/organizations/units")) console.log(item.name);

try {
  await api.delete("/api/v1/organizations/groups/{id}", { path: { id: "…" } });
} catch (error) {
  if (error instanceof AutoxideError && error.code === "organizations.group_not_found") {
    // Branch on `code`; show `detail`; `errors` lists invalid fields; `retryAfter` for 429 / 503.
  }
}
```

- A signed-in `POST` must carry `Idempotency-Key` (otherwise `400 idempotency_key_required`). The client adds a **new**
  random key to every `POST` that has none, so two calls are two requests. To retry the same request after a lost
  answer, create the key once and pass it on every attempt (`idempotencyKey` above); the SDK adds a key only to `POST`,
  so pass it yourself on `PUT`, `PATCH` and `DELETE` you may retry.
- `{"data": …}` returns `data`; a page (`data` + `pagination`) stays whole.
- `token` may be a function returning a fresh access token per request.
- The `fetch` option wraps every call. A multi-tenant server needs `Autoxide-Tenant: <slug>` on every call, public
  routes too; set it there:

```ts
const api = createClient({
  baseUrl: "https://api.example.com",
  token: "axk1_…",
  fetch: (input, init) => {
    const headers = new Headers(init?.headers);
    headers.set("Autoxide-Tenant", "acme");
    return fetch(input, { ...init, headers });
  },
});
```

### Two answers that are not plain results

Sign-in with two-step verification answers `202` with an `mfa_token` instead of tokens; so does a command an AI agent
sends that needs a person's approval (`202` with the approval request). A `202` is a success, so it does not throw:
check what came back.

```ts
const login = await api.post("/api/v1/auth/login", { body: { email, password } });
if ("mfa_token" in login) {
  // Ask for the authenticator (or recovery) code, then finish within `login.expires_in` seconds.
  const tokens = await api.post("/api/v1/auth/login/mfa", { body: { mfa_token: login.mfa_token, code } });
}

// An agent's command that waits for approval: keep the Idempotency-Key, wait for a person to approve, then resend the
// identical request with the same key and the `Autoxide-Approval: <id>` header (docs/guides/mcp.md).
const { status, data } = await api.requestWithHeaders("delete", "/api/v1/organizations/groups/{id}", {
  path: { id },
  idempotencyKey: key,
});
if (status === 202) console.log("waiting for approval", data);
```

### Headers and `ETag`: `requestWithHeaders`, `ifMatch`, `ifNoneMatch`

`requestWithHeaders` returns what `request` does plus status and headers:

```ts
const { data: unit, etag, status, headers } = await api.requestWithHeaders("get", "/api/v1/organizations/units/{id}", {
  path: { id },
});

// Change it only if nobody changed it since: `If-Match`. Otherwise 412 `precondition_failed`.
await api.patch("/api/v1/organizations/units/{id}", { path: { id }, ifMatch: etag, body: { name: "New name" } });
```

A `GET` with `ifNoneMatch: etag` answers `{ notModified: true }` when nothing changed (only then).

### Refreshing the access token: `refresh`

```ts
let tokens = { access: "", refresh: "" };
const auth = createClient({ baseUrl: "https://api.example.com" }); // login, refresh, logout
const api = createClient({
  baseUrl: "https://api.example.com",
  token: () => tokens.access,
  refresh: async () => {
    const next = await auth.post("/api/v1/auth/refresh", { body: { refresh_token: tokens.refresh } });
    tokens = { access: next.access_token, refresh: next.refresh_token };
  },
});
```

On `401 auth.token_expired` the client calls `refresh` and resends the request once. Concurrent failures wait for
**one** call: a refresh token works once, and reusing it ends the session (`auth.refresh_token_reused`). If `refresh`
throws, the request rejects with that error (sign the user in again). Other `401` codes are not refreshed.

- `token` must be a function (a fixed string would resend the old token).
- Call `/refresh` through a client without `refresh` (`auth` above), or it waits for itself forever.
- Store the new refresh token before `refresh` resolves. After a failed refresh the next expired request refreshes
  again with the stored token; if the failure was a lost answer to a refresh the server did make, that token is spent
  and the server answers `auth.refresh_token_reused`. Keep the tokens on a network error, `429` or `503`; sign the user
  in again on a `401`. The `api.ts` of [`docs/guides/web-app.md`](../../docs/guides/web-app.md#the-whole-apits)
  does this, across tabs too.

Web apps (CORS, token storage, several tabs, errors, uploads): [`docs/guides/web-app.md`](../../docs/guides/web-app.md).
Task guides: [`docs/guides/`](../../docs/guides/).

## For contributors

`src/schema.ts` is generated: change the API, regenerate `docs/openapi.json`, run `cargo xtask sdk`. The gate runs
`cargo xtask sdk --check`. CI type-checks the SDK and the guide examples with `npm ci && npx tsc --noEmit`
(TypeScript 7, the development version) and with TypeScript 5.0.4, and runs `npm test` (`node --test`, Node 22.18+,
no extra package).

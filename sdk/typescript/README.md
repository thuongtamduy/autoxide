# Autoxide TypeScript SDK

A typed, dependency-free client for the Autoxide HTTP API. The types in `src/schema.ts` are generated
from `docs/openapi.json` by `cargo xtask sdk`, so they always match the server of the same version.

Vietnamese: [`README.vi.md`](README.vi.md).

## Getting it

Once the project publishes packages, the SDK is on the npm registry as `@autoxide/sdk`:

```sh
npm install @autoxide/sdk
```

Use the version of the package that matches your server (`npm install @autoxide/sdk@X.Y.Z` for an X.Y.Z server).
If your version is not on npm, either:

- copy the `sdk/typescript/src` folder into your project, or
- install the package attached to each release, e.g.
  `npm install https://github.com/thuongtamduy/autoxide/releases/download/vX.Y.Z/autoxide-sdk-X.Y.Z.tgz`
  (the same file that is published to npm).

It is TypeScript source (`.ts`), for projects that compile TypeScript (Vite, Next.js, `tsc`, Bun, Deno).
Use the SDK of the same version as your server.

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

- A `{"data": …}` answer gives the `data`; a page (`data` + `pagination`) stays whole.
- A `GET` with `ifNoneMatch: etag` answers `{ notModified: true }` when nothing changed.
- The `fetch` option wraps every call. A multi-tenant server needs `Autoxide-Tenant: <slug>` on every call, public routes too; set it once there:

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
- `token` may be a function, to read a fresh access token for each request.

### Headers and `ETag`: `requestWithHeaders` and `ifMatch`

`requestWithHeaders` gives what `request` gives, plus the status and the headers:

```ts
const { data: unit, etag, status, headers } = await api.requestWithHeaders("get", "/api/v1/organizations/units/{id}", {
  path: { id },
});

// Change it only if nobody changed it since: `If-Match`. Otherwise 412 `precondition_failed`.
await api.patch("/api/v1/organizations/units/{id}", { path: { id }, ifMatch: etag, body: { name: "New name" } });
```

`data` can be `{ notModified: true }` only when you pass `ifNoneMatch`.

### Refreshing the access token by itself: `refresh`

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

When a request gets `401 auth.token_expired`, the client calls `refresh` and sends the request once more with
the new token. Requests that fail at the same time wait for **one** call: a refresh token works once, and two
refreshes with it end the session (`auth.refresh_token_reused`). If `refresh` throws, the request rejects with
that error (sign the user in again). Other `401` codes are not refreshed.

- `token` must be a function, as above: with a fixed string the client would resend the old token.
- Call `/refresh` through a client without `refresh` (`auth` above): a client waiting for its own refresh never
  finishes.
- Store the new refresh token before `refresh` resolves. After a failed refresh the next expired request refreshes
  again with the stored token; if the failure was a lost answer to a refresh the server did make, that token is
  spent and the server answers `auth.refresh_token_reused`. Keep the tokens on a network error, `429` or `503`,
  and sign the user in again on a `401` — the `api.ts` of
  [`docs/guides/web-app.md`](../../docs/guides/web-app.md#11-the-whole-apits) does this, across tabs too.

Building a web app (CORS, storing tokens, several tabs, errors, uploads, a whole `api.ts`):
[`docs/guides/web-app.md`](../../docs/guides/web-app.md). Task-by-task guides with `curl` and SDK examples:
[`docs/guides/`](../../docs/guides/).

## For contributors

`src/schema.ts` is generated: change the API, regenerate `docs/openapi.json`, then run `cargo xtask sdk`.
The gate runs `cargo xtask sdk --check`; CI type-checks the SDK and the guide examples with
`npm ci && npx tsc --noEmit` (TypeScript 7, the development version) and again with TypeScript 5.0.4, and runs the
client's tests with `npm test` (`node --test`, Node 22.18 or newer, no extra package).

Supported TypeScript for projects that import the SDK: **5.0 or newer** (checked at 5.0.4, 5.9.3, 6.0.3 and 7.0.2). `moduleResolution: "Bundler"` needs 5.0.

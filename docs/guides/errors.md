# Reading errors

Read when: handling any non-2xx answer. Every code, its status and message: [error catalog](../error-codes.md).

Shape (`code`, `errors[]`, `Accept-Language`, `X-Request-Id`, `Retry-After`): the Conventions of
[`docs/openapi.json`](../openapi.json) (`info.description`). Beyond them:

- An unknown or misspelt body field is refused (`422 invalid_body`, its `errors[]` entry names the expected fields), never ignored.
- `invalid_body` and `too_many_items` name fields and what they accept, never a value that was sent (it may be personal
  data). A key that does not look like a field name (e.g. an email used as a map key) appears as `*`. MCP tool arguments
  that cannot be read answer the same way.
- An unknown query parameter is refused (`400 unknown_query_parameter`, one `errors[]` entry per name), so a misspelt
  filter never returns the unfiltered list. Endpoints that follow an outside standard (OAuth, inbound webhooks,
  provider callbacks) ignore extra parameters, as the standard requires.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

<!-- example: invalid-input -->
```bash
curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" -H 'Accept-Language: vi' \
  --json '{"name":"Not A Name","permissions":["nobody.knows"]}'
# expect: 422
```

<!-- example: unknown-field -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","pasword":"correct horse battery staple"}'
# expect: 422
```

<!-- example: unknown-query-parameter -->
```bash
curl -sS "$API/api/v1/auth/roles?limt=5" -H "Authorization: Bearer $TOKEN"
# expect: 400
```

## Changing a record: `If-Match`, `428` and `412`

Rules: OpenAPI Conventions ("Concurrent edits"). A stale `If-Match` in action:

<!-- example: create-role -->
```bash
curl -sS "$API/api/v1/auth/roles" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"editor","description":"First description"}'
# expect: 201
# save: ROLE=.data.id
```

<!-- example: read-role -->
```bash
curl -sS "$API/api/v1/auth/roles/$ROLE" -H "Authorization: Bearer $TOKEN"
# save: ROLE_ETAG=header:etag
```

<!-- example: change-with-version -->
```bash
curl -sS -X PUT "$API/api/v1/auth/roles/$ROLE" -H "Authorization: Bearer $TOKEN" \
  -H "If-Match: $ROLE_ETAG" --json '{"name":"editor","description":"Second description"}'
# expect: 200
```

<!-- example: change-with-old-version -->
```bash
curl -sS -X PUT "$API/api/v1/auth/roles/$ROLE" -H "Authorization: Bearer $TOKEN" \
  -H "If-Match: $ROLE_ETAG" --json '{"name":"editor","description":"Third description"}'
# expect: 412
```

## What your app should do

Show `detail` to the user (already in their language). A module code without a special case: act on its status
([catalog](../error-codes.md#what-to-do-by-http-status)).

| Status | `code` | What the app does |
| --- | --- | --- |
| 400 | `idempotency_key_required` | A signed-in `POST` needs `Idempotency-Key` (a new random UUID per new request, the same one on its retry): add the header |
| 401 | `auth.token_expired` | Refresh once, resend (the SDK's `refresh` option does it) |
| 401 | `auth.missing_token`, `auth.invalid_token`, `auth.session_ended` | Forget the tokens, show sign-in |
| 401 | `auth.invalid_refresh_token`, `auth.refresh_token_reused`, `auth.session_expired` | Sign in again; never refresh twice at once |
| 401 | `auth.invalid_credentials` | Say "wrong email or password", not which |
| 401 | `auth.invalid_mfa_code` / `auth.invalid_mfa_token` | Ask for the next code / start again with the password |
| 401 | `step_up_required` | Ask for proof (`POST /api/v1/auth/me/reauth`), retry |
| 403 | `permission_denied` | Hide the action (`detail` names the permission) |
| 403 | `auth.user_disabled` | Tell the user; do not retry |
| 404 | `not_found`, `<module>.…_not_found` | Gone, never existed or in another tenant: refresh the list |
| 409 | `idempotency_key_in_progress` | Wait `Retry-After`, resend with the **same** key |
| any 4xx | replayed answer (`Idempotent-Replayed: true`) | A `4xx` is stored under its `Idempotency-Key` for 24 hours too: after fixing the cause, resend with a **new** key |
| 409 | `<module>.…_taken`, `conflict` | Show `detail` next to the field |
| 412 / 428 | `precondition_failed` / `precondition_required` | Read the record again, reapply, send its `ETag` |
| 413 | `payload_too_large` | Show the limit; files go through [uploads](files.md) |
| 416 | `range_not_satisfiable` | `Content-Range: bytes */<size>` gives the size; ask within it |
| 400 / 422 | `unknown_query_parameter`, `invalid_body`, `invalid_path_parameter`, `idempotency_key_reused` | A bug in the app: fix the request (`invalid_body` lists every wrong field in `errors[].field`) |
| 422 | `validation_failed` | Show each `errors[].detail` next to `errors[].field` |
| 429 | `rate_limited`, `tenant_rate_limited` | Wait `Retry-After`, send less (`RateLimit` header shows what is left) |
| 429 | `auth.login_throttled` | Failed sign-ins per email: **never retry by yourself**; tell the user to wait `Retry-After` (often minutes; the right password is refused too) |
| 503 | `request_timeout`, `shutting_down` | Wait `Retry-After`, retry; writes with an `Idempotency-Key` |

The SDK throws `AutoxideError` (`status`, `code`, `detail`, `errors`, `retryAfter`, `requestId`):

```ts
import { AutoxideError, createClient } from "@autoxide/sdk";

const api = createClient({ baseUrl: "https://api.example.com", token: "axk1_…", language: "vi" });

try {
  await api.post("/api/v1/auth/roles", { body: { name: "" } });
} catch (error) {
  if (!(error instanceof AutoxideError)) throw error;
  if (error.code === "validation_failed") for (const field of error.errors) console.log(field.field, field.detail);
  else console.log(error.status, error.code, error.retryAfter, error.requestId);
}
```

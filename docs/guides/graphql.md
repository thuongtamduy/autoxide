# GraphQL: one query for several REST endpoints

Read when: you want one request to read several things, or pick only some fields of an answer.

## Rules

- **Endpoint:** `POST /api/v1/graphql`, body `{"query": "…", "variables": {…}}`, `Content-Type: application/json`.
  Credentials are the same as REST (`Authorization: Bearer <token or API key>`). One request, no batching, no
  subscriptions (use [realtime events](realtime-events.md)).
- **No resolvers of its own:** the schema is projected from the OpenAPI document. Every REST `GET` is a `Query`
  field, every other JSON operation a `Mutation` field, named by its `operationId`: `<module>_<verb>_<thing>`, for
  example `address_list_provinces` (`GET /api/v1/address/provinces`) or `organizations_create_unit`
  (`POST /api/v1/organizations/units`). Each field runs the REST handler with your credentials: same permissions,
  tenant, rate limits, idempotency and agent approval.
- **Find the field name:** the REST path is in the field's description (`REST: GET /api/v1/…`) in
  [`schema.graphql`](../schema.graphql); `operationId` is also in [`openapi.json`](../openapi.json). A running server
  answers introspection (`{ __schema { queryType { fields { name } } } }`).
- **Arguments:** path and query parameters keep their REST names (`code`, `as_of`, `order`, `count`); the JSON body is
  `input`. A write takes `idempotency_key` (the REST `Idempotency-Key`) and, where REST needs it, `if_match`; the
  `ETag` of a root field comes back in `extensions.etags`.
- **Lists** are Relay connections that only go forward: arguments `first` (= `limit`) and `after` (= `cursor`),
  result `nodes` / `edges { node }`, `pageInfo { hasNextPage endCursor }` and `totalCount` (with `count: true`). Pass
  `pageInfo.endCursor` as `after`, with the same `order`: another `order` is refused like in REST.
- **Errors:** a failed field is `null`, with an `errors[]` entry whose `message` is the REST `detail` and
  `extensions.code` the REST `code` (also `status`, and the field `errors` of `validation_failed`). A command that waits
  for a person to approve it has `extensions.approval`. Limits: depth 10, 20 root fields, 64 KiB body
  (`AUTOXIDE_GRAPHQL_*`).

## Example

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

<!-- example: list-provinces -->
```bash
curl -sS "$API/api/v1/graphql" -H "Authorization: Bearer $TOKEN" \
  --json '{"query":"{ address_list_provinces(first: 3, order: \"asc\") { nodes { code name } pageInfo { hasNextPage endCursor } } }"}'
```

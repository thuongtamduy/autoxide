# Querying the API with GraphQL

Vietnamese: [`graphql.vi.md`](graphql.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`) and `TOKEN` set to an access token or API key.

`POST /api/v1/graphql` is a second way into the same REST API: pick only the fields you need, and read several things in one request. REST and its OpenAPI document (`/api/v1/openapi.json`) stay the main contract; GraphQL is projected from it when the server starts, so every module's operations are there without anything to declare.

## How the schema maps to REST

- Every JSON operation of a module is one field, named by its `operationId`: `GET` operations are `Query` fields, `POST` / `PUT` / `PATCH` / `DELETE` are `Mutation` fields. Names keep `snake_case`, like the REST fields.
- Path and query parameters are arguments with the same names. The JSON body is the argument `input`.
- Headers become arguments: `Idempotency-Key` → `idempotency_key`, `If-Match` → `if_match`; a command that needs approval when an AI agent calls it has `approval` (`Autoxide-Approval`).
- The REST `ETag` header of a top-level field comes back in the response's `extensions.etags`, keyed by the field's response key (its alias, or its name): `{"data": {"note": …}, "extensions": {"etags": {"note": "\"1795\""}}}`. Send that value in `if_match` to change the record only if nobody changed it since you read it. A variable you do not send, used inside `input`, leaves that field out (the REST value stays as it is); send `null` to clear it.
- `{"data": …}` answers are the field's value. A list (`Page<T>`) is a Relay connection: `first` (REST `limit`) and `after` (REST `cursor`), `nodes`, `edges { node cursor }`, `pageInfo { hasNextPage endCursor }`, `totalCount` (with `count: true`). Lists page forward only. A `204` answer is `true`.
- Values the REST schema cannot describe as a GraphQL type (several shapes, free maps) are the scalar `JSON`; 64-bit numbers (money in the smallest unit) are `Int64`; UUIDs are `ID`.

The whole schema is in [`docs/schema.graphql`](../schema.graphql); GraphQL clients can also ask the server for it (introspection).

## One request, several reads

```bash
curl -sS "$API/api/v1/graphql" -H "Authorization: Bearer $TOKEN" \
  --json '{"query":"{ organizations_list_unit_groups(first: 20) { nodes { id name } pageInfo { hasNextPage endCursor } } }"}'
```

Send the same credentials as for REST (`Authorization: Bearer …`, the `autoxide-tenant` header where you use it). The endpoint itself needs no sign-in; each field checks exactly what its REST endpoint checks.

## Writes

```bash
curl -sS "$API/api/v1/graphql" -H "Authorization: Bearer $TOKEN" \
  --json '{"query":"mutation($key: String) { organizations_create_unit_group(input: {name: \"North\"}, idempotency_key: $key) { id name } }","variables":{"key":"'"$(uuidgen)"'"}}'
```

Give each mutation its own `idempotency_key` and keep it: sending the same mutation again with the same key answers what the first one answered and does nothing twice ([Retrying safely](retries.md)). Mutation fields run one after the other in the order you wrote them.

## Errors

A field that fails is `null` and has one entry in `errors`. `extensions.code` is the REST error `code` ([Reading errors](errors.md)), `extensions.status` the REST status, and the other members of the REST problem come along (`errors` for invalid input, `current` and `etag` for a stale `if_match`, `retry_after` when rate limited). The other fields of the request still answer.

```json
{
  "data": { "organizations_create_unit_group": null },
  "errors": [
    {
      "message": "You do not have permission `organizations.groups.manage`.",
      "path": ["organizations_create_unit_group"],
      "extensions": { "code": "permission_denied", "status": 403 }
    }
  ]
}
```

Errors of the request itself have their own codes: `graphql_invalid_query` (syntax, unknown field, wrong argument type), `graphql_too_deep`, `graphql_too_complex`, `graphql_too_many_fields`, `graphql_too_many_parts` (more fields, fragments, variables, directives and arguments written than twice `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY`, at most 10,000, counting a large variable (or default value) again by its size each time it is reused, also through every fragment spread), `graphql_name_too_long` (a name over 256 characters), `graphql_too_many_tokens` (more than 65,536 names, values, punctuation marks, comments and line breaks), `graphql_introspection_repeated` (`__schema` or `__type` each asked for under more than one name, or the same field inside them, `__typename` included, under two aliases: ask for the schema once), `graphql_operation_required` (several operations and no `operationName`), `graphql_too_many_calls`, `graphql_response_too_large`, `graphql_budget_not_started` for a top-level field not run because earlier ones used up the size limit (nothing was done; send it again), `graphql_result_omitted` at the top-level field of a mutation that ran but whose result was too large or cut (it was done; read it back), `request_not_started` for a field that could not start in time (nothing was done; send it again), and `request_timeout` for a field cut midway (its outcome is unknown; with the same `idempotency_key` you get `idempotency_result_unknown`). Credentials that do not hold (expired, revoked, another tenant's) are refused before any field runs, with the same status and `code` as REST (`401`, `403`), so your client can refresh its token and retry. Fragments may nest 32 deep; the schema (`__schema`, `__type`) may nest 16 deep, enough for the standard introspection query of GraphQL clients; the answer to a query asking only for the schema is kept and served again to the same query. Building a schema answer that is not kept yet counts as 20 requests against the per-address rate limit (`429 rate_limited` when it is used up; the `RateLimit` header of the answer already counts it). An unknown field's error does not suggest names (see the OpenAPI document). Only the operation that runs and the fragments it uses are checked; other operations and unused fragments in the document are ignored. A response lists at most 50 errors (duplicates removed, long messages cut; errors of top-level fields always kept, first), then one `graphql_too_many_errors` saying how many were left out. When an AI agent calls a command that needs a person's approval, the field fails with `approval_required` and `extensions.approval`; once approved, send the same mutation with the same arguments, the same `idempotency_key` and `approval`.

## Limits

| Limit | Default | Setting |
| --- | --- | --- |
| Top-level fields per request | 20 | `AUTOXIDE_GRAPHQL_MAX_ROOT_FIELDS` |
| Depth | 10 | `AUTOXIDE_GRAPHQL_MAX_DEPTH` |
| Complexity (fields in total) | 1000 | `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY` |
| Body | 64 KiB | `AUTOXIDE_GRAPHQL_MAX_BODY_BYTES` |

Each top-level field (and each batch of a relation) is one REST request: the rate limits per address, per API key and per tenant count it like one, and a request carrying credentials counts once more for checking them. One request makes at most 50 REST calls, 4 at a time, reads at most 16 MiB of REST answers and builds at most 32 MiB of values (each object counted with every field selected on it and the length of its name or alias, aliases and `__typename` included, text counted as written in JSON, schema answers included; past the budget one error is reported and the remaining fields are `null`), and a response's `data` is at most 40 MiB; fragments count as many times as they are used. The body limit also never goes above the server's `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`. Batched requests (a JSON array) are refused; select several fields in one query instead. There are no subscriptions: use [real-time events](realtime-events.md). `AUTOXIDE_GRAPHQL=false` turns the endpoint off (404 `graphql_disabled`); `AUTOXIDE_GRAPHQL_INTROSPECTION=false` hides the schema from clients, though it says nothing the public OpenAPI document does not.

## Relations (for module authors)

A module may add fields that follow an id to records of another list operation, in its manifest. They are loaded in batches: all parents in one answer share one REST call per 100 ids, made with the caller's permissions.

```rust
use autoxide_kernel::graphql::Relation;

Manifest::new("comments", "Comments on records.").graphql([
    // `Comment.author`: the user whose `id` is the comment's `author_id`.
    Relation::one("Comment", "author", "author_id", "auth_list_users", "ids"),
])
```

The type is the OpenAPI schema name; the operation is a `GET` whose query parameter takes comma-separated ids. `Relation::many` adds a list (records whose property matches the parent's `id`). A relation that names an unknown type, operation or parameter makes `autoxide graphql-schema` (and `cargo xtask regen`) fail.

# Connecting an AI agent over MCP

Vietnamese: [`mcp.vi.md`](mcp.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`), and the TypeScript SDK (`sdk/typescript`). They run as tests against every build, so they match the server of this version.

AI agents call Autoxide as tools through the [Model Context Protocol](https://modelcontextprotocol.io) at `/mcp` (Streamable HTTP). Each tool runs the same code as the matching REST endpoint, with the same permission: a tool can never do what REST with the same permission cannot.

## 1. Create a key with the least permissions

Give the agent its own API key, with only what its job needs. Here it may read the organization tree and the roles, and change nothing.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

<!-- example: create-agent-key -->
```bash
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Reading agent","permissions":["organizations.units.read","auth.roles.read"],"current_password":"correct horse battery staple"}'
# expect: 201
# save: AUTOXIDE_AGENT_KEY=.data.key
```

<!-- example: agent-sees-its-permissions -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $AUTOXIDE_AGENT_KEY"
```

## 2. Connect the client

When the server has OAuth sign-in on, clients that support it (Claude, ChatGPT, Claude Code, IDEs) connect with the address alone and the person approves them in your interface: see [Connecting MCP clients with OAuth sign-in](mcp-oauth.md). The rest of this section connects with an API key, which works with every client.

Claude Code:

```bash
claude mcp add --transport http autoxide https://api.example.com/mcp --header "Authorization: Bearer $AUTOXIDE_AGENT_KEY"
```

Other MCP clients take a Streamable HTTP server with a header, e.g.:

```json
{
  "mcpServers": {
    "autoxide": {
      "type": "http",
      "url": "https://api.example.com/mcp",
      "headers": { "Authorization": "Bearer ${AUTOXIDE_AGENT_KEY}" }
    }
  }
}
```

No MCP client at hand? Check the endpoint with plain `curl` (JSON-RPC over HTTP). The `Accept` header naming both types is required, or the server answers `406 not_acceptable`:

```bash
MCP_URL="$API/mcp"
H=(-H "Authorization: Bearer $AUTOXIDE_AGENT_KEY" -H "Accept: application/json, text/event-stream")
curl -sS "$MCP_URL" "${H[@]}" --json '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
curl -sS "$MCP_URL" "${H[@]}" --json '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"organizations.list_units","arguments":{}}}'
```

An agent that works with one module only can connect to that module's own endpoint, `/mcp/<module>` (for example `https://api.example.com/mcp/organizations`): same authentication and permissions, but only that module's tools, resources and prompts, so the model does not have to read the descriptions of every tool on the server. `/llms.txt` links each module's endpoint.

## 3. What the agent can do

`tools/list` shows only the tools the key's permissions allow. Each description ends with the permission it needs, and annotations say whether a tool is read-only or destructive (clients ask before calling those). A deprecated tool says so in its description and in every result (`_meta.autoxide/deprecation`), with the tool to use instead.

Limits:

- Requests with an API key share its rate limit (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`).
- Every write lands in the audit log. Its entry carries `actor_api_key_id`, the id of the key (`GET /api/v1/auth/api-keys` lists the keys with their names).
- Tool results have the same shape as REST: `{"data": …}`, or a page with `pagination`; errors carry the same `code`.
- A tool the key may not use is hidden, and calling it answers `Unknown tool`, exactly like a tool that does not exist. Tools that always fail for an API key (`auth.create_api_key`, `auth.rotate_api_key`: they need a password session) are hidden from API keys too.
- Changing a record that has a `version`: send the `version` exactly as the tool returned it; the same value without its quotes works too (`"1795…"` or `"\"1795…\""`). If the record changed since, the tool answers `precondition_failed`: read it again and pass the new `version`.
- Filters with a value the server does not know (`audit.list_entries` `module` or `subject`) are an error listing what is accepted, not an empty list.

**Retrying a write safely.** Two mechanisms exist, and a tool uses one of them:

- The tools whose input lists a `reference` field (a module adds one to commands that must never run twice for the same business fact, such as moving stock or money; none of the foundation modules shipped with the core has such a tool) make the write once per reference: the same `reference` with the same content returns the first result; the same `reference` with different content is the error `reference_reused`. Choose a stable reference for the business fact (an order number, a supplier delivery note), not a random one per attempt.
- Any other write is made safe to retry by the HTTP header `Idempotency-Key` on the `tools/call` request: the same key with the same call returns the first result (resend the identical request body, JSON-RPC `id` included: a client that numbers requests anew must reuse the `id` when it retries) (with the response header `Idempotent-Replayed: true`); the same key with a different call is a tool error with `code` `idempotency_key_reused` (`isError`), so send a new key for each distinct call.

The tools of this version, by module (`docs/mcp-tools.json` has their full input schemas):

<!-- tools:start -->

| Tool | Permission | Kind |
|---|---|---|
| `address.list_communes` | — | read-only |
| `address.list_provinces` | — | read-only |
| `address.search_units` | — | read-only |
| `address.validate_address` | — | read-only |
| `audit.get_entry` | `audit.read` | read-only |
| `audit.list_entries` | `audit.read` | read-only |
| `audit.verify_chain` | `audit.verify` | read-only |
| `auth.count_memberships` | `auth.users.read` | read-only |
| `auth.count_role_members` | `auth.roles.read` | read-only |
| `auth.create_api_key` | — | writes |
| `auth.create_invitation` | `auth.invitations.manage` | writes |
| `auth.create_oidc_provider` | `auth.oidc.manage` | writes |
| `auth.create_role` | `auth.roles.manage` | writes |
| `auth.delete_oidc_provider` | `auth.oidc.manage` | destructive |
| `auth.delete_role` | `auth.roles.manage` | destructive |
| `auth.get_role` | `auth.roles.read` | read-only |
| `auth.get_user_roles` | `auth.users.read` | read-only |
| `auth.list_api_keys` | — | read-only |
| `auth.list_invitations` | `auth.invitations.manage` | read-only |
| `auth.list_memberships` | `auth.users.read` | read-only |
| `auth.list_my_identities` | — | read-only |
| `auth.list_oidc_providers` | `auth.oidc.read` | read-only |
| `auth.list_permissions` | `auth.roles.read` | read-only |
| `auth.list_roles` | `auth.roles.read` | read-only |
| `auth.list_users` | `auth.users.read` | read-only |
| `auth.replace_role` | `auth.roles.manage` | writes |
| `auth.revoke_api_key` | — | destructive |
| `auth.revoke_invitation` | `auth.invitations.manage` | writes |
| `auth.rotate_api_key` | — | writes |
| `auth.set_memberships` | `auth.roles.manage` | writes |
| `auth.set_user_roles` | `auth.roles.manage` | writes |
| `auth.update_oidc_provider` | `auth.oidc.manage` | writes |
| `auth.update_user` | `auth.users.manage` | writes |
| `auth.whoami` | — | read-only |
| `files.cancel_upload` | `files.upload` or `files.manage` | destructive |
| `files.complete_upload` | `files.upload` or `files.manage` | writes |
| `files.create_share_link` | `files.share` | writes |
| `files.delete_file` | `files.upload` or `files.manage` | writes |
| `files.get_download_url` | `files.upload` or `files.manage` | read-only |
| `files.get_file` | `files.upload` or `files.manage` | read-only |
| `files.get_upload` | `files.upload` or `files.manage` | read-only |
| `files.list_file_variants` | `files.upload` or `files.manage` | read-only |
| `files.list_files` | `files.upload` | read-only |
| `files.list_quarantined_files` | `files.manage` | read-only |
| `files.list_share_links` | `files.upload` or `files.manage` | read-only |
| `files.list_trashed_files` | `files.upload` or `files.manage` | read-only |
| `files.list_upload_parts` | `files.upload` or `files.manage` | read-only |
| `files.purge_file` | `files.upload` or `files.manage` | destructive |
| `files.read_file` | `files.upload` or `files.manage` | read-only |
| `files.restore_file` | `files.upload` or `files.manage` | writes |
| `files.revoke_share_link` | `files.upload` or `files.manage` | writes |
| `files.scan_file` | `files.manage` | writes |
| `files.start_upload` | `files.upload` | writes |
| `kernel.add_domain` | `kernel.domains.manage` | writes |
| `kernel.cancel_import` | — | writes |
| `kernel.cancel_tenant_export` | `kernel.data.export` | writes |
| `kernel.create_import` | — | writes |
| `kernel.create_plan` | `kernel.plans.manage` | writes |
| `kernel.create_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.current_tenant` | — | read-only |
| `kernel.decide_approval` | — | writes |
| `kernel.delete_plan` | `kernel.plans.manage` | destructive |
| `kernel.delete_setting` | `kernel.settings.manage` | destructive |
| `kernel.export_tenant` | `kernel.data.export` | writes |
| `kernel.extend_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.get_import` | — | read-only |
| `kernel.get_migration_run` | `kernel.tenants.operate` | read-only |
| `kernel.get_module` | `kernel.modules.read` | read-only |
| `kernel.get_plan` | `kernel.plans.read` | read-only |
| `kernel.get_tenant` | `kernel.tenants.read` | read-only |
| `kernel.get_tenant_export` | `kernel.data.export` | read-only |
| `kernel.get_tenant_move` | `kernel.tenants.read` | read-only |
| `kernel.get_tenant_plan` | `kernel.plans.read` | read-only |
| `kernel.list_approvals` | — | read-only |
| `kernel.list_connection_webhooks` | `kernel.settings.manage` | read-only |
| `kernel.list_domains` | `kernel.domains.manage` | read-only |
| `kernel.list_feature_flags` | `kernel.flags.read` | read-only |
| `kernel.list_import_errors` | — | read-only |
| `kernel.list_importers` | — | read-only |
| `kernel.list_imports` | — | read-only |
| `kernel.list_modules` | `kernel.modules.read` | read-only |
| `kernel.list_my_feature_flags` | — | read-only |
| `kernel.list_plans` | `kernel.plans.read` | read-only |
| `kernel.list_sandbox_messages` | `kernel.sandboxes.read` | read-only |
| `kernel.list_sandboxes` | `kernel.sandboxes.read` | read-only |
| `kernel.list_settings` | `kernel.settings.manage` | read-only |
| `kernel.list_tenants` | `kernel.tenants.read` | read-only |
| `kernel.migrate_placements` | `kernel.tenants.operate` | writes |
| `kernel.move_tenant` | `kernel.tenants.move` | destructive |
| `kernel.my_plan` | `kernel.usage.read` | read-only |
| `kernel.navigation` | — | read-only |
| `kernel.ops_backlog` | `kernel.ops.read` | read-only |
| `kernel.remove_tenant_feature_flag` | `kernel.flags.manage` | writes |
| `kernel.remove_tenant_plan` | `kernel.plans.manage` | writes |
| `kernel.request_log` | `kernel.devtools.read` | read-only |
| `kernel.set_feature_flag_rollout` | `kernel.flags.rollout` | writes |
| `kernel.set_setting` | `kernel.settings.manage` | writes |
| `kernel.set_tenant_feature_flag` | `kernel.flags.manage` | writes |
| `kernel.set_tenant_plan` | `kernel.plans.manage` | writes |
| `kernel.test_connection` | `kernel.settings.manage` | writes |
| `kernel.update_domain` | `kernel.domains.manage` | writes |
| `kernel.update_plan` | `kernel.plans.manage` | writes |
| `kernel.verify_domain` | `kernel.domains.manage` | writes |
| `mail.delete_mail_bounce` | `mail.bounces.manage` | destructive |
| `mail.get_mail_bounce` | `mail.bounces.read` | read-only |
| `mail.get_mail_bounce_stats` | `mail.bounces.read` | read-only |
| `mail.get_mail_message` | `mail.messages.read` | read-only |
| `mail.list_mail_bounces` | `mail.bounces.read` | read-only |
| `mail.list_mail_messages` | `mail.messages.read` | read-only |
| `mail.release_mail_bounce` | `mail.bounces.manage` | writes |
| `mail.send_test_mail` | `mail.test` | writes |
| `mail.suppress_mail_address` | `mail.bounces.manage` | writes |
| `notifications.get_my_delivery_settings` | — | read-only |
| `notifications.get_template_schema` | — | read-only |
| `notifications.list_kinds` | — | read-only |
| `notifications.list_messages` | `notifications.messages.read` | read-only |
| `notifications.list_my_devices` | — | read-only |
| `notifications.list_my_inbox` | — | read-only |
| `notifications.mark_inbox_read` | — | writes |
| `notifications.preview_template` | `notifications.templates.read` or `notifications.templates.manage` | read-only |
| `notifications.retry_message` | `notifications.send` | writes |
| `notifications.send_notification` | `notifications.send` | writes |
| `notifications.set_my_delivery_settings` | — | writes |
| `notifications.update_inbox_item` | — | writes |
| `notifications.update_template_draft` | `notifications.templates.manage` | writes |
| `organizations.add_group_members` | `organizations.groups.manage` | writes |
| `organizations.change_unit_status` | `organizations.units.manage` | destructive |
| `organizations.create_group` | `organizations.groups.manage` | writes |
| `organizations.create_unit` | `organizations.units.write` | writes |
| `organizations.get_settings` | `organizations.units.read` | read-only |
| `organizations.get_unit` | `organizations.units.read` | read-only |
| `organizations.list_groups` | `organizations.units.read` | read-only |
| `organizations.list_units` | `organizations.units.read` | read-only |
| `organizations.move_unit` | `organizations.units.write` | writes |
| `organizations.remove_group_member` | `organizations.groups.manage` | writes |
| `organizations.set_setting` | `organizations.settings.write` | writes |
| `organizations.update_unit` | `organizations.units.write` | writes |
| `privacy.close_request` | `privacy.requests.manage` | writes |
| `privacy.list_breaches` | `privacy.breaches.read` | read-only |
| `privacy.list_my_consents` | — | read-only |
| `privacy.list_my_requests` | — | read-only |
| `privacy.list_purposes` | — | read-only |
| `privacy.list_requests` | `privacy.requests.read` | read-only |
| `privacy.record_breach` | `privacy.breaches.manage` | writes |
| `privacy.record_breach_notification` | `privacy.breaches.manage` | writes |
| `privacy.set_my_consent` | — | writes |
| `privacy.submit_my_request` | — | writes |
| `webhooks.get_delivery` | `webhooks.manage` | read-only |
| `webhooks.get_event_example` | `webhooks.manage` | read-only |
| `webhooks.list_attempts` | `webhooks.manage` | read-only |
| `webhooks.list_deliveries` | `webhooks.manage` | read-only |
| `webhooks.list_endpoints` | `webhooks.manage` | read-only |
| `webhooks.recover_deliveries` | `webhooks.manage` | writes |
| `webhooks.redeliver` | `webhooks.manage` | writes |
| `webhooks.send_test` | `webhooks.manage` | writes |

<!-- tools:end -->

### Commands that wait for a person

When an AI agent (an API key of kind `agent`, or an MCP / OAuth client) calls a command that deletes data, touches
money or cannot be undone — erasing or moving a tenant, replacing a role, any `DELETE` — nothing runs yet. REST answers `202` with an approval request (`x-approval: "agent"` in the OpenAPI
document marks these operations); the MCP tool answers `approval_required` and points to that REST endpoint. A person
approves or rejects it from their work inbox (`POST /api/v1/kernel/approvals/{id}/approve` | `/reject`); then the
agent sends exactly the same request again, with the same `Idempotency-Key` and the header `Autoxide-Approval: <id>`.

Who approves: a person holding one of the command's permissions, in their own signed-in session. A command that needs
no permission (an action on the caller's own data) is approved by the agent's owner. An agent never approves its
own requests. Revoking a credential and editing the caller's own small data do not wait.

## 4. Resources and prompts

Besides tools, `/mcp` offers **resources** (read-only documents: `resources/list`, `resources/read`) and **prompts** (templates for common jobs: `prompts/list`, `prompts/get`). Both follow permissions like tools: a resource is listed only to callers with its permission, and a prompt only to callers who may call every tool it leads to. A resource or prompt the caller may not use answers exactly like one that does not exist.

Every signed-in caller can read `autoxide://kernel/llms.txt` (the same text as `/llms.txt`) and `autoxide://kernel/openapi.json` (the REST contract). Prompts never call anything by themselves: they return messages that tell the model which tools to call, and the user's arguments come inside tags such as `<topic>…</topic>`, marked as data.

The resources and prompts of this version (`docs/mcp-tools.json` lists them too). The foundation modules shipped with the core declare no prompt; your own modules can add resources and prompts:

<!-- resources:start -->

| Resource | Permission | Type |
|---|---|---|
| `autoxide://kernel/modules` | `kernel.modules.read` | application/json |

<!-- resources:end -->

<!-- prompts:start -->

| Prompt | Arguments | Leads to |
|---|---|---|

<!-- prompts:end -->

## 5. Let the agent find its way: `/llms.txt`

`/llms.txt` is a public page in the [llmstxt.org](https://llmstxt.org) format: where the OpenAPI document and `/mcp` are, how to authenticate, the conventions every endpoint follows, the installed modules and the MCP prompts and resources. It is generated from the code when the server starts, so it always matches this version. Links are absolute when `AUTOXIDE_HTTP_PUBLIC_URL` is set.

<!-- example: llms-txt -->
```bash
curl -sS "$API/llms.txt"
```

Under each module, `/llms.txt` links its own OpenAPI document and MCP endpoint and names its tools. A module's OpenAPI document holds only the endpoints under `/api/v1/<module>` and the schemas they use, with the same conventions as the whole document — enough to call that module correctly without loading the rest of the API:

<!-- example: module-openapi -->
```bash
curl -sS "$API/api/v1/openapi/auth.json"
```

`/llms-full.txt` is the same page followed by every endpoint (with the permission it needs, and `[approval]` when an
agent's call waits for a person) and every MCP tool — one file to read when the agent needs the whole surface.
`/.well-known/api-catalog` (RFC 9727) is the machine-readable entry point: a linkset naming the OpenAPI document, this
overview, the API reference, the health probe and the MCP endpoint. Multi-step tasks (creating an agent key, a command
that waits for approval, handing a narrower token to a sub-agent) are described in Arazzo in `docs/arazzo.json` of the
repository.

## 6. From the quickstart to a working agent

A walk-through on your own machine, from an empty directory to an assistant that answers questions about your organization, its people and its roles. It starts from the [Quickstart](../../README.md#quickstart) (`compose.quickstart.yml`), so the server is at `http://127.0.0.1:8080`.

**1. Sign in and make a key for the assistant.** Use the administrator's password from the file the server wrote (`docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password`). Give the key only what the assistant needs — here, reading the organization units, the users, the roles and the audit log:

```bash
API=http://127.0.0.1:8080
TOKEN=$(curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"<password from the log>"}' | jq -r .data.access_token)
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Desk assistant","permissions":["organizations.units.read","auth.users.read","auth.roles.read","audit.read"],"current_password":"<password from the log>"}' \
  | jq -r .data.key
```

The key (`axk1_…`) is shown once: keep it in your password manager. Check what it may do with `curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer axk1_…"`.

**2. Connect the client.**

*Claude Desktop* takes local (stdio) servers in its configuration file (Settings → Developer → Edit Config, `claude_desktop_config.json`). The [`mcp-remote`](https://www.npmjs.com/package/mcp-remote) bridge (needs Node.js) connects it to an HTTP server with a header:

```json
{
  "mcpServers": {
    "autoxide": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://127.0.0.1:8080/mcp", "--header", "Authorization:${AUTOXIDE_AUTH}"],
      "env": { "AUTOXIDE_AUTH": "Bearer axk1_…" }
    }
  }
}
```

Restart Claude Desktop; the tools appear under the tools icon of a new chat. (`mcp-remote` speaks plain HTTP only to `localhost`; a server elsewhere needs HTTPS.)

*Cursor* talks Streamable HTTP itself. In `~/.cursor/mcp.json` (every project) or `.cursor/mcp.json` (one project — do not commit the key):

```json
{
  "mcpServers": {
    "autoxide": {
      "url": "http://127.0.0.1:8080/mcp",
      "headers": { "Authorization": "Bearer ${env:AUTOXIDE_AGENT_KEY}" }
    }
  }
}
```

Start Cursor with `AUTOXIDE_AGENT_KEY=axk1_…` in its environment, then check Settings → MCP: `autoxide` should list its tools. For a narrower assistant, connect to one module only, e.g. `http://127.0.0.1:8080/mcp/organizations`.

**3. Ask for real work.** A fresh installation has only its root unit, the administrator and the built-in roles: add units, users and roles first, over REST (`POST /api/v1/organizations/units`, `POST /api/v1/auth/users`, `POST /api/v1/auth/roles`; the API reference at `/api/docs` after setting `AUTOXIDE_HTTP_API_DOCS=true`, or your own front end). Then ask in plain words; the model picks the tools, and the client shows each call before or after it runs.

| You ask | Tools the agent calls | What you get |
|---|---|---|
| "Which branches do we have, and which ones are suspended?" | `organizations.list_units` | The units of the tree with their type and status |
| "What may someone with the role `editor` do?" | `auth.list_roles`, `auth.get_role` | The role's permissions, with their scope |
| "Who changed roles or accounts this week?" | `audit.list_entries` (module `auth`) | The audit entries, each with who did it and when |

What keeps this safe:

- The key decides: `tools/list` shows only the tools its permissions allow, and a tool can never do more than REST with the same permission. The assistant above can only read; it cannot create a user, change a role or move a unit.
- Writes are safe to retry (idempotency) and every write is in the audit log (`/api/v1/audit`), each entry carrying the id of the key (`actor_api_key_id`).
- Remove the key when you are done: `DELETE /api/v1/auth/api-keys/{id}`.

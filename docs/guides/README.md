# Guides

Task-by-task guides to the Autoxide API. Each has `curl` examples, which run as tests against every build,
and TypeScript examples with the SDK in [`sdk/typescript`](../../sdk/typescript/).

Vietnamese: [`README.vi.md`](README.vi.md).

The `curl` examples send JSON with `--json '…'`, which needs curl 7.82 or newer (`curl --version`). With an
older curl, replace `--json '…'` with `-H 'Content-Type: application/json' -H 'Accept: application/json' -d '…'`.

The examples make a fresh `Idempotency-Key` with `$(uuidgen)`. If your system has no `uuidgen` (minimal Linux
images often lack it), the header goes out empty and the API answers `idempotency_key_required`: use
`$(cat /proc/sys/kernel/random/uuid)` instead, or install `uuid-runtime` (Debian, Ubuntu) / `util-linux`.

- [Building a web app](web-app.md): CORS, the TypeScript client, tokens and refreshing, permissions, `ETag`, errors, files, live updates, which endpoint for which task, a whole `api.ts`
- [Signing in and staying signed in](authentication.md): access and refresh tokens, signing out
- [Signing in with Google, Microsoft, GitHub or OpenID Connect](oidc.md): providers per tenant, linking accounts safely
- [Syncing staff from your identity provider (SCIM 2.0)](scim.md): Entra ID, Okta and Google Workspace create, change and disable staff accounts
- [API keys for programs and AI agents](api-keys.md): least permissions, rate limit, revoking
- [Retrying safely](retries.md): `Idempotency-Key`
- [Reading long lists](pagination.md): `limit`, `cursor`, `order`
- [Reading errors](errors.md): `code`, `errors`, `Retry-After`
- [Connecting an AI agent over MCP](mcp.md): a key for the agent, client setup, the tools
- [Untrusted content: agents that data cannot steer](untrusted-content.md): `_meta` `autoxide/untrusted`, `x-autoxide-untrusted`, least permissions, approvals
- [Connecting MCP clients with OAuth sign-in](mcp-oauth.md): Claude, ChatGPT and other clients without a key, the consent page, revoking
- [Querying the API with GraphQL](graphql.md): one request for several reads, connections, errors with the REST `code`, limits
- [Receiving events in real time](realtime-events.md): Server-Sent Events, `Last-Event-ID`, limits
- [Sending events to other systems with webhooks](webhooks.md): signatures, test events, delivery history, retries and pausing, sending again, replacing the secret without downtime
- [Uploading files](files.md): one way for disk, S3 and R2 — start, send the bytes to the given address, complete; large files in parts, resuming, real-type checks
- [Mail: test mails, bounces and the suppression list](mail.md): checking delivery, why someone gets no mail, provider bounces and complaints
- [Trying changes in a sandbox](sandbox.md): a test copy of your tenant, simulated partners, a fake mailbox
- [Plans and limits for tenants](plans.md): plans as data, putting a tenant on a plan, its own levels, what a tenant sees when a limit is used up
- [Feature flags: rolling out a new feature step by step](feature-flags.md): a tenant's override, a percentage of users, the default; reading your own flags
- [Bulk import: CSV and Excel files](bulk-import.md): importers, dry runs, progress and row errors, cancelling; offering an importer in a module
- [Building a mobile or desktop app](mobile.md): SDKs, tokens and PKCE, push, offline sync, real-time events
- [Writing a provider adapter](provider-adapters.md): SMS, push or mail adapters of your own: per-tenant accounts, secrets, webhooks, testing without the network (for developers)

For developers who extend the core:

- [Your first module](first-module.md): `cargo xtask new-module --minimal`, one endpoint in under 50 lines, then one part at a time
- [Module recipes](module-recipes.md): add a field, a list, a permission, a background job, an MCP tool — each pointing to real code
- [Writing a module in your own repository](writing-a-module.md): your module and your server next to the official modules, tests on both databases, no fork
- [Moving your module to a newer Autoxide](upgrading-modules.md): reading `### Breaking (Rust)`, changing the tag, the usual compiler errors and fixes
- [The trash: soft delete in a module](trash.md): delete into a trash, restore, delete for good, the daily purge, unique values of live rows
- [Common Rust compiler errors when writing a module](rust-errors.md): nine errors from the first week, what they mean here, how to fix them (for developers)

# Guides

Task-by-task guides to the Autoxide API. Each has `curl` examples, which run as tests against every build,
and TypeScript examples with the SDK in [`sdk/typescript`](../../sdk/typescript/).

Vietnamese: [`README.vi.md`](README.vi.md).

The `curl` examples send JSON with `--json '…'`, which needs curl 7.82 or newer (`curl --version`). With an
older curl, replace `--json '…'` with `-H 'Content-Type: application/json' -H 'Accept: application/json' -d '…'`.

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
- [Uploading large files straight to storage](direct-uploads.md): signed links to S3, completing, checks
- [Uploading large files in parts (resumable)](resumable-uploads.md): upload sessions on disk or S3, resuming after a cut, completing
- [Trying changes in a sandbox](sandbox.md): a test copy of your tenant, simulated partners, bringing drafts back
- [Building a mobile or desktop app](mobile.md): SDKs, tokens and PKCE, push, offline sync, WebSocket
- [Adding blocks for pages built from blocks](page-blocks.md): declaring a block, its props, data at read time, what the AI sees (for developers)
- [Writing a provider adapter](provider-adapters.md): payment, SMS or e-invoice adapters of your own: per-tenant accounts, secrets, webhooks, testing without the network (for developers)

For developers who extend the core:

- [Your first module](first-module.md): `cargo xtask new-module --minimal`, one endpoint in under 50 lines, then one part at a time
- [Module recipes](module-recipes.md): add a field, a list, a permission, a background job, an MCP tool — each pointing to real code
- [Writing a module in your own repository](writing-a-module.md): your module and your server next to the official modules, tests on both databases, no fork
- [Moving your module to a newer Autoxide](upgrading-modules.md): reading `### Breaking (Rust)`, changing the tag, the usual compiler errors and fixes
- [Common Rust compiler errors when writing a module](rust-errors.md): nine errors from the first week, what they mean here, how to fix them (for developers)

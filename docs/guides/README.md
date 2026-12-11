# Guides

One line per guide: read it when. New here: [Getting started](../GETTING-STARTED.md).

`curl` examples run as tests against every build. `--json` needs curl 7.82+ (older: `-H 'Content-Type:
application/json' -H 'Accept: application/json' -d '…'`). Without `uuidgen`, use `$(cat /proc/sys/kernel/random/uuid)`;
an empty `Idempotency-Key` answers `idempotency_key_required`. TypeScript examples use [`sdk/typescript`](../../sdk/typescript/).

## Calling the API

| Guide | Read when |
| --- | --- |
| [web-app.md](web-app.md) | you build a browser app: CORS, the TypeScript client, tokens, `ETag`, errors, files, live updates |
| [mobile.md](mobile.md) | you build a mobile or desktop app: SDKs, PKCE, push, offline sync |
| [authentication.md](authentication.md) | you sign users in and keep them signed in (access and refresh tokens) |
| [oidc.md](oidc.md) | users sign in with Google, Microsoft, GitHub or another OpenID Connect provider |
| [scim.md](scim.md) | an identity provider (Entra ID, Okta, Google Workspace) manages staff accounts |
| [api-keys.md](api-keys.md) | a program or AI agent needs a key |
| [retries.md](retries.md) | you retry writes (`Idempotency-Key`) |
| [pagination.md](pagination.md) | you read a list (`limit`, `cursor`, `order`) |
| [errors.md](errors.md) | you handle an error (`code`, `errors`, `Retry-After`) |
| [graphql.md](graphql.md) | you want several reads in one request |
| [realtime-events.md](realtime-events.md) | a screen should update live (Server-Sent Events) |
| [webhooks.md](webhooks.md) | another system should receive events |
| [files.md](files.md) | you upload or download files |
| [mail.md](mail.md) | mail does not arrive: test mails, bounces, suppression list |
| [bulk-import.md](bulk-import.md) | you import CSV or Excel files |
| [trash.md](trash.md) | you restore deleted records, or add a trash to a module |
| [sandbox.md](sandbox.md) | you try changes on a test copy of a tenant |
| [plans.md](plans.md) | you put tenants on plans and limits |
| [feature-flags.md](feature-flags.md) | you roll out a feature to some tenants or users first |

## AI agents

| Guide | Read when |
| --- | --- |
| [mcp.md](mcp.md) | you connect an agent over MCP with a key |
| [mcp-oauth.md](mcp-oauth.md) | an MCP client (Claude, ChatGPT…) signs in with OAuth instead of a key |
| [untrusted-content.md](untrusted-content.md) | an agent reads data written by others |

## Writing modules

| Guide | Read when |
| --- | --- |
| [Writing a module](../MODULE_GUIDE.md) | you write a module: every part of the contract, in this repository or your own |
| [module-recipes.md](module-recipes.md) | you add one part: a field, a list, a permission, a job, an MCP tool |
| [provider-adapters.md](provider-adapters.md) | you connect an outside service (SMS, push, mail, a partner API) |
| [upgrading-modules.md](upgrading-modules.md) | you move your module to a newer Autoxide |
| [rust-errors.md](rust-errors.md) | the compiler stops you with a common error |
| [Module ecosystem](../MODULE_ECOSYSTEM.md) | you publish a module for others |

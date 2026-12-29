# Guides

One line per guide: read it when. New here: [Getting started](../GETTING-STARTED.md).

`curl` examples run as tests against every build; `$API` is the server's base address (for example
`http://127.0.0.1:8080`). `--json` needs curl 7.82+ (older: `-H 'Content-Type:
application/json' -H 'Accept: application/json' -d '…'`). Without `uuidgen`, use `$(cat /proc/sys/kernel/random/uuid)`;
an empty `Idempotency-Key` answers `idempotency_key_required`.
Examples sign in as `admin@example.com` (password `correct horse battery staple`), which has two-step sign-in on: the
built-in `admin` role requires it ([Getting started](../GETTING-STARTED.md#your-first-requests)). `$TOTP_SECRET` is
the secret shown when it was turned on, and `oathtool --totp -b "$TOTP_SECRET"` prints the current code; without
`oathtool`, type the 6 digits from your authenticator app. TypeScript examples use [`sdk/typescript`](../../sdk/typescript/).

## Calling the API

| Guide | Read when |
| --- | --- |
| [web-app.md](web-app.md) | you build a browser app: CORS, the TypeScript client, tokens, `ETag`, errors, files, live updates |
| [mobile.md](mobile.md) | you build a mobile or desktop app: SDKs, PKCE, push, offline sync |
| [authentication.md](authentication.md) | you sign users in and keep them signed in (access and refresh tokens) |
| [oidc.md](oidc.md) | users sign in with Google, Microsoft, GitHub or another OpenID Connect provider |
| [scim.md](scim.md) | an identity provider (Entra ID, Okta, Google Workspace) manages staff accounts |
| [api-keys.md](api-keys.md) | a program or AI agent needs a key, or a service account (a key no person owns) |
| [graphql.md](graphql.md) | you read several things in one request, or pick fields (`POST /api/v1/graphql`) |
| [errors.md](errors.md) | you handle an error (`code`, `errors`, `Retry-After`) |
| [realtime-events.md](realtime-events.md) | a screen should update live (Server-Sent Events) |
| [webhooks.md](webhooks.md) | another system should receive events |
| [files.md](files.md) | you upload or download files |
| [identity-verification.md](identity-verification.md) | the identity of accounts must be verified (VNeID, card chip, papers…), or a module asks whether it is |
| [mail.md](mail.md) | mail does not arrive: test mails, bounces, suppression list |
| [bulk-import.md](bulk-import.md) | you import CSV or Excel files |
| [bulk-export.md](bulk-export.md) | you export records to a CSV file |
| [trash.md](trash.md) | you restore deleted records, or add a trash to a module |
| [sandbox.md](sandbox.md) | you try changes on a test copy of a tenant |
| [limits.md](limits.md) | you limit how much a tenant may use |
| [feature-flags.md](feature-flags.md) | you roll out a feature to some tenants or users first |

## AI agents

| Guide | Read when |
| --- | --- |
| [mcp.md](mcp.md) | you connect an agent over MCP (API key or OAuth sign-in) |
| [untrusted-content.md](untrusted-content.md) | an agent reads data written by others |

## Writing modules

| Guide | Read when |
| --- | --- |
| [Writing a module](../MODULE_GUIDE.md) | you write a module: every part of the contract, in this repository or your own |
| [module-recipes.md](module-recipes.md) | you add one part: a field, a list, a permission, a job, an MCP tool |
| [content-scanning.md](content-scanning.md) | your module takes text or pictures from people, or you write a scanner (words, AI) that reads them |
| [provider-adapters.md](provider-adapters.md) | you connect an outside service (SMS, push, mail, a partner API) |
| [upgrading-modules.md](upgrading-modules.md) | you move your module to a newer Autoxide |
| [Module ecosystem](../MODULE_ECOSYSTEM.md) | you publish a module for others |

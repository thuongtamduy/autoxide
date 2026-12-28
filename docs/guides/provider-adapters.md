# Writing a provider adapter

An adapter connects Autoxide to one outside service (SMS, push, storage, a partner API) by implementing a contract:
`SmsSender`, `WebPushSender`, `MobilePushSender`, `Mailer` of the kernel, or a trait of a module of yours. The core
ships no SMS or push adapter; write yours in your own repository ([Writing a module](../MODULE_GUIDE.md)). Every
adapter is built the same way, so a tenant sets up any of them with the same API.

## The rules

1. **One small module crate per adapter**, depending only on the kernel (and on the module that publishes the
   contract, when it is not in the kernel).
2. **The account at the provider belongs to the tenant.** API keys, shop ids and webhook secrets are
   tenant settings in the `connection` group, never environment variables. Two tenants on one server
   use two different accounts. A tenant that has not set its account gets the error
   `provider.not_configured`; an adapter never falls back to another account.
3. **Secrets are write-only.** A secret setting is stored encrypted, is never returned by the API, and
   never appears in logs, events or errors. People set secrets over REST; the MCP tool
   `kernel.set_setting` refuses secret settings, so a secret never passes through an agent.
4. **Written from the provider's public documentation.** Do not write from memory. Put the URL of each
   page you used, and the date you read it, in the comment at the top of the module. Until the adapter
   has run against the real service, the crate description and its documentation say so: *"written
   from the provider's public documentation; not yet verified against the live service"*. Adapters are
   experimental until then.
5. **No network call inside a write transaction**, and every outbound call has a timeout.
6. **Works on SQLite and PostgreSQL**, like everything else. Most adapters have no table at all.

## 1. Declare the account

```rust
use autoxide_kernel::tenancy::{CONNECTION_GROUP, TenantSetting};

// One setting per field of the tenant's account: `<module>.connection.<kind>.<field>`.
pub(crate) const API_KEY: TenantSetting = TenantSetting::new(
    "acme.connection.api.key",
    "API key of this tenant's Acme account (Acme dashboard > Developers).",
)
.secret()
.group(CONNECTION_GROUP);

pub(crate) const SHOP_ID: TenantSetting = TenantSetting::new(
    "acme.connection.api.shop_id",
    "Shop id of this tenant's Acme account.",
)
.group(CONNECTION_GROUP);
```

Return them from `Manifest::tenant_settings`. The tenant then manages them with the API that already
exists:

| What | REST | MCP tool |
| --- | --- | --- |
| See what a connection needs and what is set | `GET /api/v1/kernel/settings?group=connection` | `kernel.list_settings` |
| Set a field | `PUT /api/v1/kernel/settings/{name}` | `kernel.set_setting` (not for secrets) |
| Remove a field | `DELETE /api/v1/kernel/settings/{name}` | `kernel.delete_setting` |
| Test the connection | `POST /api/v1/kernel/settings/{name}/test` | `kernel.test_connection` |
| See the webhook addresses | `GET /api/v1/kernel/connections/webhooks` | `kernel.list_connection_webhooks` |

All of them need the permission `kernel.settings.manage`, which is marked as sensitive. Setting or
removing a `connection` setting also needs a recent sign-in (`step_up_required` otherwise), because it
changes where money or data goes; every change is in the audit log, by name only.

A setting that holds an address chosen by the tenant must be checked when it is stored
(`.checked(…)` with `autoxide_kernel::net::check_target_url`) and the client must use
`Target::TenantChosen`, so the server only connects to public addresses.

## 2. Read the account when called

```rust
use autoxide_kernel::provider::ProviderAccounts;

// In `Module::start`:
let accounts = context.require::<ProviderAccounts>()?;

// In every trait method (the traits pass `TenantId`):
let tenant = self.accounts.tenant(tenant_id).await?;
let key = self.accounts.require(&tenant, &API_KEY).await?; // `provider.not_configured` when unset
let shop = self.accounts.get(&tenant, &SHOP_ID).await?; // optional field
```

## 3. Call the provider

```rust
use autoxide_kernel::provider::{Target, http_client, send};

let client = http_client(Duration::from_secs(15), Target::Fixed)?;
let request = client
    .post(format!("{}/v1/messages", self.base_url))
    .bearer_auth(key.as_str())
    .header("content-type", "application/json")
    .body(serde_json::to_vec(&body).map_err(Error::internal)?);
let reply = send(request, "acme", "send_message")
    .await
    .map_err(|_| errors::provider_unavailable())?;
if !reply.is_success() {
    return Err(errors::provider_rejected("…the partner's documented error code…"));
}
```

`send` logs the provider, the purpose and the HTTP status, never the address, headers or body, and
counts calls in `kernel_provider_calls_total`. The provider's own address is not a tenant setting:
declare it as an operator setting (`AUTOXIDE_<NAME>_API_URL`, with the provider's production address
as the default) so tests and sandboxes can point it elsewhere.

Send the id Autoxide gives you (`message_id`, `reference`…) as the provider's own idempotency
reference, so a retried call does not send a second message or create a second record.

Register a `ConnectionProbe` (`context.contribute::<dyn ConnectionProbe>(…)`) that makes one cheap authenticated call, so
the tenant can test the account from the settings page. Report each use with
`context.kernel::<ConnectionStatus>()?.record(…)`; the message must not contain a secret.

## 4. Receive webhooks

Every tenant has its own address at your module, and it cannot be guessed. Declare the webhook; do not write a route. The
kernel limits the size and the rate, finds the tenant, stores each notification once, follows the tenant through a split or a
merge, and never logs the body. You write how to check a request and what to store.

```rust
use autoxide_kernel::inbound::{
    InboundAnswer, InboundCheck, InboundReceiver, InboundRequest, InboundWebhook,
};
use autoxide_kernel::secret::{constant_time_eq, hex, hmac_sha256};

const EVENTS: InboundWebhook = InboundWebhook::new(
    "acme.connection.api",
    "/api/v1/acme/webhooks/events", // served as `…/events/{token}`
    "Paste into Acme dashboard > Webhooks > Endpoint URL.",
)
.max_bytes(64 * 1024); // the provider's documented maximum

// In `Module::start`: the tenant then finds its address in `GET /api/v1/kernel/connections/webhooks`.
context.inbound_webhook(EVENTS, Arc::new(Events { accounts }))?;

#[autoxide_kernel::async_trait]
impl InboundReceiver for Events {
    async fn check(&self, tenant: &TenantContext, request: &InboundRequest) -> Result<InboundCheck, Error> {
        // Unset: `provider.not_configured`, which the kernel takes as "not this tenant".
        let secret = self.accounts.require(tenant, &WEBHOOK_SECRET).await?;
        let wanted = hex(&hmac_sha256(secret.as_str().as_bytes(), request.body())); // the RAW body
        let given = request.headers().get("x-acme-signature").unwrap_or_default();
        if !constant_time_eq(wanted.as_bytes(), given.as_bytes()) {
            return Ok(InboundCheck::Refused);
        }
        Ok(InboundCheck::Delivery(request.json::<Event>()?.id)) // the provider's own id
    }

    async fn receive(&self, tenant: &TenantContext, transaction: &TenantTx, request: &InboundRequest)
        -> Result<InboundAnswer, Error> {
        // Store it, or queue a job, through `transaction`. No network call. Runs once for each id.
        Ok(InboundAnswer::json(200, r#"{"received":true}"#)) // what the partner's documentation asks for
    }
}
```

- **Check first**, in constant time, on the raw body. The address alone proves nothing: a provider that offers no signature or
  key at all cannot be connected safely.
- **The id is the provider's** (`event_id`, `transaction_id`), the same each time it sends the notification. One already
  received gets the first answer again, for 30 days (`REMEMBERED_DAYS`). It is remembered per address: when a tenant may paste a
  second address for the same account (after a merge), also keep the provider's id unique in your own table. When the provider
  signs the time of sending, refuse an old one in `check`.
- **After a split** both tenants may hold the same secret, and the tenant that issued the address is asked first. When the
  request is about a record you have, look for it and answer `Refused` where it is not: the kernel then asks the other tenant.
- **Settings do not travel** in a split or a merge (the plan names the partner accounts). Until the receiving tenant sets the
  provider's secret, the provider gets `503 inbound.not_accepted` and sends again. One tenant holds one account per connection:
  after merging two tenants with an account each, move the second one's webhook to the first at the provider.
- **Which address was called**: `request.issued_by()`, the tenant the address was made for. After a merge the addresses of both
  tenants lead to the receiving one.
  - One account per tenant, as above, and ids no other account of that provider uses: you do not need it. Keep the provider's
    id unique on its own.
  - Accounts that may number their records alike, or a module that keeps the secrets of several accounts itself: store it with
    each record, unique together with the provider's id. On its own the id would refuse the merge of two tenants that hold the
    same one. Then do not move an account's webhook to another address: its notifications would look like another account's.
  - For a record you make yourself before the provider answers, store the tenant of the address the provider has, which after a
    split may be the tenant the branch left.
  - `issued_by()` may be another tenant: never show it to people.
- **Errors make the provider send again**; a success is always `2xx`. `refusal()` replaces the `401` of a refused request for a
  provider that expects its own wording.
- A handshake or a test ping: `InboundCheck::Answer`. Notifications in the query string: `also_get()`.
- The path is part of the addresses tenants pasted: never change it.

Some providers want the address in every request (an `ipnUrl`, a `CallbackUrl`): `InboundWebhooks::url(&tenant, &EVENTS)`, from
`context.require::<InboundWebhooks>()`. It is built from `AUTOXIDE_HTTP_PUBLIC_URL` and fails with `public_url_missing` when
that is not set. Never build it from the `Host` header of a request.

### Sandbox accounts

A provider's test account usually works only against the provider's sandbox address. When the provider
has one, declare a tenant setting `<module>.connection.<kind>.environment` checked with
`Environment::check` (`production`, the default, or `sandbox`), and two operator settings,
`AUTOXIDE_<NAME>_API_URL` and `AUTOXIDE_<NAME>_SANDBOX_API_URL`. The tenant chooses between the two
fixed addresses with `Environment::pick`; it never types an address. A kernel sandbox tenant never
reaches a real adapter at all: the kernel gives it the simulated partners.

## 5. Test without the network

`FakeProviderServer` is in the test kit's experimental tier: declare
`autoxide-testkit = { …, features = ["unstable"] }` in `[dev-dependencies]`.

```rust
use autoxide_testkit::{FakeProviderServer, TestApp, TestDatabase};

let server = FakeProviderServer::start().await.unwrap();
server.reply("POST", "/v1/messages", 200, json!({"id": "A1"}));
let app = TestApp::builder(test)
    .setting("AUTOXIDE_ACME_API_URL", server.url())
    .tenant("one")
    .tenant("two")
    // …
    .module(crate::module())
    .build()
    .await
    .unwrap();
// …each tenant sets its own account, call the adapter, then:
let seen = server.take_requests();
assert_eq!(seen[0].header("authorization"), Some("Bearer key-of-one"));
```

Test, on both databases: the request the provider's documentation describes (path, headers,
signature, body), the documented error answers, a webhook with a wrong signature, the same webhook
twice, and two tenants with two accounts that never mix.

## 6. Register and document

- Register the adapter with `.module(…)` before the module that uses the contract.
- `Manifest::stability(Stability::Experimental)` until it has run against the real service; `Manifest::depends_on`
  for what `start` requires.
- Tests that need the using module go in your server's tests (a module's tests may not call another `module()`).
- Say how to turn it on (`AUTOXIDE_MODULES=official,<name>`); translate every error code in `locales/vi.json`; for a
  compliance feature, record the legal basis (document, article, date in force).

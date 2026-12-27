- **Modules in your own repository**: check these when you move to the new tag.
  - `autoxide_kernel::unstable::module::LaterContributions` is now `autoxide_kernel::module::LaterContributions`.
  - Remove `features = ["testing"]` from `autoxide-notifications`: its `api::testing` is always there.
  - Receiving webhooks: replace `WebhookEndpoint`, `register_webhook`, `resolve_webhook` and your own receiving route with
    `context.inbound_webhook(…)` ([how](/docs/guides/provider-adapters.md#4-receive-webhooks)). Keep the same path, and the
    addresses tenants pasted at their provider keep working. Drop your own table of received ids: the kernel remembers them.
  - `hmac_sha256`, `hex` and `constant_time_eq` are now in `autoxide_kernel::secret`.
  - A fake of `autoxide_files::api::Files` implements `public_now`.
  - A trait taken with `context.later::<dyn …>()`: call `for_tenant(&tenant)` instead of `get()` when a tenant whose plan lacks
    the other module must not get it. `get()` still ignores plans.
  - Implement `PersonalData::people` when your module holds data about users: the nightly sweep of `privacy` asks it whose data
    is still there, and erases what belongs to accounts that no longer exist anywhere.
  - In a test with `auth` and `privacy`, create a real account (`autoxide_auth::api::Accounts`) for every person whose data must
    still be there after the jobs run: a principal without an account now counts as deleted for **every** module that implements
    `PersonalData::people`, not only for `privacy`.
  - A client that looks for the error codes `provider.webhook_unknown` or `files.evidence_unavailable`: they are now
    `inbound.webhook_unknown` and `files.not_running`.

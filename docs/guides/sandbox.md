# Trying changes in a sandbox

A sandbox is a test copy of your tenant. Change roles, templates or settings there, try
notifications and webhooks without touching real people or real partners, then bring what you
like back as **drafts**. Sandboxes exist when the server runs several tenants
(`AUTOXIDE_TENANCY_MODE=multi`).

Vietnamese: [`sandbox.vi.md`](sandbox.vi.md).

## Create a sandbox

You need `kernel.sandboxes.manage` in your tenant. A tenant keeps one sandbox at a time, unless its
plan sets the limit `kernel.sandboxes` higher (plans come from a module of your own; the core ships none).

```bash
TENANT=$(curl -sS "$API/api/v1/kernel/tenant" -H "Authorization: Bearer $TOKEN" | jq -r .data.id)
curl -sS "$API/api/v1/kernel/tenants/$TENANT/sandboxes" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(openssl rand -hex 16)" \
  --json '{"name": "Try the new theme", "role_id": null}'
```

The answer is `201` with the sandbox (`status: "provisioning"`) and `job_id`. Follow the job at
`GET /api/v1/kernel/jobs/{job_id}`; when it is done the sandbox is `active`.

**What is copied:** settings that are not secret, roles, the notification templates in use, and what
your own modules copy. **What is never copied:** users, notifications, private files, secrets and
partner connection details, domains, API keys.

## Work inside it

Holders of `role_id` in your tenant (the `admin` role by default) enter the sandbox with one header;
there is no separate account:

```bash
curl -sS "$API/api/v1/kernel/tenant" \
  -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

Send the header with **every** call, the public ones too: without a sign-in it is the header that picks
the tenant. The sandbox's slug works there as well as its id.

Every answer from a sandbox carries `Autoxide-Sandbox: true` and `X-Robots-Tag: noindex, nofollow`.

Inside a sandbox:

- **Partners are always simulated.** The kernel hands modules simulated partners instead of the real
  ones (payment, e-invoice, SMS, identity checks…): nothing reaches a bank, a carrier, a tax provider or
  an SMS gateway, whatever your tenant has set up. These results are never legal evidence.
- **Mail** reaches only the verified e-mail of staff who may enter the sandbox. Mail to anyone else is
  kept, not sent.
- **Webhooks** go only to URLs that start with a prefix in the tenant setting
  `kernel.sandbox.webhook_urls` (set it inside the sandbox; empty by default). Other deliveries get
  the status `sandboxed`. The signed body of every delivery has `"sandbox": true` when it comes from a
  sandbox (`false` otherwise), so your receiver can tell test data from real data: check the signature,
  then the field. Deliveries from a sandbox also carry the header `Autoxide-Sandbox: true`, handy for
  routing, but the header is not signed — do not trust it alone.

Everything kept back is listed in the sandbox message box:

```bash
curl -sS "$API/api/v1/kernel/sandbox/messages?channel=mail" \
  -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

## Bring changes back

From your real tenant (without `Autoxide-Tenant`), promote records of the sandbox. List the kinds
with `GET /api/v1/kernel/sandboxes/promotable`: a module declares the kinds it can promote
(`Manifest::promotable`); the foundation modules shipped with the core declare none, so the list holds
the kinds of your own modules.

```bash
curl -sS "$API/api/v1/kernel/sandboxes/$SANDBOX/promote" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(openssl rand -hex 16)" \
  --json '{"items": [{"kind": "<a kind from the list>", "id": "'"$RECORD"'"}]}'
```

Each record gets an outcome:

| Outcome | Meaning |
| --- | --- |
| `created_draft` | A new draft in your tenant (the record was made in the sandbox) |
| `updated_draft` | The draft of the original was replaced; what is live is unchanged until you publish |
| `unchanged` | Already promoted with the same content |
| `conflict` | A slug, name or code is taken in your tenant; see `conflict.field` |

Nothing is published or enabled for you, and you need the permission of the module too (the
one that lets you write that kind of record). Agents do the same with the MCP tools `kernel.list_promotable` and
`kernel.promote_sandbox`.

## Extend or delete

`POST /api/v1/kernel/sandboxes/{id}/extend` gives it another `AUTOXIDE_TENANCY_SANDBOX_DAYS` days
(30 by default) from now. `DELETE /api/v1/kernel/sandboxes/{id}` deletes it and everything tried in
it at once; promote first what you want to keep.

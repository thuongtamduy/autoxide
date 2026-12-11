# Sandboxes

Read when: trying roles, templates, settings, notifications or webhooks on a test copy of a tenant.

## Rules

- Needs `AUTOXIDE_TENANCY_MODE=multi` and `kernel.sandboxes.manage`. One sandbox per tenant unless the plan raises
  `kernel.sandboxes` ([plans](plans.md)).
- **Create:** `POST /api/v1/kernel/tenants/{tenant}/sandboxes` → `201`, `status: "provisioning"` and a `job_id`
  (follow `GET /api/v1/kernel/jobs/{job_id}`; done = `active`).
- **Copied:** non-secret settings, roles, notification templates in use, what your modules copy. **Never copied:**
  users, notifications, private files, secrets and partner connection details, domains, API keys.
- **Enter:** no separate account. Holders of `role_id` in the real tenant (default: `admin`) send
  `Autoxide-Tenant: <sandbox id or slug>` on **every** call, public ones too.
- Every answer carries `Autoxide-Sandbox: true` and `X-Robots-Tag: noindex, nofollow`.
- **Partners are always simulated** (SMS, web push, mobile push, mail); results are never legal evidence.
- **Mail** reaches only the verified email of staff who may enter; the rest is kept, not sent.
- **Webhooks** go only to URLs starting with a prefix in the tenant setting `kernel.sandbox.webhook_urls` (set inside
  the sandbox; empty by default); others get status `sandboxed`. The **signed** body has `"sandbox": true|false` —
  check the signature, then the field. The `Autoxide-Sandbox` delivery header is not signed: don't trust it alone.
- Kept-back messages: `GET /api/v1/kernel/sandbox/messages?channel=sms|push|mail|webhook`.
- `POST /api/v1/kernel/sandboxes/{id}/extend` adds `AUTOXIDE_TENANCY_SANDBOX_DAYS` from now;
  `DELETE /api/v1/kernel/sandboxes/{id}` deletes it and everything in it.

## Example

```bash
TENANT=$(curl -sS "$API/api/v1/kernel/tenant" -H "Authorization: Bearer $TOKEN" | jq -r .data.id)
SANDBOX=$(curl -sS "$API/api/v1/kernel/tenants/$TENANT/sandboxes" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name": "Try the new theme", "role_id": null}' | jq -r .data.id)
curl -sS "$API/api/v1/kernel/sandbox/messages?channel=mail" \
  -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

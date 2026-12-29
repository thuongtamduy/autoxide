# Sandboxes

Read when: trying roles, templates, settings, notifications or webhooks on a test copy of a tenant.

## Rules

- Needs `AUTOXIDE_TENANCY_MODE=multi` and `kernel.sandboxes.manage`. One sandbox per tenant unless its
  limit `kernel.sandboxes` is higher ([limits](limits.md)).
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
- Kept-back messages: `GET /api/v1/kernel/sandbox/messages?channel=sms|push|mail|webhook`. A kept-back webhook whose
  event carries personal data holds only `delivery_id`: read it at `GET /api/v1/webhooks/deliveries/{id}`.
- `POST /api/v1/kernel/sandboxes/{id}/extend` adds `AUTOXIDE_TENANCY_SANDBOX_DAYS` from now;
  `DELETE /api/v1/kernel/sandboxes/{id}` deletes it and everything in it.

## Example

Runs in order on a multi-tenant installation with a tenant `shop` whose admin is `admin@example.com`. Each `# save:`
line names a value the later steps use: copy that field from the response (or `jq`, e.g.
`TOKEN=$(curl … | jq -r .data.access_token)`). Wait for the copy job to finish before the sandbox is entered.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" -H "Autoxide-Tenant: shop" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" -H "Autoxide-Tenant: shop" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

<!-- example: my-tenant -->
```bash
curl -sS "$API/api/v1/kernel/tenant" -H "Authorization: Bearer $TOKEN"
# save: TENANT=.data.id
```

<!-- example: create-sandbox -->
```bash
curl -sS "$API/api/v1/kernel/tenants/$TENANT/sandboxes" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name": "Try the new theme", "role_id": null}'
# expect: 201
# save: SANDBOX=.data.id
# save: JOB=.data.job_id
```

<!-- example: copy-job -->
```bash
curl -sS "$API/api/v1/kernel/jobs/$JOB" -H "Authorization: Bearer $TOKEN"
```

<!-- example: enter-sandbox -->
```bash
curl -sS "$API/api/v1/kernel/tenant" -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

<!-- example: sandbox-mail -->
```bash
curl -sS "$API/api/v1/kernel/sandbox/messages?channel=mail" \
  -H "Authorization: Bearer $TOKEN" -H "Autoxide-Tenant: $SANDBOX"
```

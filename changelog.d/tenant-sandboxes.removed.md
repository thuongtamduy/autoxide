- Sandboxes: test copies of a tenant. To try something out, use a second installation, or a tenant made for it with your providers' test
  accounts (the setting that chooses `production` or `sandbox` at a provider stays).
  - REST `/api/v1/kernel/tenants/{id}/sandboxes`, `/api/v1/kernel/sandboxes/{id}`, `/api/v1/kernel/sandboxes/{id}/extend` and
    `/api/v1/kernel/sandbox/messages`.
  - MCP tools `kernel.create_sandbox`, `kernel.list_sandboxes`, `kernel.extend_sandbox`, `kernel.delete_sandbox` and
    `kernel.list_sandbox_messages`.
  - Permissions `kernel.sandboxes.read` and `kernel.sandboxes.manage`, the plan limit `kernel.sandboxes`, the settings
    `AUTOXIDE_TENANCY_SANDBOX_DAYS` and `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`, the tenant setting `kernel.sandbox.webhook_urls`.
  - The response header `Autoxide-Sandbox`, the field `sandbox` in the body of a webhook, the delivery status `sandboxed`.
  - Events `kernel.sandbox_created`, `kernel.sandbox_extended` and `kernel.sandbox_deleted`, and the error codes `tenancy.sandbox_*`.
  - The tables `kernel_sandbox_links` and `kernel_sandbox_messages`, and the columns of `kernel_tenants` about sandboxes.
- **Breaking (Rust), for modules in their own repository.** Delete what the module does for sandboxes:
  `unstable::tenancy::sandbox` (`SandboxCopy`, `SandboxRecipients` and the rest), `unstable::tenancy::{TenantSandboxes, Sandbox, NewSandbox,
  TenantKind, SANDBOXES_LIMIT, SANDBOXES_MANAGE, SANDBOXES_READ}`, `TenantContext::{is_sandbox, sandbox_of, sandbox_expires_at,
  with_sandbox_of}`.

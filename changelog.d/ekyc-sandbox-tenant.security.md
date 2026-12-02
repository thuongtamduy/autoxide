- Kernel: the sandbox wrapper around identity verification (eKYC) providers returned a fake `Verified` outcome
  for any provider reference starting with `sandbox:`, without checking that the tenant was a sandbox. A real
  tenant could therefore get a fake verified identity if such a reference ever reached `fetch` (for example from a
  stale attempt row and a provider callback carrying that reference). `IdentityVerifier::fetch` now takes the tenant
  (`fetch(&self, tenant: TenantId, provider_reference: &str)`); the wrapper answers with a fake outcome only for a
  sandbox tenant, and a real tenant always reaches the real provider. A sandbox no longer reaches the real provider
  either, whatever the reference (before, a reference without the prefix was sent to it). Identity provider
  connectors must add the `tenant` parameter.

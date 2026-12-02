- Sandbox partner guard: in multi-tenant mode a partner call (payment, SMS, eKYC, e-invoice…) for a
  tenant missing from the registry, such as a leftover job of a deleted sandbox, is refused with
  `tenant_not_found` instead of reaching the real partner.

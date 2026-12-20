- Tenant merge: the freeze step checks unique and reference conflicts again once both tenants stopped taking writes. A
  row the receiving tenant wrote after the plan that collides with a row going now stops the run (both tenants are served
  again) instead of leaving it retrying the verify step with both tenants unavailable.

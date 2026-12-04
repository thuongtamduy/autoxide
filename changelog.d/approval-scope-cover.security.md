- Approving an AI agent's command now compares scopes correctly: an `own` grant means the agent owner's records at
  every unit, so another person's `own` or `unit` grant at the same unit no longer covers it; a `subtree` grant at
  the tenant's root covers a tenant-wide agent, and several narrow grants that together cover a branch are enough.
- Narrowing a caller to a snapshot (`bounded_by`) no longer keeps an `own` grant the snapshot only covers by unit.
- A role activation is checked against what the approver held when approving (the tenant's guardrail and their
  membership conditions applied), not rebuilt later outside the request.
- A SCIM group mapping can only be set by someone who can give the role with their lasting permissions, not through
  an activated eligible role.

- `Autoxide-Approval` may name several approval requests, comma-separated: an AI agent calling a command that also
  needs a second person names the agent approval and the second person's; while the command waits for the second
  person, the agent approval is not used up. Modules read the other requests with `NamedApprovals`, pass them to
  `SecondPersonCheck::approvals` and answer a pending run with `waiting`.
- The `conflicts` warning on saving a role never counts a permission the role denies, and its `reason` follows
  `Accept-Language`.

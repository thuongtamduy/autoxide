- Kernel: a job a person started (such as an import) can do an action that needs a recent sign-in only if their
  sign-in was recent when they started it (403 `step_up_not_at_start` otherwise). Revoking a share of a record that
  offline apps sync now writes a change row, so devices fenced to a unit still drop the record.
- Kernel: jobs queued before this version carry no record of a recent sign-in and are refused an action that needs one
  (`step_up_not_at_start`); start them again. API keys and OAuth clients can no longer do any action a service guards
  with a recent sign-in (`step_up_not_delegable`), even when the tenant turned re-confirmation off.

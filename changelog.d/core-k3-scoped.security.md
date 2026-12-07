- `Principal::is_session()` is false for an automation rule (`Credential::Automation`) and for work running later
  from a `PrincipalSnapshot` (`Credential::Job`), so actions reserved to a person's own sign-in session refuse them.
- A write refused with a challenge the caller answers and retries — `step_up_required` (a recent sign-in) or an OAuth
  `insufficient_scope` — is no longer kept under its `Idempotency-Key`: after signing in again, the same key runs it.

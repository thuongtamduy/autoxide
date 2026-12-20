- Kernel: an action that needs a recent sign-in (`Principal::require_fresh`, e.g. turning off a tenant's step-up,
  `kernel.data.export`) is refused with 403 `step_up_not_delegable` for an API key or OAuth client, also when the
  tenant turned step-up off and in jobs they started; an agent command a person approved (`x-approval`) still works.

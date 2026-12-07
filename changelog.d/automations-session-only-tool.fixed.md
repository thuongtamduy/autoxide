- Module `automations`: a rule can no longer use a tool reserved to a person's own sign-in session (such as creating
  an API key). Saving such a rule answers 422 (`automations.session_only` on the action), the action catalog leaves the
  tool out, and a run checks tools as the rule — before, the rule saved fine and then failed on every run.

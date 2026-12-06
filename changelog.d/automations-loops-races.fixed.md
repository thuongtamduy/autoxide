- `automations`: the `automations.run_failed` event now carries the run that failed, so a rule that listens to it no
  longer starts itself again each time it fails (it used to loop until the hourly limit paused it), and chains of
  rules count their depth through it.
- `automations`: approving and rejecting the same waiting step at the same time no longer both succeed; one of them
  gets `automations.run_state`.
- `automations`: scheduled rules of a tenant that cannot be opened (removed, suspended) and rules whose stored
  trigger can no longer be read (now paused with `status_reason` `trigger_invalid`) no longer stay at the head of the scheduler's batch and starve every other
  scheduled rule of the database.

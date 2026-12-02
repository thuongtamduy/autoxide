- `Background::kept_for` (the task's `ttlMs`) and `Background::failed_when` (a flag that fails the task
  while the work's state still says it is running); the server refuses to start when a background
  tool's status or cancel tool is deprecated but the tool itself is not.

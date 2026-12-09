- **Breaking:** `autoxide serve` no longer starts when the database holds rows of a module that is not selected
  (before, it only logged a warning), nor when it cannot check (a database error, or a placement it cannot reach);
  `autoxide doctor` reports `modules_turned_off` as failed. To keep such a module off on purpose, name it with a
  minus, e.g. `AUTOXIDE_MODULES=official,-newsletter`.

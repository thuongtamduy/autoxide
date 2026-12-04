- Kernel: `DirectUploads::find` and `DirectUploads::expired` take any read handle of `db` (`read_latest()`
  included) instead of an `Executor`; modules `files` and `media` read an upload attempt with `read_latest()`
  instead of opening a write transaction only to read it.
- Kernel: on Postgres with a read replica, each `read_latest()` statement runs in a single `BEGIN READ ONLY`
  (three round trips instead of four).

- A command of a signed-in caller sent with an `Idempotency-Key` while the tenant is suspended never runs without the key
  being recorded, even when the tenant is made active again at that very moment: it is refused as before, and sending
  it again with the same key runs it once.
- A command sent with an `Idempotency-Key` that committed its change and then failed with a server error (the database too
  busy to read the answer back, for example) no longer runs a second time when it is sent again with the same key: the
  answer is `409 idempotency_result_unknown`, over REST and MCP. One that failed before it wrote anything still runs.
- Opening a SQLite database that does not answer in time blames another process for holding the write lock only when one
  does. Otherwise the message names what may be wrong: a lock released just then, the disk, or an overloaded machine.
- `autoxide migrate down` warns that `migrate up` would refuse the database only when it would. When the database fails
  during that check, the warning says that it could not be checked, and why.

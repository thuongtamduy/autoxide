- Splitting a tenant into the control database (placement `main`) no longer hangs on SQLite: the switch step read
  the branch's units through the write connection that its own transaction was holding.

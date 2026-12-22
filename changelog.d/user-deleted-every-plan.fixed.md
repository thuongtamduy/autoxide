- A deleted account (`auth.user_deleted`) reaches every module that listens, also when the tenant's plan does not include
  the module or is read-only: the event used to be skipped, so the person's data stayed in that module's tables.

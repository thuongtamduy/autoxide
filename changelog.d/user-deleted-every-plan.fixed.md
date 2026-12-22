- A deleted account (`auth.user_deleted`) reaches every module that subscribes to it by name, also when the tenant's plan
  does not include the module or is read-only: the event used to be skipped, so the person's data stayed in that module.
  A person without an account is erased through `privacy::SubjectData`, which asks every module whatever the plan.

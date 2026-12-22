- A deleted account (`auth.user_deleted`) or an erased person (`privacy.subject_erased`) reaches every module that
  subscribes to it by name, also when the tenant's plan does not include the module or is read-only: the event used to be
  skipped, so the person's data stayed in that module.

- `auth`: the permissions the kernel rebuilds for a person without their session (background jobs and automation rules
  acting for them, and checks of another person such as mentions, assignment and webhook delivery) now read their
  account, roles and second factor from the latest committed data, not from a read replica that may lag: disabling an
  account, removing a role or removing two-step sign-in takes effect at once.

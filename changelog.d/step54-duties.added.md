- Kernel: separation of duties. Modules declare pairs of permissions one person should not hold together
  (`Manifest::conflicts`; saving a role that holds both returns `conflicts` as a warning) and commands that need a
  second person (`Manifest::dual_control`, checked with `autoxide_kernel::unstable::approvals::second_person`).
  Per-tenant thresholds with an effective date: `GET /api/v1/kernel/dual-control`,
  `PUT /api/v1/kernel/dual-control/thresholds`.

- Dropping a running program (a CLI command, a test app) frees every module service, the database registry and
  every placement pool; before, module services and the kernel's shared registries held each other alive until the
  process ended, keeping connections to every placement open. Every CLI command now closes its connections with
  `Runtime::close`, placements included.

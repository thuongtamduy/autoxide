- Test kit: `TestApp::split_tenant` and `merge_tenant` keep delivering events and running due jobs while the run waits for
  them, as the workers of a server do. Before, work falling due after the run was planned (a delayed job on a slow
  machine) made it fail with `tenancy.relocation_drain_timeout`.

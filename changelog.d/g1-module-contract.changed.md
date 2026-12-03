- Module authors: calling `StartContext::routes` a second time with a route (path and method, or a path the router
  cannot hold next to an earlier one) or a webhook name that collides is a startup error naming the collision,
  instead of a crash when the router is built; `Routes::merge` keeps the webhooks of the merged routes.
  Contributing `dyn TenantSeed`, `dyn SampleData` or `dyn SandboxCopy` twice from one module is a startup error.

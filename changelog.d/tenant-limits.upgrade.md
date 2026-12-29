- **Limits per tenant instead of plans.** After the upgrade every module and feature is on for every tenant. A migration turns
  plans into limit levels: the default plan's levels become the default ones, and a tenant on another plan keeps exactly the
  levels it had. The upgrade stops before it changes anything, and names the plans (in one list with what other removed features left), in two
  cases; fix them on the previous version, then upgrade again.

  **A plan leaves out a module or a feature** and applies to a tenant (a suspended one counts too; a deleted or merged one
  does not):
  1. for each tenant that must not get what its plan left out (a customer who has not paid, say), suspend it
     (`autoxide tenant suspend <tenant>`), or, when only `auth.api_keys` was left out, revoke its API keys: those issued
     earlier would work again (it can create new ones after the upgrade);
  2. set `modules` and `features` of the named plans to `["*"]` (`PATCH /api/v1/kernel/plans/{plan}`).

  **A plan has no level for a limit that the default plan has**, and "no level" does not mean "unlimited" there: the server's
  configuration decided (`kernel.api_rate_per_minute`, `mail.rate_per_minute`, `mail.rate_per_hour`), or the limit belongs to
  a module that is not in this repository. Add that level to the named plan: a number, or `null` for no limit.
  `PATCH` replaces the whole `limits` map, so send the levels the plan already has too. When no installed module declares the
  limit any more, take it out of the default plan instead.

  No data of a module that was off is deleted. Its jobs run and its pages answer again; events it missed are not
  delivered later. A suspended tenant gets every module when it is resumed. A default plan that no tenant is on yet does not
  stop the upgrade: tenants created later get every module, whatever that plan left out.
- **Stop every 0.9 server and worker before upgrading; no rolling update to this release.** The migration drops the plan tables,
  and a 0.9 server still running answers `500` to tenants within `AUTOXIDE_TENANCY_CACHE_SECONDS` (default 10).
- Levels of `kernel.sandboxes` are dropped: there are no sandboxes any more.
- An outside billing module (one that publishes `dyn Entitlements`) is not seen by that check: the modules and features it
  withheld, and the tenants it held read-only, are open after the upgrade. Suspend those tenants, or set them read-only
  (`autoxide tenant read-only <tenant>`), before upgrading. Plans left in the
  kernel from before that module still count: start the previous version without it to change them.
- Roles and API keys of your own that hold `kernel.plans.read` or `kernel.plans.manage`: give them `kernel.limits.read` or
  `kernel.limits.manage`. A role that **denies** one of the old names denies the new one after the upgrade; nothing to do. A tenant setting
  `auth.step_up_permissions` that lists `kernel.plans.read`: list `kernel.limits.read` instead (`kernel.limits.manage` always asks for a
  confirmation). Webhooks and handlers of `kernel.plan_changed` / `kernel.tenant_plan_changed`: subscribe to
  `kernel.limits_changed`. Remove `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` from the configuration.
- Rolling back builds one plan with every module and feature that carries the current levels; the plans of before are not
  restored.

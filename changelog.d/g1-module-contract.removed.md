- Module authors (breaking): the `Module` trait now has only `manifest` (required), `configure`, `start` and
  `dormant`. The old declaration functions (`name`, `permissions`, `events`, `migrations`, `routes`, `endpoints`,
  `tools`, `subscriptions`, `jobs`, `seed_tenant`, `sample_data`, `sandbox_copy`…) are gone: declare static things
  with `Manifest` and register what needs your service on `StartContext` in `start` (table in
  `docs/MODULE_GUIDE.md`). `Relocation::on_switch` is gone too: contribute `dyn SwitchHook` in `start`.
- Module authors (breaking): the old getters and registrations of `StartContext` (`outbox()`, `jobs()`,
  `sync_log()`, `entitlements()`…, `personal_data(…)`, `work_source(…)`, `summary_metric(…)`…) are gone: use
  `context.kernel::<Outbox>()?` and `context.contribute::<dyn PersonalData>(…)?`. The public aliases
  `module::MigrationsFn` / `UpgradesFn` are gone; `Manifest::migrations` / `upgrades` take any closure.

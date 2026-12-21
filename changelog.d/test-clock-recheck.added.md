- Kernel: `Timestamp::now()` is the single source of the current time; in tests it reads the test's clock. Test kit:
  `TestDatabase::clock()` / `TestApp::clock()` (`TestClock`: `set`, `advance`, `now`) move time for services,
  handlers and jobs (`run_at`) of one test without waiting; tests running in parallel keep their own clock.
- Kernel: stable API to check again, when work queued for a person runs, that they may still do it:
  `StartContext::recheck()` gives an `access::Recheck`; `PrincipalSnapshot::recheck(&tenant, &recheck, Rights, needs)`
  returns the person as they may act now, or 403 `permission_revoked` / `credential_revoked` / `actor_revoked`
  (`access::{Recheck, Rights, ACTOR_REVOKED, CREDENTIAL_REVOKED, PERMISSION_REVOKED}`).

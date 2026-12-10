- `POST /api/v1/me/can` no longer returns `upgrade_to`: plan codes are the platform's internal names, not something
  every signed-in user may see. The Rust contract `Entitlements::plans_offering` and `PlanNeed` are gone with it.

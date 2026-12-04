- Auth: giving high-risk access now needs a recent sign-in (step-up, `step_up_required` naming
  `auth.roles.grant`): giving a role that is `admin` or holds a `destructive`, `money`, `sensitive_data` or
  tenant-marked permission (or the approver permission of a two-person command) — through user roles, memberships
  (also as eligible), invitations, role edits (even of a role nobody holds yet) and activation rules — and taking
  away or deleting a role that bans such a permission. Sharing a record with a sensitive permission also asks.
  Per-unit settings that loosen two-person controls (`catalog.price_change_requires_second_person`,
  `orders.cash_variance_approval_minor`) need step-up to change. Approving any agent command needs step-up, as do
  setting another user's first password, turning off their two-step sign-in, enabling a disabled account, creating a webhook endpoint or changing its `url` /
  `events` (`webhooks.manage` is now `sensitive_data`), changing
  `kernel.public_url` or a mail-link / domain setting (`auth.link.*`, `auth.passkey_rp_id`) and moving an organization unit while two-person settings exist. Automation-rule steps calling
  a `money`, `destructive` or tenant-marked tool wait for approval on every run. With
  `auth.api_keys.require_approval` on, a key made by an approver works at once only from a session that passes
  step-up; otherwise it waits for approval. `catalog.prices.approve` is now a `money` permission.

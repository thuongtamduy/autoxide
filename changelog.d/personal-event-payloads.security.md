- Events whose payload carries personal data declare `EventInfo::personal(<module>.read_personal)`: subscribing a
  webhook endpoint to such an event (directly or through `*`) also needs that permission at the endpoint's unit, a
  unit endpoint stops receiving it when its owner loses the permission, and the event is never pushed through the
  real-time stream. `GET /api/v1/kernel/modules` lists it as `personal_permission`. Module `auth` marks its events
  that carry an email (`auth.user_created`, `auth.user_updated`, `auth.email_*`, `auth.invitation_created`,
  `auth.invitation_revoked`) with `auth.read_personal`.

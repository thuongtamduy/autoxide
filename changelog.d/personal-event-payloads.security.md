- Events whose payload carries personal data declare `EventInfo::personal(<module>.read_personal)`: subscribing a
  webhook endpoint to such an event (directly or through `*`) or saving an automation rule triggered by it also needs
  that permission (`EventInfo::reader_permissions`). At delivery an endpoint whose owner (for a tenant-wide endpoint:
  the person who created or last took it over) lacks the permission skips just that event and keeps running; a
  tenant-wide endpoint created before this change gets those events only once someone saves it again. The audit log
  leaves out `before` / `after` of such events for readers without the permission, and the event is never pushed
  through the real-time stream. `GET /api/v1/kernel/modules` lists it as `personal_permission`. Module `auth` marks its events
  that carry an email (`auth.user_created`, `auth.user_updated`, `auth.email_*`, `auth.invitation_created`,
  `auth.invitation_revoked`) with `auth.read_personal`.

- Module `auth`: view the workspace as another user, read-only (`POST /api/v1/auth/view-as`, permission
  `auth.view_as`, recent sign-in): the token shows exactly what that user sees for at most 30 minutes and every
  change with it is refused (`read_only_access`); the audit log names the real viewer. Nobody views as an owner
  or as someone with more permissions; customers allow it with a 6-digit code they make
  (`POST /api/v1/auth/me/view-as-consent`) and can withdraw it. End with `DELETE /api/v1/auth/view-as/current`.

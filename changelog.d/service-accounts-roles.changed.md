- Module `auth`: `PUT /api/v1/auth/roles/{id}` refuses to turn on `requires_mfa` while a service account holds the role
  (`409 auth.role_held_by_service_account`); assigning roles a service account cannot hold is reported together with
  the other input errors of `PUT /api/v1/auth/users/{id}/memberships`.

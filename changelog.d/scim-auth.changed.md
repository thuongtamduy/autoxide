- Module `auth`: creating an invitation to a unit that is not active (archived, suspended) answers 403 `org_frozen`.
- Module `auth`: creating a SCIM token after entering the tenant through a delegation or support access answers 403
  `auth.scim_token_home_only` (was 401 `auth.session_ended`).
- Module `auth`: `MembershipResponse` gains `tenant_wide_permissions`: the permissions its roles grant at scope
  `tenant`, which apply across the whole tenant even when the membership is at another unit (empty at the root).

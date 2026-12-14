- Module `auth`: creating or accepting an invitation to a unit that is not active (archived, suspended) answers 403
  `org_frozen`.
- Module `auth`: creating a SCIM token, an invitation or a sign-in provider (or changing one), or approving a SCIM
  group member, after entering the tenant through a delegation or support access answers 403
  `auth.home_account_required` (a SCIM token was refused with 401 `auth.session_ended`; an invitation was created but
  could never be accepted).
- Module `auth`: `MembershipResponse` gains `tenant_wide_permissions`: the permissions its roles grant at scope
  `tenant`, which apply across the whole tenant even when the membership is at another unit (empty at the root).

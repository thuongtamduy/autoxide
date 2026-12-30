- Module `auth`: an API key bound to a unit (`org_id`) now sees and manages only accounts whose roles are all in that
  unit or below it, everywhere: lists, counts, search, the members export and the names in an approval request are
  filtered, reading another account answers 403 `org_out_of_scope`, acting on it or giving it roles answers 403
  `auth.target_has_more_permissions`, the same as for an id that does not exist. End users, new accounts, role
  definitions, emergency accounts, OIDC provider deletion and support access belong to the whole tenant: such a key
  gets 403 `org_out_of_scope`. Sessions and keys for the whole tenant are unchanged.
- Module `auth`: turning a role's `requires_mfa` on needs being able to give that role, as turning it off already did
  (403 `auth.role_beyond_you`); for `admin`, one active administrator whose membership has no
  conditions must have two-step sign-in (409 `auth.admin_needs_second_factor`).
- Module `auth`: marking or unmarking an emergency account no longer declares `x-approval: "agent"`: only a person in
  a session may do it, so an AI agent gets 403 `auth.session_required` at once instead of a request nobody could make
  work.

- Module `notifications`: a group notification can go to every member of a unit instead of the holders
  of a permission: `POST /api/v1/notifications/messages/group` and the MCP tool `send_group_notification`
  take `members: true` (without `permission`), with `include_below` for the whole branch; Rust callers use
  `HolderGroup::members(unit)`. Same permission rule (`notifications.send_group` at the unit, at the root with
  `include_below`), same `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` limit; only the number of people is returned.
- Kernel (experimental tier): `PermissionHolders::members` with `MemberQuery` lists the members of a unit (accounts
  with a membership there, optionally below); module `auth` provides it, `autoxide-testkit`'s `FakeHolders::join`
  fakes it. Module `auth` adds the index `auth_user_role_org_user_idx`.

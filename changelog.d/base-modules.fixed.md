- Module `organizations`: moving a unit is checked by the kernel's own access rules, the same way for a session, an API key and
  an app (`403 organizations.move_needs_session` when the person behind the credential cannot be looked up).
- Module `organizations`: a group name that grows past the limit when accents and case are folded answers `422` instead of `500`
  on PostgreSQL; adding a member to a group deleted at the same time leaves no stray row; groups and settings return what was
  just written, also with a read replica; creating a unit checks the permission before it takes a place in the plan's limit.
- Module `privacy`: the `412` of `PUT /privacy/controller` carries the current profile only for people who may read it
  (`privacy.dossiers.read`).

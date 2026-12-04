- `autoxide tenant stray-units <tenant> [--attach-to <unit> --table <table>…]` lists the rows attached to an organization unit
  that is not in the tenant's tree (written before units had to exist: listed for tenant-wide callers but not
  openable by id) and attaches them to a real unit. Tables where the unit decides access (declared with
  `Relocation::access_scoped`: memberships, API keys, invitations, delegations, automation rules) are left alone.

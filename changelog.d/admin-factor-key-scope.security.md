- Module `auth`: while the built-in `admin` role requires two-step sign-in (its `requires_mfa`, or the tenant setting
  `auth.require_mfa`), nothing takes away the last active administrator who has it and whose `admin` membership has no
  conditions: turning off TOTP, removing a passkey, changing the password with `revoke_other_credentials`, disabling
  or deleting the account, changing its roles or memberships, or banning a permission in a role it holds answers 409
  `auth.admin_needs_second_factor`, also when two such commands run at the same time. The server operator still can:
  `autoxide user reset-mfa` and `autoxide user remove-passkeys`. Accepting an invitation whose role bans a permission
  no longer takes the last administrator away either (409 `auth.last_admin`).
- Module `auth`: an API key bound to a unit no longer changes an account that leaves the unit while the command runs:
  the reach of the key is checked again, under lock, when the change is written.
- Module `audit`: an API key bound to a unit no longer learns the names of people outside that unit from the audit log
  (`include=actor`, exports, recent activity, a record's history, MCP tools): the name is `null` or `—`, as for a
  deleted account, and the id stays. Sessions and keys that are not bound to a unit see the same as before.

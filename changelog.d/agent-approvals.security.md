- An approval request is always checked against the reach of the AI agent that asked, also when several read replicas
  lag differently: the request and the reach are read together. The organization tree is read from the primary when someone
  decides and when the agent uses the approval (also to bound what the command reaches), so a unit just moved to another
  branch is judged by its new branch.
- The `details` of an approval request write every invisible or direction-changing character (Unicode
  `Default_Ignorable_Code_Point` and `Bidi_Control`) as `\uXXXX`, so a value cannot look like another one to the person
  who decides.
- An AI agent's approved command runs only while the person who approved it could still approve it: once their account is
  locked or deleted, or they lost a permission the command needs, it answers 409 `kernel.approval_approver_revoked`, the
  approval expires, and the agent asks again.
- A permission an AI agent holds at the tenant's root is decided by someone who holds it at the root too, also when the
  permission is not scoped to units; otherwise 403 `kernel.approval_out_of_scope`. An approved command keeps the root out
  of reach when the agent did not hold the permission there as it asked.
- `Principal::bounded_by` (feature `unstable`), and with it `PrincipalSnapshot::recheck`: the result holds a permission
  at the root (`require_at_root`) only when both sides do. An export or import set up by someone who has since moved
  from the root to a branch reports the narrower access.
- An AI agent's command that gives access to others or acts on another person's account (roles, memberships, users,
  invitations, SCIM, sign-in providers, delegations, support grants, service accounts, API keys, passkeys, identity
  verifications) is decided by someone who holds everything the agent holds, at least as widely; otherwise 403
  `kernel.approval_out_of_scope`, which names the missing permission. The approved command runs with no permission the
  agent did not have when it asked, and stays inside the unit its API key was bound to then.
- The rules of module `auth` about one's own account (lasting roles from a temporary one, memberships with conditions,
  support access for oneself) also count the person who approved the agent's command.
- `Permission::weighing_caller` and `ScopedPermission::weighing_caller` (feature `unstable`): declares a permission whose
  commands compare everything the caller holds, so the approval step asks the approver for all of it.
- A request of platform staff to enter a tenant (`auth.support_access`): someone who holds
  `auth.support_access.approve` only at a branch gets 403 `kernel.approval_out_of_scope` and the request stays pending;
  it is no longer closed as rejected (`approver_out_of_scope`).

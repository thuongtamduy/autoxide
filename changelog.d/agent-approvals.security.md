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
  at the root (`require_at_root`) only when both sides do, and an `own` grant only when it is the caller's own; reach over
  the whole tree keeps the other side's `own`. An export or import set up by someone who has since moved
  from the root to a branch reports the narrower access.
- An AI agent's approved command runs with no more than the person who approved it may do, both as they decided and now:
  every check it makes as it runs (what a role it gives holds, a second permission, a record shared with one of them, "someone
  of this tenant") is asked of them too. It also runs with no permission, role or shared record the agent did not have when it
  asked, and stays inside the unit its API key was bound to then. When the agent holds now what falls outside, the answer is
  403 `kernel.approval_too_narrow` and nothing is done; what the agent itself lacks keeps its own error, whoever approved. A
  403 or 404 of an approved command is not kept for its `Idempotency-Key`: the agent asks again with the same one.
- A command that needs no permission of its own (`POST /api/v1/kernel/shares`, `DELETE /api/v1/kernel/exports/{id}`,
  `PUT /api/v1/privacy/me/consents/{purpose_id}`), approved by the agent's owner, runs with no more than the owner could do when
  they approved it, like every other command.
- `POST /api/v1/auth/support-grants` sent by an AI agent answers 403 `kernel.approval_too_narrow` when only the approver lacks what
  the role holds; 422 (`exceeds_own`) stays the answer when the agent lacks it.
- Inviting people, vouching for a SCIM group member and setting a tenant's guardrail for a child tenant are approved by someone
  of that tenant. A file is handled by an agent when its owner approved, or someone who may handle it with
  `files.manage`.
- `invited_by` of an invitation an AI agent sent is the person who approved it: their permissions count again when it is
  accepted.
- `Principal::behind`, `each_behind` and `refusal_about` (feature `unstable`): ask a rule that is not a permission of the
  agent and of the person who approved its command. `Principal::ask`, `Principal::alone` and `who_lacks`: a rule about how
  much the caller holds answers for whoever lacks it.
- The rules of module `auth` about one's own account (lasting roles from a temporary one, its activation rule, memberships with
  conditions, support access for oneself) also count the person who approved the agent's command.
- A request of platform staff to enter a tenant (`auth.support_access`): someone who holds
  `auth.support_access.approve` only at a branch gets 403 `kernel.approval_out_of_scope` and the request stays pending;
  it is no longer closed as rejected (`approver_out_of_scope`).

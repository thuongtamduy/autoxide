- AI agents: people whose permission comes only from a branch no longer decide the commands of an agent that holds it at
  the tenant's root (the approvals inbox stops showing them those requests), and an approved command answers 403
  `kernel.approval_too_narrow` when it needs something the approver does not hold. Give an approver a
  role at the root, or give the agent only what it needs, at the branch that decides (or bind its API key there). A
  request already waiting keeps the reach it was asked with: someone who holds it rejects the request, or it lapses after
  24 hours, and then the agent asks again. A command approved before the upgrade by someone who may no longer approve it
  answers 409 `kernel.approval_approver_revoked` (not when they came in from another tenant); a request made
  before the upgrade kept only the command's own permissions, so a command that checks more may answer 403: the agent asks
  again.
- Modules in their own repository: the permissions of an approved command are narrowed to the approver's by the kernel.
  Ask a rule that is not a permission ("only the caller's own record", "someone of this tenant", "not for yourself")
  with `principal.each_behind(|who| …)`, which asks the approver too; shares (`require_on`, `scope_on`) already do.

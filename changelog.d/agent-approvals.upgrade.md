- AI agents: people whose permission comes only from a branch no longer decide the commands of an agent that holds it at
  the tenant's root, and commands that give access to others or act on another person's account need an approver who
  holds everything the agent holds. The approvals inbox stops showing the others those requests. Give an approver a
  role at the root, or give the agent only what it needs, at the branch that decides (or bind its API key there). A
  request already waiting keeps the reach it was asked with: someone who holds it rejects the request, or it lapses after
  24 hours, and then the agent asks again. A command approved before the upgrade by someone who may no longer approve it
  answers 409 `kernel.approval_approver_revoked` (not when they came in from another tenant); one that gives access to
  others may answer 403: the agent asks again.
- Modules in their own repository: a permission whose commands compare what the caller holds with what they hand out
  or touch ("only what you have yourself") is declared with `.weighing_caller()` (feature `unstable`), so that whoever
  approves an AI agent's command holds what the agent holds.

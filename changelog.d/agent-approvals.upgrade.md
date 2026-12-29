- AI agents: people whose permission comes only from a branch no longer decide the commands of an agent that holds it at
  the tenant's root; the approvals inbox stops showing them those requests. Give an approver a role at the root, or give
  the agent the permission (or bind its API key) at the branch that decides. A command such a person approved before the
  upgrade answers 409 `kernel.approval_approver_revoked`: the agent asks again.

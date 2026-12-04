- Module `auth`: a role activation ends as soon as what allowed it goes away — the eligible membership is removed, the
  role's activation rule is removed or the role is deleted — and does not come back when the membership is added
  again; cancelling an activation that waits for approval withdraws its approval request.
- Module `auth`: activating a role reads its activation rule inside the write transaction, so removing the rule at
  the same moment never leaves an activation running; deleting an account ends its activations. A withdrawn approval
  request is stored as `expired`.

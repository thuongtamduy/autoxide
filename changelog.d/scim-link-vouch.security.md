- SCIM: a group's rules give a role only if the account's voucher — the person whose SCIM token
  created or claimed it, last changed its email through SCIM, or approved it — can give it too;
  otherwise the person waits for approval. A sync no longer revokes old access and raises the
  account by itself: approving does, in one transaction, and makes the approver the voucher (check
  the account's email first). This closes the case where a low-rights token created an account with
  its own email and an administrator's token later raised it (a password reset to that email gave
  the attacker the raised account). Roles are also only added for group memberships still present,
  unchanged, when the roles are written.

- `Checked::claim` takes only the write transaction of the tenant (`&TenantTx`) and the result:
  `checked.claim(&transaction, Some(&id))`. The form scope must be `<module>:<form>`; its first part names the
  `<module>_antispam_nonces` table. Claiming a discarded submission, or in the transaction of another tenant, is an error.
- `SpamGuard::check`: the token and the challenge are checked before the honeypot and before a used token is recognized,
  so the answer no longer tells a bot which field is the trap or whether its first submission was kept. A resend must
  carry the challenge solution again.
- `SpamGuard::check` with a `principal` needs `Limits::user` (an error without it), counted per form.
- `Throttle::new` and `Throttle::with_lock` refuse a duration of zero, which never limited anything.

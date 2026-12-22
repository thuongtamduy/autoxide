- `Checked::claim` takes only the write transaction of the tenant (`&TenantTx`) and the result:
  `checked.claim(&transaction, Some(&id))`. The form scope must be `<module>:<form>`; its first part names the
  `<module>_antispam_nonces` table. Claiming a discarded submission, or in the transaction of another tenant, is an error.
- `Throttle::new` and `Throttle::with_lock` refuse a duration of zero, which never limited anything.

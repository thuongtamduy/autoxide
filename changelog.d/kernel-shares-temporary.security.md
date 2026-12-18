- Kernel: a share made while holding temporary access never outlives it (`expires_at` is capped) and is marked
  (`kernel_shares.temporary_until`, migration `m0008_share_temporary_access`); `Shares::withdraw_temporary` removes
  them when the temporary access ends early.
- Kernel: sharing a record again with temporary access no longer replaces a lasting share of the same record,
  subject and relation, so ending the temporary access does not remove a share someone else made.

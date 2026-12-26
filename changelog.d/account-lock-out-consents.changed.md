- Modules `auth`, `privacy`: consents of an account locked out because someone else may have held it are voided in the same
  transaction as the lock-out, not when the event is delivered. Experimental kernel contract
  `autoxide_kernel::unstable::accounts::AccountLockOut`.

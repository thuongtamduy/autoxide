- Module `auth`: a user can verify by SMS the number an administrator set for them (it was refused with
  `auth.phone_already_verified`), and an administrator setting the number its owner already verified no longer turns
  `verified_by` from `sms` into `administrator`.

- Module `notifications`: a user whose email address is not verified no longer receives notifications by email,
  security ones included (skip reason `no_address`); in-app and other channels still reach them. Mail that must reach
  an unverified address (email verification, password reset, sign-in link) is sent by `auth` directly and is unaffected.

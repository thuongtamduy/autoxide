- Kernel (stable): `access::AccountVerification` tells a module whether an account has a verified phone number, whether
  its owner proved it (typed the SMS code) or an administrator set it, and whether it is a Vietnamese mobile number,
  without giving the number. The `auth` module provides it; the test kit has `FakeAccountVerification`.

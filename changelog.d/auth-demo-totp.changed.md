- `autoxide demo`: the administrator it creates has two-step sign-in on (the built-in `admin` role requires it); the
  banner prints the TOTP secret, an `otpauth://` URI for an authenticator app and an `oathtool` command for the code.
- Module `auth`: `AccountRecovery::turn_on_totp` lets the server operator turn on two-step sign-in for an account with
  a secret they hand to its owner.

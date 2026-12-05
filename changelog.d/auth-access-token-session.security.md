- Module `auth`: an access token without a session (`sid`) or tenant (`tid`) claim is refused
  (`auth.invalid_token`); such tokens could not be checked against signed-out or revoked sessions.
  Every token issued by this version carries both, so clients only notice if they still hold a token
  issued by a much older version: sign in again.

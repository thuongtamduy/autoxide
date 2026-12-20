- Module `auth`: access tokens of the default tenant are signed with a key derived for that tenant, like every other
  tenant, never with the signing key itself. Access tokens issued before the upgrade stop working once (at most
  `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`); clients refresh as usual.

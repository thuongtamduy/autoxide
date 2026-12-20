- Module `auth`: access tokens of the default tenant are signed with a key derived for that tenant, like every other
  tenant, never with the signing key itself. Access tokens issued before the upgrade stop working once (at most
  `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`); clients refresh as usual. While 0.0.8 or older still serves beside this
  release (a rolling update), or after a rollback to it, each side rejects the access tokens the other issued; refresh
  tokens work on both, so clients that refresh on a 401 stay signed in.

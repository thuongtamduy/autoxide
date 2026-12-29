- **SCIM provisioning is gone.** If an identity provider (Entra ID, Okta, a bridge) manages accounts through SCIM, turn its provisioning
  off before the upgrade: its calls answer 404 afterwards. From then on create accounts with invitations, the users API
  (`POST /api/v1/auth/users`) or sign-in through an OpenID Connect provider
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/oidc.md)).
  - **Stop every server and worker of the old release before you run the upgrade**, whether you used SCIM or not. The tables are
    gone afterwards, and an old server that still runs answers 500 when someone disables or deletes an account, resets a
    password or deletes a role.
  - **Kept:** every account SCIM created or changed, enabled or disabled as it was, and every role it gave. They are ordinary
    accounts and roles now.
  - **Deleted by the migration `m0020_drop_scim`:** SCIM tokens, groups and their members, the rules that give a role to a group, the
    provider's own ids of people (`userName`, `externalId`), and which roles came from a group. Note the rules first if you want to
    give the same roles by hand (`GET /api/v1/auth/scim/group-mappings`). A rollback brings the tables back empty.
  - **Someone who leaves the company is no longer disabled for you.** Disable the account (`PATCH /api/v1/auth/users/{id}`
    with `{"disabled": true}`), also when they can no longer sign in at the identity provider: sessions and API keys do not ask it.
  - The permissions `auth.scim.*` are taken out of roles, API keys and guardrails; nobody gains anything by it. An API key that
    held nothing else can do nothing now: revoke it.
  - Plans that list the feature `auth.scim`: take it out (`PATCH /api/v1/kernel/plans/{id}`), a plan that still lists it is refused
    the next time its features are saved. Webhook endpoints that name an `auth.scim_*` event receive nothing for it: take the name out too.
  - Old entries of the audit log keep their actor kind `scim`, and the filter `actor_kind=scim` still finds them.

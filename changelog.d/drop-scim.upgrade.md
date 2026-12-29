- **SCIM provisioning is gone.** If an identity provider (Entra ID, Okta, a bridge) manages accounts through SCIM,
  turn its provisioning off before the upgrade: its calls answer 404 afterwards. Then let the old release run until
  `events_pending` is 0 (`/metrics`) before you stop it: a change SCIM made that is delivered only after the upgrade
  enters the audit log as made by `system`. From then on create accounts with invitations, the users API
  (`POST /api/v1/auth/users`) or sign-in through an OpenID Connect provider
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/oidc.md)).
  - **Stop every server and worker of the old release before you run the upgrade**, whether you used SCIM or not.
    The tables are gone afterwards, and an old server that still runs answers 500 when someone disables or deletes
    an account, resets a password or deletes a role.
  - **Kept:** every account SCIM created or changed, enabled or disabled as it was, and every role it gave. They are
    ordinary accounts and roles now.
  - **Deleted by the migration `m0020_drop_scim`:** SCIM tokens, groups and their members, the rules that give a
    role to a group, the provider's own ids of people (`userName`, `externalId`), and which roles came from a group.
    Note the rules first if you want to give the same roles by hand (`GET /api/v1/auth/scim/group-mappings`). A
    rollback brings the tables back empty and does not put `auth.scim.*` back into roles, API keys and guardrails,
    neither what they gave nor what they denied: someone with a wide role who was denied `auth.scim.*` can use SCIM
    in the old release until you deny it again.
  - **Someone who leaves the company is no longer disabled for you.** Disable the account
    (`PATCH /api/v1/auth/users/{id}` with `{"disabled": true}`), also when they can no longer sign in at the
    identity provider: sessions and API keys do not ask it.
  - The permissions `auth.scim.*` are taken out of roles, API keys and guardrails. An API key that held nothing else
    can do nothing now: revoke it.
  - **Someone who had every permission except `auth.scim.*` becomes a full administrator:** no permission is added,
    but nothing is held back any more, so they can give the role `admin`, act on other administrators and mark
    emergency accounts. Look for them before the upgrade and change what follows if they must not be one:
    - a role whose `denies` name `auth.scim.*` (`GET /api/v1/auth/roles`), held together with a role that has every
      permission: deny something else, or take the wide role away;
    - the same denial at home, for someone who enters another tenant with every permission through a delegation or a
      support grant: revoke that delegation or grant;
    - a child tenant whose guardrail (`max_permissions`) lists every permission except `auth.scim.*`: its
      administrators are full ones now; leave another permission out.
  - Plans that list the feature `auth.scim`: take it out (`PATCH /api/v1/kernel/plans/{id}`), a plan that still
    lists it is refused the next time its features are saved. Webhook endpoints that name an `auth.scim_*` event get
    no new ones: take the name out too. An OAuth client that asks for a scope `auth.scim.*` is refused: take it out
    of the client's request.
  - **Audit log:** entries SCIM made keep the actor kind `scim`, and the filter `actor_kind=scim` still finds them;
    the request log (`GET /api/v1/kernel/devtools/requests`) refuses that value now. Entries of the events
    `auth.scim_*` no longer show `before`, `after` and `details` to anyone, as for any event the server does not
    know: export them, in each tenant that used SCIM, once `events_pending` is 0 and before you stop the old
    release, if you need to look up who got a role through which group: `GET /api/v1/audit/export` with
    `actor_kind=scim` for what SCIM did, and one request for each `action` (`auth.scim_group_mapped`,
    `auth.scim_group_unmapped`, `auth.scim_group_updated`) for what administrators did. The content stays stored.

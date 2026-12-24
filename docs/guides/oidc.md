# Signing in with Google, Microsoft, GitHub or OpenID Connect

Read when: letting people sign in with an outside identity provider. Autoxide is the OAuth *client*; your interface
drives the browser. Server switch: `AUTOXIDE_AUTH_OIDC=true` (while off, providers can be managed but sign-in
answers `404 auth.oidc_disabled`).

## 1. Register the application at the provider

Register a web application, note client id and secret, set your interface's callback page as redirect URI.

| Provider | Where | Notes |
| --- | --- | --- |
| Google | Cloud console → APIs & Services → Credentials → OAuth client ID (Web) | Scopes `openid email profile` |
| Microsoft | Entra admin center → App registrations (platform Web), secret under Certificates & secrets | Add optional ID-token claim `xms_edov`, else Autoxide never links Microsoft accounts by email (Entra emails can change unverified) |
| GitHub | Settings → Developer settings → OAuth Apps | No OIDC: Autoxide reads the user id and primary verified email from the GitHub API |
| Any OIDC issuer | — | Must publish `/.well-known/openid-configuration` and sign ID tokens `RS256` or `ES256` |

## 2. Add the provider to the tenant

Needs `auth.oidc.manage` (`auth.oidc.read` to list) and a signed-in session (API key: `auth.session_required`). The
secret is stored encrypted, never shown again (`has_secret`).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

<!-- example: add-provider -->
```bash
curl -sS "$API/api/v1/auth/oidc-providers" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"slug":"google","kind":"google","name":"Google","client_id":"1234.apps.googleusercontent.com","client_secret":"from-google","redirect_uris":["https://app.example.com/sign-in/callback"]}'
# expect: 201
```

- `kind` `oidc` needs `issuer`. `microsoft` defaults to any work/school account; set
  `issuer` `https://login.microsoftonline.com/<tenant id>/v2.0` for your company only. `github` with `issuer` = GitHub
  Enterprise Server.
- `redirect_uris` are compared exactly. `allowed_email_domains` restricts who may sign in.
- `allow_signup` creates accounts on first sign-in only if self-registration is open (`AUTOXIDE_AUTH_SELF_REGISTRATION`
  for staff, setting `auth.end_user_registration` for `realm` `end_user`) **or** the provider gives a role
  (`default_role_id` at `default_org_id`, an active unit). The saver must be able to give that role; at every sign-up
  the server rechecks that the person who vouches for the provider can still give it, else
  `auth.oidc_default_role_unavailable`.
- **Who vouches** (`configured_by`): the person who set `issuer` and `client_id`. Setting only one of the
  two, or another field, does not change it. A change that lets more people in or gives them more, made by someone else, needs `"confirm_source": true`
  (`422`, field `confirm_source`): it says "I checked this issuer and client", makes you the one who vouches, and needs
  `If-Match` with the exact `ETag` you read (`428` without it or with `*`). When the person who vouches leaves or loses
  `auth.oidc.manage`, someone else confirms the same way.
- Provider addresses on private networks are refused (`AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS=true` for tests only).
- `PATCH` / `DELETE /api/v1/auth/oidc-providers/{id}`; deleting removes every account link to it.
- An account link is valid only with the `issuer` and `client_id` that created it. Changing either removes every link
  to the provider (`removed_links` in the answer and in `auth.oidc_provider_updated`) and ends sign-ins in progress
  (`400 auth.oidc_state_invalid`, `reason` `provider_changed`). People are linked again as at a first sign-in (below).
  People who signed in only with it reset their password by email, which staff cannot while `auth.sso_only` is on: to
  move to another issuer without a gap, add it as a second provider, let people link it, then delete the old one.
- Changing `issuer` while a secret is stored needs the new `client_secret` in the same request (`""` for a public
  client): a stored secret is never sent to another issuer.

## 3. Sign in

<!-- example: list-providers -->
```bash
curl -sS "$API/api/v1/auth/oidc/providers"
# expect: 404
```

(`404` here because this example server has outside sign-in off; the list is public.)

1. `POST /api/v1/auth/oidc/{slug}/start` `{"redirect_uri"}` → `authorization_url`; open it. PKCE verifier, `state`
   and `nonce` stay on the server (10 minutes).
2. The provider returns the browser with `code` and `state`.
3. `POST /api/v1/auth/oidc/{slug}/callback` `{"code", "state"}` answers like `/api/v1/auth/login` (tokens, or `202`
   `mfa_token`). `state` works once.

Which account signs in:

1. the account already linked to this identity. If the link was made by email or by sign-up (`by_owner` `false`) and the
   account now has permissions, the person who vouches for the provider must still be able to give every one of them,
   else `409 auth.oidc_link_required`: sign in another way and link it yourself (below), or have an administrator
   confirm the provider (`confirm_source`). Accounts without permissions are not affected;
2. else the account with the same email — **only if both the provider and Autoxide verified it**, otherwise
   `409 auth.oidc_link_required` (sign in normally and link, below) — this blocks takeover of an account
   pre-created with someone else's email;
3. else a new account if `allow_signup` permits, otherwise `403 auth.oidc_signup_closed`; an unverified email never
   creates one (`403 auth.oidc_email_unverified`).

Other errors: `400 auth.oidc_state_invalid` (start again), `401 auth.oidc_token_invalid` (`reason`),
`403 auth.oidc_email_domain_not_allowed`, `503 auth.oidc_provider_unavailable`.

## 4. Link and unlink

- `GET /api/v1/auth/me/identities` lists links; `by_owner` says whether you made the link yourself.
- Link: `POST /api/v1/auth/me/identities/{slug}/start` with `redirect_uri` and [proof that it is
  you](authentication.md#your-account), then `…/{slug}/callback` with `code`, `state`, in the same session. Linking an identity that is already
  linked to you automatically makes it yours (`by_owner` `true`).
- `DELETE /api/v1/auth/me/identities/{id}` unlinks, except the last way to sign in (`409 auth.identity_last_method`).
- Links are part of the account's data export and are deleted with it. Outside sign-in does not replace the phone
  verification some modules require for posting content (Decree 147/2024/ND-CP).

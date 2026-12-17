# Signing in and staying signed in

Read when: a person signs in, refreshes, signs out or proves it is them. Browser client code: [web-app](web-app.md).

## Sign in

- `POST /api/v1/auth/login` answers a short-lived **access token** (send with every request; lifetime `expires_in`
  seconds) and a **refresh token**.
- With two-step sign-in it answers `202` with `mfa_token` (`methods`, `expires_in`): finish with
  `POST /api/v1/auth/login/mfa` `{"mfa_token", "code"}` (authenticator code or unused recovery code). Wrong code:
  `401 auth.invalid_mfa_code`; the `mfa_token` allows a few tries within `expires_in`, then `401
  auth.invalid_mfa_token` (sign in again). An accepted code is not accepted again in its 30-second window, nor an
  older one.
- Several tenants on one server: sign in on the tenant's domain or with `Autoxide-Tenant`. Tokens name their tenant,
  so later requests (and mail links) need neither; a token sent with another tenant's header or domain is refused.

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
# save: REFRESH=.data.refresh_token
```

<!-- example: who-am-i -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $TOKEN"
```

## Sign in with a link

On with `AUTOXIDE_AUTH_LOGIN_LINK=true`.

- `POST /api/v1/auth/login/link` `{"email"}` always answers `202` the same way (account or not). Finish with
  `POST /api/v1/auth/login/link/confirm` and the mail's `token`; the answer is that of `/login`.
- `"bind_device": true` returns a `device_secret` to send back with the token: the link then works only on that device.
- A link opened for an account whose email is unverified verifies it **and removes** what was set before (password,
  sessions, passkeys, API keys, unfinished two-step setup, external sign-ins) — someone else may have signed up with
  that email. Exceptions: with TOTP the link still asks for the code; when a passkey is the only second step of a role
  that requires one, the link is refused (`auth.login_link_passkey_required`).

## Staff and end users

- **Staff** (`"realm": "staff"`, default) have roles and permissions. **End users** (`"realm": "end_user"`) are the
  tenant's own customers: they sign in, hold no permissions, and are separate accounts even with the same email.
- Send `"realm": "end_user"` to `/registrations`, `/login`, `/password-reset`, `/login/link`.
- End users may self-register unless the organization setting `auth.end_user_registration` is off. Staff manage them
  under `/api/v1/auth/end-users` (`auth.end_users.read` / `auth.end_users.manage`).
- Staff self-registration (`AUTOXIDE_AUTH_SELF_REGISTRATION=true`) creates accounts with **no role** until an
  administrator gives one. `POST /api/v1/auth/registrations` always answers `202` the same way, so it never reveals
  who is registered.

## Spam protection on public forms

On with `AUTOXIDE_AUTH_ANTISPAM=true` (`antispam` in `GET /api/v1/kernel/client-config` tells the interface).

- Registration, password reset, sign-in link and accepting an invitation without signing in need a `form_token`:
  fetch one when showing the form, `GET /api/v1/antispam/token?scope=auth:registration` (or `auth:password-reset`,
  `auth:login-link`, `auth:invitation`).
- With `AUTOXIDE_ANTISPAM_CHALLENGE=altcha` the token comes with a `challenge`: solve it with the ALTCHA widget and
  send the solution as `challenge`.
- Missing, wrong, expired or other-form token: `400 antispam.*`. A token works once (a repeat answers as the first
  time without acting; invitations answer `auth.form_token_used`): fetch a new one for every attempt, also after a
  `422`.
- Per-network and optional per-email hourly limits: `429 auth.form_rate_limited` — show `Retry-After`, keep the form.

## Refresh before the access token expires

Exchange the refresh token shortly before `expires_in` runs out. Each refresh token works **once**: keep the new one.
Sending a used one again counts as theft: `401 auth.refresh_token_reused` **and the whole session ends**, newest
token included.

A session also has an absolute lifetime counted from the sign-in that started it: `AUTOXIDE_AUTH_SESSION_MAX_DAYS`
(default 30, per NIST SP 800-63B-4 AAL1), which a tenant can only shorten with `auth.session_max_days`. Refreshing never
moves it: `refresh_token_expires_at` and the access token's `expires_in` stop at it, and a refresh after it answers
`401 auth.session_expired` and ends the session. Sign in again. When a tenant shortens the lifetime, open sessions
follow it at their next refresh or reauthentication; access tokens already issued (and view-as sessions, at most 30
minutes) keep working until they expire.

<!-- example: refresh -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$REFRESH"'"}'
# save: TOKEN=.data.access_token
# save: NEW_REFRESH=.data.refresh_token
```

<!-- example: refresh-token-reused -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$REFRESH"'"}'
# expect: 401
```

<!-- example: session-ended -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$NEW_REFRESH"'"}'
# expect: 401
```

## Sign out

`POST /api/v1/auth/logout` with the refresh token ends the session: its access tokens fail at once
(`auth.session_ended`). The same happens when a session is ended from the list below, the password changes, or an
administrator signs the person out or disables the account.

<!-- example: sign-in-again -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-again-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

<!-- example: sign-out -->
```bash
curl -sS "$API/api/v1/auth/logout" --json '{"refresh_token":"'"$REFRESH"'"}'
# expect: 204
```

<!-- example: signed-out-token -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $TOKEN"
# expect: 401
```

## Sessions

`GET /api/v1/auth/me/sessions` lists signed-in devices (`user_agent`, `sign_in_method`, and `country` when the proxy
sends `AUTOXIDE_AUTH_COUNTRY_HEADER`; the IP address is never kept). `DELETE /api/v1/auth/me/sessions/{id}` ends one.

## Your account

- `PATCH /api/v1/auth/me`: `name`, `locale` (`en`, `vi`; later mails use it), `time_zone` (IANA); `null` clears.
- **Proof that it is you** — needed to create an API key, change the email, turn on two-step sign-in, add a passkey,
  delete the account: send `current_password`, or get a one-use `reauth_token` from `POST /api/v1/auth/me/reauth`
  (`method`: `password`, `totp`, `passkey`, `email_link`; valid `AUTOXIDE_AUTH_REAUTH_MINUTES`). Accounts without a
  password use the other methods.
- A role may require two-step sign-in (`requires_mfa`, set on the built-in `admin`). Until the account enrols an
  authenticator or passkey, that role's permissions are left out, `GET /api/v1/auth/me` shows `mfa_required: true`,
  and requests needing them answer `403 mfa_enrollment_required`.
- `GET /api/v1/auth/me` lists `permissions`; when `all_permissions` is `true` the list is empty and everything is
  allowed. A permission may hold only at some units: the server's `403 org_out_of_scope` decides there.

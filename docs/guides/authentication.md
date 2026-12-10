# Signing in and staying signed in

Vietnamese: [`authentication.vi.md`](authentication.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`), and the TypeScript SDK (`sdk/typescript`). They run as tests against every build, so they match the server of this version.

## Sign in

Send the email and password. The answer holds a short-lived **access token** (send it with every request) and a **refresh token** (to get the next pair). An account with two-step sign-in answers `202` with an `mfa_token` instead (and `methods`, `expires_in`); finish with `POST /api/v1/auth/login/mfa` and `{"mfa_token": …, "code": …}`, where `code` is the 6-digit code of the authenticator app or an unused recovery code. The `mfa_token` allows a few tries within `expires_in` seconds and ends when a code is accepted; afterwards it answers `401 auth.invalid_mfa_token` (sign in again). A wrong code answers `401 auth.invalid_mfa_code`. A code that was accepted once cannot be used again within its 30-second window, nor an older one — signing in twice in a row, wait for the next code.

On a server that hosts several tenants, sign in on the tenant's domain or with the `Autoxide-Tenant` header. The tokens you get name their tenant, so the requests that follow — with the access token, `/refresh`, `/logout`, `/login/mfa`, and the links in password-reset and verification mails — need neither the header nor the domain. Sending a token together with a header (or domain) of another tenant is refused.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

<!-- example: who-am-i -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $TOKEN"
```

## Sign in with a link

When the server turns it on (`AUTOXIDE_AUTH_LOGIN_LINK=true`), `POST /api/v1/auth/login/link` with `{"email": …}` sends a one-time sign-in link (valid `AUTOXIDE_AUTH_LOGIN_LINK_MINUTES`, 15 by default). It always answers 202 the same way, whether or not the email has an account. Finish with `POST /api/v1/auth/login/link/confirm` and the `token` from the mail; the answer is the same as `/login` (tokens, or an `mfa_token` when two-step sign-in is on). Send `"bind_device": true` to get a `device_secret` and send it back with the token: the link then works only on this device. Opening a link on an account whose email is not verified yet proves the email is yours: the email becomes verified, and the password, sessions, passkeys, API keys, an unfinished two-step sign-in setup and external sign-ins set before are removed (someone else may have signed up with your email). An account whose second step would be lost is left as it is: with TOTP the link still asks for the code; when a passkey is its only second step for a role requiring two-step sign-in, the link is refused (`auth.login_link_passkey_required`) and you sign in with the passkey.

## Staff and end users

A tenant has two kinds of accounts. **Staff** (`"realm": "staff"`, the default) work with roles and permissions. **End users** (`"realm": "end_user"`) are the people the tenant serves through your product: they sign in, have no permissions, and are separate from staff even with the same email. Send `"realm": "end_user"` to `/registrations`, `/login`, `/password-reset` and `/login/link` to act on an end-user account. A tenant lets end users create their own accounts unless it turns off the organization setting `auth.end_user_registration`; staff with `auth.end_users.read` / `auth.end_users.manage` list and manage them under `/api/v1/auth/end-users`.

## Spam protection on public forms

With `AUTOXIDE_AUTH_ANTISPAM=true` (off by default; `antispam` in `GET /api/v1/kernel/client-config` says which), creating an account, asking for a password reset or a sign-in link, and accepting an invitation without signing in need a **form token**. When the form is shown, get one from `GET /api/v1/antispam/token?scope=…` (`auth:registration`, `auth:password-reset`, `auth:login-link`, `auth:invitation`) and send it as `form_token` with the form. When the server also sets `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`, the token comes with a `challenge`: solve it with the ALTCHA widget and send the solution as `challenge`. A missing, wrong, expired or other form's token answers 400 (`antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `antispam.challenge_required`, `antispam.challenge_failed`): get a new token and send again. Each token works once — sending it again answers as the first time without doing anything (accepting an invitation answers `auth.form_token_used`) — so fetch a new one for every attempt, also after an answer 422 (a weak password). Each form is also limited per network (an IPv4 /24 or IPv6 /64 block, `AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR`, 30 by default) and, when the server sets it, per email (`AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR`, off by default) each hour: beyond it the answer is 429 `auth.form_rate_limited` — show the user how long to wait (`Retry-After`, in seconds) and keep the form as it is.

## Refresh before the access token expires

`expires_in` says how many seconds the access token lives. Shortly before, exchange the refresh token for a new pair. Each refresh token works **once**: keep the new one.

<!-- example: refresh -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$REFRESH"'"}'
# save: TOKEN=.data.access_token
# save: NEW_REFRESH=.data.refresh_token
```

Sending an old refresh token again looks like a stolen token: the server refuses it (`auth.refresh_token_reused`) **and ends the whole session**, so the newest refresh token stops working too. Sign in again.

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

Ending a session takes its refresh token. Its access tokens stop working at once (code `auth.session_ended`), without waiting for them to expire; the same happens when you end a session from the list below, change your password, or an administrator signs you out or disables the account.

<!-- example: sign-in-again -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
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

## Your sessions

`GET /api/v1/auth/me/sessions` lists the devices signed in to your account: `user_agent`, `sign_in_method` (`password`, `password_and_mfa`, `passkey`, `email_link`, `password_change`) and, when the server's reverse proxy tells it (`AUTOXIDE_AUTH_COUNTRY_HEADER`, e.g. `CF-IPCountry`), the approximate `country`. The IP address is never kept. End a session you do not know with `DELETE /api/v1/auth/me/sessions/{id}`.

## Your account

`PATCH /api/v1/auth/me` changes your display name (`name`), preferred language (`locale`: `en` or `vi`) and time zone (`time_zone`, IANA, e.g. `Asia/Ho_Chi_Minh`); `null` clears the language or time zone. Mails sent later (password reset, email change notice) use your preferred language.

Sensitive changes — creating an API key, changing your email, turning on two-step sign-in, adding a passkey, deleting your account — need proof that it is you. Send your `current_password`, or first get a short-lived confirmation token with `POST /api/v1/auth/me/reauth` (`{"method": "password" | "totp" | "passkey" | "email_link", …}`) and send it as `reauth_token`. Each token works once, for `AUTOXIDE_AUTH_REAUTH_MINUTES` (10 by default). Accounts without a password use `passkey`, `totp` or `email_link`.

A role can require two-step sign-in (`requires_mfa`, also on the built-in `admin` role). Until the account turns on an authenticator app or adds a passkey, that role's permissions are left out and `GET /api/v1/auth/me` answers `mfa_required: true`; a request that needs one of them is refused with `403` and code `mfa_enrollment_required` (not `permission_denied`), naming the permission.

## With the SDK

Give the client a function for the token, so each request reads the current one:

```ts
import { createClient } from "@autoxide/sdk";

let tokens = { access: "", refresh: "" };
const api = createClient({ baseUrl: "https://api.example.com", token: () => tokens.access });

const signedIn = await api.post("/api/v1/auth/login", {
  body: { email: "admin@example.com", password: "correct horse battery staple" },
});
if ("access_token" in signedIn) {
  tokens = { access: signedIn.access_token, refresh: signedIn.refresh_token };
}

const me = await api.get("/api/v1/auth/me");
console.log(me.email, me.permissions);

const next = await api.post("/api/v1/auth/refresh", { body: { refresh_token: tokens.refresh } });
tokens = { access: next.access_token, refresh: next.refresh_token };
```

Or let the client refresh by itself: with a `refresh` function, a request that gets `401 auth.token_expired`
waits for one refresh — shared by every request that failed at the same time, since a refresh token works
once — and is sent again. [Building a web app](web-app.md) has the whole setup, with storage and several tabs.

```ts
import { createClient } from "@autoxide/sdk";

let tokens = { access: "", refresh: "" };
const signIn = createClient({ baseUrl: "https://api.example.com" });
const api = createClient({
  baseUrl: "https://api.example.com",
  token: () => tokens.access,
  refresh: async () => {
    const next = await signIn.post("/api/v1/auth/refresh", { body: { refresh_token: tokens.refresh } });
    tokens = { access: next.access_token, refresh: next.refresh_token };
  },
});

const me = await api.get("/api/v1/auth/me");
console.log(me.all_permissions || me.permissions.includes("auth.users.manage"));
```

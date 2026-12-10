# What the core contains

English · [Tiếng Việt](FEATURES.vi.md)

The core contains the project skeleton,
foundation, login with roles and permissions, two-step sign-in, events and audit log,
job queue, i18n and idempotency, email, file storage, MCP endpoint, sample module,
tooling and deployment, passkeys, session management, account deletion and data
export, webhooks. Business modules are not part of it: you write the ones your product needs
([`MODULE_GUIDE.md`](MODULE_GUIDE.md)). The core has the Cargo workspace, the quality gate, configuration,
database access, per-module migrations, the module contract, the HTTP server
under `/api/v1` with OpenAPI, health checks, logs, metrics, tracing and the CLI.
The `auth` module stores
users with Argon2id password hashes and signs them in with short-lived access
tokens and rotating refresh tokens (`/api/v1/auth/login`, `/refresh`, `/logout`,
`/me`). Access is controlled by roles: each module declares its permissions, roles
group them (`/api/v1/auth/roles`), and a built-in `admin` role has them all. The
first administrator is created on the first start (see the [Quickstart](../README.md#quickstart)) or with `autoxide user create`;
after that, administrators manage accounts through `/api/v1/auth/users`. People can
create their own accounts only when `AUTOXIDE_AUTH_SELF_REGISTRATION=true`.
Programs and AI agents use API keys (`/api/v1/auth/api-keys`): a key acts as the
user who created it, limited to the permissions listed on it, and is sent like an
access token (`Authorization: Bearer axk1_…`; the key names its tenant, so no other header
is needed). Creating a key, like adding a passkey, asks
for the user's current password, and resetting a password removes every key and passkey
of that account (except passkeys that are the only second step of a role requiring two-step
sign-in). Users can turn on two-step sign-in
with an authenticator app (TOTP) and get one-time recovery codes
(`/api/v1/auth/me/mfa`). Every change is kept in an append-only audit log — who,
what, which record, when, before and after — readable at `/api/v1/audit` with the
`audit.read` permission, exportable and checkable for tampering ([`docs/AUDIT.md`](AUDIT.md)). Background jobs live in the database too (no Redis): retried
with backoff, kept when they fail for good (`autoxide jobs failed`, `autoxide jobs
retry`), and run on a schedule when a module asks. `AUTOXIDE_PROCESS_ROLE` splits a
deployment into API processes and worker processes. Error messages come in English or
Vietnamese, chosen with the `Accept-Language` header. Write requests sent with an
`Idempotency-Key` header are safe to retry: a repeat returns the first result (except a
result holding a one-time secret, such as a new API key, which is never stored: the repeat
gets `409 idempotency_result_not_kept`). Mail
goes out through SMTP from the job queue (password reset, email verification). Files
are stored on local disk or in S3. AI agents call the system as tools over MCP at
`/mcp`, read its resources (the module list, the OpenAPI document) and prompts, and find their way from
`/llms.txt`, a page generated from the code.

What the core contains, in build order:

1. Foundation: configuration, database access, migrations per module, the module
   contract, one error type, HTTP under `/api/v1`, OpenAPI, health checks, logs,
   metrics, tracing, CLI
2. Login, roles and permissions, API keys for machines and AI agents
3. MFA (TOTP and recovery codes)
4. Events and an append-only audit log
5. A job queue stored in the database (no Redis)
6. i18n (English, Vietnamese) and idempotency keys
7. Email, password reset, email verification
8. File storage (local disk and S3)
9. An MCP endpoint so AI agents can call the system as tools
10. A sample module and a guide for writing modules
11. Tooling and deployment: data copy between SQLite and PostgreSQL, benchmarks,
    Docker, backup and restore, a one-command check (`./gate.sh`)
12. Passkeys; 13–14. account management, webhooks, a hardened API contract
15. Organizations and identity: an organization tree in each tenant (head office, regions,
    stores…) with permissions scoped to a unit or a branch, settings inherited down the tree,
    a website per unit; end-user accounts apart from staff, invitations,
    sign-in links, delegation down chains of tenants, time-limited support access; the official
    list of Vietnamese administrative units for addresses ([`docs/ADDRESS.md`](ADDRESS.md))
16. Notifications: security and transactional messages by email, SMS, web and mobile
    push and an in-app inbox, with templates, branding and per-user preferences
    ([`docs/NOTIFICATIONS.md`](NOTIFICATIONS.md))

Business modules (catalog, orders, content, media…) are not part of the core, nor are the
contracts only they would use (payments, e-invoices, page blocks…): a module of yours declares such a
contract itself. The core keeps the general ones (SMS, push, mail, file
storage). The core calls no AI provider: AI agents work with it as API and MCP
clients.

## Accounts, files, mail and webhooks in detail

Each client address may make 600 requests a minute by default
(`AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE`), and an email is locked for 15 minutes after
5 failed sign-ins. Behind a reverse proxy, set `AUTOXIDE_HTTP_CLIENT_IP_HEADER` (for
example to `X-Forwarded-For`) so that clients are told apart by their own address
rather than the proxy's.

Users can also sign in with a passkey (Face ID, fingerprint, security key) instead of a
password. Set `AUTOXIDE_AUTH_PASSKEY_RP_ID` to your site's domain (and
`AUTOXIDE_AUTH_PASSKEY_ORIGINS` when your web app runs on a subdomain); a signed-in user
adds one with `POST /api/v1/auth/me/passkeys/registration` and `POST /api/v1/auth/me/passkeys`,
and signs in with `POST /api/v1/auth/login/passkey/options` and
`POST /api/v1/auth/login/passkey` — no email needed. The `options` returned go straight to
`PublicKeyCredential.parseCreationOptionsFromJSON()` / `parseRequestOptionsFromJSON()` in the
browser.

Signing in with Google, Microsoft, GitHub or any OpenID Connect provider is off by default;
turn it on with `AUTOXIDE_AUTH_OIDC=true`, then each tenant adds its providers with
`POST /api/v1/auth/oidc-providers` (permission `auth.oidc.manage`). An existing account is linked
only when both sides have verified the email, and two-step sign-in still applies. See
[`docs/guides/oidc.md`](guides/oidc.md).

Users with the `files.upload` permission upload a file in three steps, the same on disk,
S3 or R2: `POST /api/v1/files/uploads` gives an address, the client sends the bytes there,
then `POST /api/v1/files/uploads/{id}/complete` checks them (size, SHA-256, the real type
read from the content) and creates the file ([guide](guides/files.md)). They list,
download (`GET /api/v1/files/{id}/content`) and delete their own files; `files.manage`
reaches everyone's. Files are limited to 5 GiB (`AUTOXIDE_FILES_MAX_BYTES`) and, when you
set `AUTOXIDE_FILES_ALLOWED_TYPES` (for example `image/*,application/pdf`), to those
media types.

Uploaded files are stored in `data/files` until you set `AUTOXIDE_FILES_S3_BUCKET`
(with `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, and `AWS_ENDPOINT_URL`
for an S3-compatible service such as Cloudflare R2). Back up `data/files` together with
the database.

Mail is written as `.eml` files to `data/mail` until you set `AUTOXIDE_MAIL_SMTP_URL`
(for example `smtps://user:password@smtp.example.com:465`) and `AUTOXIDE_MAIL_FROM`.

A user who forgot their password calls `POST /api/v1/auth/password-reset` with their
email and receives a one-time token by mail, valid for 30 minutes; they then call
`POST /api/v1/auth/password-reset/confirm` with the token and a new password. The
answer is the same whether or not the email has an account. Set
`AUTOXIDE_AUTH_PASSWORD_RESET_URL` (for example
`https://app.example.com/reset?token={token}`) to send a link to your own page
instead of the bare token.

Signed-in users change their own password with `POST /api/v1/auth/me/password`
(the current password is required). An administrator can give the first password to
an account created without one (`PUT /api/v1/auth/users/{id}/password`), but cannot
replace a password someone already has.

Each sign-in is a session, named by the `session_id` in the token response. Users see
their sessions — device and last activity — at `GET /api/v1/auth/me/sessions`, sign one
out with `DELETE /api/v1/auth/me/sessions/{id}`, or every other one with
`DELETE /api/v1/auth/me/sessions?keep={their session_id}`. Users download everything the
server keeps about them with `GET /api/v1/auth/me/export` and delete their account with
`DELETE /api/v1/auth/me` (current password required); every module then deletes its data
about them. Administrators find users with `GET /api/v1/auth/users?search=ada`, sign a
user out everywhere (`DELETE /api/v1/auth/users/{id}/sessions`) and delete accounts
(`DELETE /api/v1/auth/users/{id}`). An administrator cannot act this way on someone who
holds permissions they lack.

Other systems receive events through webhooks: with the `webhooks.manage` permission,
register an `https://` address and the events it wants at `POST /api/v1/webhooks` (the
list of events is at `GET /api/v1/webhooks/events`). Each event is sent as a signed
`POST` following [Standard Webhooks](https://www.standardwebhooks.com), so the receiver
can check it with an existing library and the secret returned at creation. Failed
deliveries are retried for about two hours; `GET /api/v1/webhooks/{id}/deliveries` shows
what was sent and what failed. Webhooks go only to public addresses: an address in a
private or local network (`localhost`, `10.x`, `192.168.x`, `169.254.x`…) is refused,
unless `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true` because the receivers run in your
own network. A test event checks an endpoint; the old secret can keep signing for up to 72 hours
after it is replaced; an endpoint failing for 5 days is turned off, and its failed
deliveries are sent again in one call once it works — see
[the webhooks guide](guides/webhooks.md).

New accounts receive a mail asking to confirm their address; the token in it (valid
24 hours) is confirmed with `POST /api/v1/auth/email-verification/confirm`, and
`email_verified_at` then shows when. To change their email, users call
`POST /api/v1/auth/me/email` with the new address and their password: the email
changes only once the new address is confirmed the same way. The old address then gets a
mail saying so, with a token (valid 7 days) to report a change the owner did not make:
`POST /api/v1/auth/email-change/report` signs the account out everywhere, removes its
password, passkeys and API keys (two-step sign-in with TOTP stays, and so do passkeys that are
the only second step of a role requiring two-step sign-in), gives the old address back when it is still free, and sends a password-reset mail there. Set
`AUTOXIDE_AUTH_EMAIL_VERIFICATION_URL` and `AUTOXIDE_AUTH_EMAIL_CHANGE_REPORT_URL` to link
these mails to your own pages.

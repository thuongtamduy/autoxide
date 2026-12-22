# Building a mobile or desktop app

Read when: you build a phone, desktop or point-of-sale app on the API. Shared client rules (tokens, refresh, errors, retries): [web app](web-app.md); this page has only what differs.

## Client

- TypeScript SDK ([`sdk/typescript`](../../sdk/typescript/)) for React Native and Node. No official Swift, Kotlin or Dart SDK: generate one from `/api/v1/openapi.json` or call REST directly.
- Every write you may retry: `Idempotency-Key`, kept across retries ([conventions](../openapi.json)) — phone networks drop answers.

## Tokens

- Keep both tokens in the platform's secure store (Keychain; Keystore-backed storage on Android), never plain preferences.
- Refresh from one place in the app, one at a time (two screens refreshing with the same token end the session). Save the new refresh token before using the new access token. `401` from `/refresh` → sign-in screen. Details: [authentication](authentication.md).
- Programs without a person (kiosk, sync service) use an [API key](api-keys.md).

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

<!-- example: refresh -->
```bash
curl -sS "$API/api/v1/auth/refresh" --json '{"refresh_token":"'"$REFRESH"'"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

## Google, Microsoft, GitHub (PKCE)

The server runs the authorization-code flow with PKCE and keeps verifier, `state` and `nonce`; the app holds no client secret. The provider's `redirect_uris` holds the app's return address: a claimed HTTPS link (Universal Link / App Link) or a custom scheme (`com.example.app:/sign-in/callback`). Setup: [OIDC](oidc.md).

1. `POST /api/v1/auth/oidc/{slug}/start` with `{"redirect_uri": …}`.
2. Open `authorization_url` in the system sign-in browser (`ASWebAuthenticationSession`, Custom Tabs, `flutter_web_auth_2`) — not an embedded web view, which providers refuse.
3. Send `code` and `state` unchanged to `POST /api/v1/auth/oidc/{slug}/callback`; the answer equals `/login` (tokens, or `202` + `mfa_token`).

Provider list for the sign-in screen (`404` here: outside sign-in is off on this server):

<!-- example: providers -->
```bash
curl -sS "$API/api/v1/auth/oidc/providers"
# expect: 404
```

## Push notifications

Register the device after sign-in and on every app start (registering again only updates it):

<!-- example: register-device -->
```bash
curl -sS "$API/api/v1/notifications/me/device-tokens" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"platform":"ios","token":"apns-device-token-from-the-os","app_id":"com.example.app","locale":"vi"}'
# expect: 201
# save: DEVICE=.data.id
```

- `platform`: `ios` (APNs) or `android` (FCM); `app_id`: bundle id / package name; `locale` picks the message language.
- On sign-out: `DELETE /api/v1/notifications/me/device-tokens/{id}`. The server drops tokens the push service reports invalid.
- What reaches the phone follows `/api/v1/notifications/me/preferences`; the same messages are in `/api/v1/notifications/me/inbox`. Without a push provider set up on the server, devices still register.

## Photos

Same upload flow as every file ([files](files.md)). Declare the size of the exact bytes you send (after resizing). Send with a background task (iOS background upload, `WorkManager`); after a cut, `GET /api/v1/files/uploads/{id}/parts` says what arrived.

<!-- example: start-upload -->
```bash
curl -sS "$API/api/v1/files/uploads" -H "Authorization: Bearer $TOKEN" \
  -H 'Idempotency-Key: 0193e3a4-7b1c-7f00-9a51-6f2b8c0d4e11' \
  --json '{"name":"shelf.jpg","content_type":"image/jpeg","size":482113}'
# expect: 201
```

## Offline sync

Kinds of records that can be synced (each module adds its own; the sample `notes` adds `notes.notes`, none here):

<!-- example: sync-resources -->
```bash
curl -sS "$API/api/v1/kernel/sync/resources" -H "Authorization: Bearer $TOKEN"
```

Each kind has a list endpoint (`path`) and a change feed (`changes`):

1. **First time:** read the list ([conventions](../openapi.json)), then `GET <changes>` without cursor; keep the `cursor` of the last change applied.
2. **Catch up:** `GET <changes>?cursor=…` until `pagination.next_cursor` is `null`. Each item is the record **as it is now** (safe to reapply) or `deleted: true` (also when access was lost).
3. **`410 sync_cursor_expired`:** the cursor is older than retention (`AUTOXIDE_SYNC_RETENTION_DAYS`) or than a split / merge of the tenant — drop the local copy, start at 1.
4. **Offline writes:** queue each with its own `idempotency_key` and the record's `version` (`ETag`); send the queue with `POST /api/v1/kernel/sync/batch`:

```json
{
  "operations": [
    {
      "id": "w-1",
      "method": "PATCH",
      "path": "/api/v1/notes/0193f1c2-5a7e-7c3d-8e21-4b6f0a9d2c11",
      "idempotency_key": "w-1",
      "if_match": "\"3\"",
      "body": { "title": "Shelf B restocked" }
    }
  ]
}
```

Each operation runs exactly as its REST endpoint (same permissions, checks, answers) and gets its own result; one failure does not stop the others; sending a write again with its `idempotency_key` does not repeat done work. With the results in hand, send again only the writes that answered `429` or `503`; if the answer was lost, send the whole batch again — each time with a new `Idempotency-Key` header. `412`: `body.current` is the server's record — merge or ask the user, queue a new write. The server never merges.

## Real-time events

[Server-Sent Events](realtime-events.md) only while in the foreground; in the background rely on push, and reopen with `last_event_id` on return.

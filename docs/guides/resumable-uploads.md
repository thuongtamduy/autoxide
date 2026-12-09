# Uploading large files in parts (resumable)

Vietnamese: [`resumable-uploads.vi.md`](resumable-uploads.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`). They run as tests against every build, so they match the server of this version.

An **upload session** sends a large file as numbered parts, one request each. When the connection drops you ask the server which parts arrived and send only the rest; parts can go in any order, several at once. When every part is there you **complete** the session and the parts become one file, exactly like a file sent with `POST /api/v1/files`. It works the same whether the server keeps files on its own disk or on S3 (`/api/v1/files/upload-sessions`).

If files are on S3 and your client can reach S3 directly, a file up to 5 GiB can also skip the server entirely: see [Uploading large files straight to storage](direct-uploads.md). Upload sessions work everywhere, resume after a cut, and take files up to `AUTOXIDE_FILES_SESSION_MAX_BYTES` (5 GiB by default, up to 64 GiB).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## 1. Start a session

Give the file's name, media type and exact size in bytes. Optionally choose `part_size` (the server picks 8 MiB otherwise, more for a file that would need over 10 000 parts; at most `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES`, 64 MiB by default) and give the SHA-256 of the whole file (64 hex digits, e.g. `sha256sum file`), which is checked when you complete. Every problem is reported at once (`422`). The session holds the whole size in the tenant's storage quota from now on (`403 limit_exceeded` if it cannot fit), until the file is created or the session is cancelled, expires or fails.

This example sends `hello world` (11 bytes) in parts of 6 bytes: part 1 is `hello `, part 2 is `world`.

<!-- example: start-session -->
```bash
curl -sS "$API/api/v1/files/upload-sessions" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"hello.txt","content_type":"text/plain","size":11,"part_size":6,"sha256":"b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"}'
# expect: 201
# save: SESSION=.data.id
```

The answer has `part_count` (here 2), `part_size` and `expires_at`. A session that receives no part before `expires_at` is removed with its parts; every part received pushes `expires_at` later (24 hours by default, `AUTOXIDE_FILES_SESSION_HOURS`), but never past 7 times that after the session started. Keep the session `id` somewhere that survives a restart of your app.

## 2. Send the parts

Send each part as the raw body of `PUT /api/v1/files/upload-sessions/{id}/parts/{number}` (numbers start at 1), with the part's own SHA-256 in `sha256`. Every part but the last is exactly `part_size` bytes. A part with the wrong size or SHA-256 is not kept (`422 files.part_mismatch`); sending a part again replaces it, so a retry is always safe.

<!-- example: put-part-2 -->
```bash
curl -sS -X PUT "$API/api/v1/files/upload-sessions/$SESSION/parts/2?sha256=486ea46224d1bb4fb680f34f7c9ad96a8f24ec88be73ea8e5a6c65260e9cb8a7" \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/octet-stream' --data-binary @hello-part-2.txt
# expect: 200
```

## 3. After a cut: ask what arrived

`received_parts` and `received_bytes` say how far the session got; `GET …/parts` lists the parts received, in part order (paged like every list). Send the numbers that are missing.

<!-- example: session-progress -->
```bash
curl -sS "$API/api/v1/files/upload-sessions/$SESSION" -H "Authorization: Bearer $TOKEN"
# expect: 200
```

<!-- example: list-parts -->
```bash
curl -sS "$API/api/v1/files/upload-sessions/$SESSION/parts" -H "Authorization: Bearer $TOKEN"
# expect: 200
```

Here part 1 is missing, so completing now answers `409 files.upload_session_incomplete` (the message names the first missing part):

<!-- example: complete-too-early -->
```bash
curl -sS -X POST "$API/api/v1/files/upload-sessions/$SESSION/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 409
```

<!-- example: put-part-1 -->
```bash
curl -sS -X PUT "$API/api/v1/files/upload-sessions/$SESSION/parts/1?sha256=5e3235a8346e5a4585f8c58562f5052b8fe26a3bb122e1e96c76784964dfc461" \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/octet-stream' --data-binary @hello-part-1.txt
# expect: 200
```

## 4. Complete

Putting a large file together takes a while, so the server does it in the background: completing answers `202` with the session in `status` `completing` (`Location` is the session). The session then takes no more parts and cannot be cancelled.

<!-- example: complete-session -->
```bash
curl -sS -X POST "$API/api/v1/files/upload-sessions/$SESSION/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 202
```

Follow the session until it ends (every few seconds; a few GiB take minutes):

<!-- example: follow-session -->
```bash
curl -sS "$API/api/v1/files/upload-sessions/$SESSION" -H "Authorization: Bearer $TOKEN"
# expect: 200
```

- `status` `completed`: the file exists; its id is `file_id` (the same as the session's). It is like a file sent with `POST /api/v1/files` (same checks, `files.file_uploaded` event); download it with `GET /api/v1/files/{file_id}/content`.
- `status` `pending` with `error` `files.upload_session_mismatch`: the parts put together do not have the SHA-256 you declared. Send the right parts again (each replaces the one with its number), then complete again.
- `status` `failed` (`error` `files.upload_session_failed`): the storage kept failing; the parts were removed. Start a new session.

Calling complete again answers `202` with the session as it stands, without starting the work twice, so retrying is safe. Completing too early answers `409 files.upload_session_incomplete`; an expired session answers `409 files.upload_session_expired`.

## Cancelling

`DELETE /api/v1/files/upload-sessions/{id}` removes a session and its parts (`204`) and gives its room in the quota back. A session being completed or completed cannot be cancelled (`409 files.upload_session_completing` / `files.upload_session_completed`): delete the file instead.

## Who can do what

Starting a session needs `files.upload`. Sending parts, reading, completing and cancelling a session need `files.upload` for your own sessions, or `files.manage` for anyone's; the file belongs to whoever started the session. Someone else's session answers `404`, as if it did not exist.

## For AI agents (MCP)

The tools `files.start_upload_session`, `files.upload_part` (the part base64-encoded: choose a small `part_size`), `files.get_upload_session`, `files.list_upload_parts`, `files.complete_upload_session` and `files.cancel_upload_session` do the same, with the same permissions. `files.complete_upload_session` answers with the session in `completing`: call `files.get_upload_session` until it is `completed`.

## Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `AUTOXIDE_FILES_SESSION_MAX_BYTES` | `5368709120` (5 GiB) | Largest file, up to 64 GiB. |
| `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES` | `67108864` (64 MiB) | Largest part (one request); also mind `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`. |
| `AUTOXIDE_FILES_SESSION_HOURS` | `24` | How long a session waits for its next part (1 to 168); a session lives at most 7 times that. |

Parts are kept in the same storage as files, under `files-parts/`, until the session is completed, cancelled or removed; then a background job deletes them. Completing reads the parts back once and writes the file, so plan for about twice the file's size in storage while a session completes.

# Uploading files

Vietnamese: [`files.vi.md`](files.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`), and the TypeScript SDK (`sdk/typescript`). They run as tests against every build, so they match the server of this version.

There is **one way** to upload a file, whatever the server stores files on — its own disk, Amazon S3, Cloudflare R2 or another S3-compatible service. Your client never sends file bytes in the body of an ordinary API call:

1. **Start** an upload: `POST /api/v1/files/uploads` with the file's name, type and size. The answer says where to send the bytes (a URL, a method and headers).
2. **Send** the bytes there with exactly that method and headers. On S3 or R2 it is a signed URL of the bucket; on disk it is an address of this API with a signed `token` in it. Neither needs your sign-in.
3. **Complete** the upload: `POST /api/v1/files/uploads/{id}/complete`. The server reads the bytes back, checks them and creates the file.

Write this once: switching the server from disk to S3 or R2 changes nothing in your client.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## 1. Start the upload

Give the file's name, media type and exact size in bytes; give its SHA-256 too if you have it (64 hex digits, e.g. `sha256sum file`) — it is checked at the end, and S3 refuses other bytes outright. Every problem is reported at once (`422`). From now on the upload holds its size in the tenant's storage quota (`403 limit_exceeded` if it does not fit), until it completes, is cancelled, fails or expires.

This example uploads `hello world` (11 bytes).

<!-- example: start-upload -->
```bash
curl -sS "$API/api/v1/files/uploads" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"hello.txt","content_type":"text/plain","size":11,"sha256":"b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"}'
# expect: 201
# save: ID=.data.id
# save: URL=.data.target.url
```

The answer has the upload's `id` (also the id of the file it becomes), `part_count`, `part_size`, `expires_at` and, for a file that goes in one part, `target`:

```json
{"data": {"id": "0193f2a0-…", "status": "pending", "size": 11, "part_size": 11, "part_count": 1,
  "target": {"method": "PUT", "url": "/api/v1/files/uploads/0193f2a0-…/parts/1?token=1765363200-9f2c…",
    "headers": {"content-length": "11"}, "expires_at": "2026-12-10T11:00:00Z"},
  "expires_at": "2026-12-11T10:00:00Z", "…": "…"}}
```

On S3 the same `target` points at the bucket instead, for example
`"url": "https://my-bucket.s3.amazonaws.com/files-parts/0193f2a0-…/…?X-Amz-Signature=…"` with the headers
`content-type` and `x-amz-checksum-sha256`.

## 2. Send the bytes

Send the bytes as the body of `target.method` to `target.url`, with exactly `target.headers`, before `target.expires_at` (an hour by default, `AUTOXIDE_FILES_UPLOAD_LINK_SECONDS`). Do not add your `Authorization` header: the URL carries its own permission. A `url` that starts with `/` is an address of this API (the server has no public address set, `AUTOXIDE_HTTP_PUBLIC_URL`): put your API address in front of it.

<!-- example: send-bytes -->
```bash
curl -sS -X PUT "$API$URL" -H 'Content-Type: application/octet-stream' --data-binary @hello.txt
# expect: 200
```

Sending again replaces what was sent, so a retry is always safe. On disk the server stops reading at the declared size and answers `422 files.part_mismatch` for bytes of the wrong size; a wrong or expired address answers `403` (`files.upload_link_invalid`, `files.upload_link_expired`), like S3.

## 3. Complete the upload

<!-- example: complete-upload -->
```bash
curl -sS -X POST "$API/api/v1/files/uploads/$ID/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 200
# save: FILE=.data.file.id
```

The server reads the bytes back and checks them:

- the size and the SHA-256 (if you gave one) must match, or the upload fails with `422 files.upload_mismatch`;
- the **real type** is read from the first bytes (magic bytes). It must be allowed here (`AUTOXIDE_FILES_ALLOWED_TYPES`), or the upload fails with `415 files.type_not_allowed` naming the real type. It must be in the same group as the declared type (`image/…`, `video/…`, `application/…`): a file declared `image/png` that is a program or a web page fails with `422 files.type_mismatch`. Within the group the file keeps the real type (declared `image/jpg`, really PNG: the file is `image/png`). A declared text type (`text/*`, JSON, XML, SVG…) must be UTF-8 without binary bytes. A type without a recognizable signature keeps the declared type.

Then the file is created like any other (event, virus scan, quota) and the answer is `200` with `status` `completed` and the `file`. Calling it again answers the same way. A failed upload's bytes are removed and its quota given back; start a new upload. `409 files.upload_incomplete` means the bytes have not arrived yet: send them, then complete again.

The file is downloadable as usual (unless the virus scanner still has to clear it):

<!-- example: download -->
```bash
curl -sS "$API/api/v1/files/$FILE/content" -H "Authorization: Bearer $TOKEN"
# expect: 200
```

### Declaring the wrong type

Here the same bytes are declared as a PNG image. Sending works; completing finds text, not PNG, and the upload fails:

<!-- example: start-wrong-type -->
```bash
curl -sS "$API/api/v1/files/uploads" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"photo.png","content_type":"image/png","size":11}'
# expect: 201
# save: WRONG=.data.id
# save: WRONG_URL=.data.target.url
```

<!-- example: send-wrong-type -->
```bash
curl -sS -X PUT "$API$WRONG_URL" -H 'Content-Type: application/octet-stream' --data-binary @hello.txt
# expect: 200
```

<!-- example: complete-wrong-type -->
```bash
curl -sS -X POST "$API/api/v1/files/uploads/$WRONG/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 422
```

## Large files: parts

A file larger than `part_size` (8 MiB by default, `AUTOXIDE_FILES_UPLOAD_PART_BYTES`) has `part_count` parts and no `target`. Every part but the last is exactly `part_size` bytes. Get each part's address from `GET /api/v1/files/uploads/{id}/parts` (paged like every list, `limit` up to 200):

```json
{"data": [{"number": 1, "size": 8388608, "received": false,
  "target": {"method": "PUT", "url": "…", "headers": {"content-length": "8388608"}, "expires_at": "…"}}, "…"],
  "pagination": {"limit": 50, "next_cursor": null}}
```

- Send the parts in any order, several at once if you like; sending a part again replaces it.
- **After a cut**, ask the same list again: `received` says which parts arrived; send the rest. Every call gives fresh addresses, so it is also how you renew addresses that expired.
- Then complete. Putting a large file together takes a while, so the answer is `202` with `status` `completing`; poll `GET /api/v1/files/uploads/{id}` until `status` is `completed` (the `file`) or `failed` (the `error`). A missing part answers `409 files.upload_incomplete` naming the first one; a part of the wrong size `422 files.part_mismatch` (send it again, then complete again).

An upload must be completed within `AUTOXIDE_FILES_UPLOAD_HOURS` (24 by default) of its start; after that it is removed with what was sent, by an hourly job. `DELETE /api/v1/files/uploads/{id}` cancels it earlier. The largest file is `AUTOXIDE_FILES_MAX_BYTES` (5 GiB by default, up to 64 GiB).

## Downloading

`GET /api/v1/files/{id}/content` sends the file (your own with `files.upload`, anyone's with `files.manage`), with its type, its size and its name as `attachment`. Only files the virus scanner cleared (or that were never scanned) can be downloaded.

- **Part of a file**: send `Range: bytes=start-end` (one range; `bytes=100-` and `bytes=-100` work too). The answer is `206` with `Content-Range`; a range outside the file answers `416 files.range_not_satisfiable` with `Content-Range: bytes */<size>`. Add `If-Range: <etag>` to get the whole file instead when it changed. Several ranges in one request get the whole file.
- **Without this API in between**: `GET /api/v1/files/{id}/download-url` gives an address that works for a few minutes (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, 5 by default) without sign-in — for a browser download, an `<img>` or a video player. On S3 or R2 it is a signed URL of the bucket and the bytes never pass through the server; on disk it is `GET /api/v1/files/{id}/download?token=…` of this API. Both take `Range`. Like a presigned S3 URL it cannot be revoked, only expire; on disk it also stops working as soon as the file is moved to the trash or quarantined.

<!-- example: download-range -->
```bash
curl -sS "$API/api/v1/files/$FILE/content" -H "Authorization: Bearer $TOKEN" -H 'Range: bytes=0-4'
# expect: 206
```

<!-- example: download-url -->
```bash
curl -sS "$API/api/v1/files/$FILE/download-url" -H "Authorization: Bearer $TOKEN"
# expect: 200
# save: DOWNLOAD=.data.url
```

<!-- example: download-by-url -->
```bash
curl -sS "$API$DOWNLOAD"
# expect: 200
```

## Sharing with a public link

Someone with `files.share` who may see a file can share it with a link that needs no sign-in. The link must end (`expires_at`, at most `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS` days away, 30 by default) and may allow only so many downloads (`max_downloads`; then every request counts as a whole download and `Range` is ignored):

```bash
curl -sS "$API/api/v1/files/$FILE/share-links" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"expires_at":"2026-12-31T00:00:00Z","max_downloads":5}'
```

The answer (`201`) holds the link in `url` — `/api/v1/files/shared/<token>` — **once**: the server keeps only a hash of the token. Anyone with it downloads the file with a plain `GET`. `GET /api/v1/files/{id}/share-links` lists a file's links with their `status` (`active`, `expired`, `used_up`, `revoked`) and `downloads`; `DELETE /api/v1/files/{id}/share-links/{link_id}` revokes one at once. Moving the file to the trash, or a virus found in it, revokes all its links (restoring the file does not bring them back). Creating, revoking and every download are recorded in the audit log. A dead link answers `410` (`files.share_link_revoked`, `files.share_link_expired`, `files.share_link_used_up`); an unknown one `404 files.share_link_not_found`.

## Thumbnails

Once an image (JPEG, PNG, WebP, still GIF) can be downloaded, the server makes thumbnails in the background, in the sizes of `AUTOXIDE_FILES_THUMBNAIL_SIZES` (longest side `256` and `1024` by default; `off` turns them off): never larger than the image, JPEG (WebP when the image has transparency). `GET /api/v1/files/{id}/variants` lists those made; `GET /api/v1/files/{id}/content?variant=256` (and `download-url?variant=256`) downloads one. Images that cannot be read, are larger than `AUTOXIDE_FILES_THUMBNAIL_MAX_PIXELS` or are animated get none; the file itself is not affected. Thumbnails count against the storage quota (a tenant without room left gets none) and go away with the file.

## Errors

| Status | `code` | What to do |
| --- | --- | --- |
| 403 | `files.upload_link_invalid`, `files.upload_link_expired` | Get fresh addresses: `GET /api/v1/files/uploads/{id}/parts` |
| 409 | `files.upload_incomplete` | Send the missing part(s), then complete again |
| 409 | `files.upload_expired`, `files.upload_failed` | Start a new upload |
| 409 | `files.upload_completing`, `files.upload_completed` | Nothing to send: poll the upload, or use its file |
| 413 | `files.part_too_large` | The part is larger than this server takes: check `part_size` |
| 415 | `files.type_not_allowed` | The real type is not accepted here |
| 422 | `files.part_mismatch` | Send that part again with the right bytes |
| 422 | `files.upload_mismatch`, `files.type_mismatch` | The upload failed: start again with the right file and type |
| 403 | `files.download_link_invalid`, `files.download_link_expired` | Get a fresh address: `GET /api/v1/files/{id}/download-url` |
| 404 | `files.variant_not_found` | No thumbnail of that size (yet): see `GET /api/v1/files/{id}/variants` |
| 404 | `files.share_link_not_found` | The share link is wrong |
| 410 | `files.share_link_revoked`, `files.share_link_expired`, `files.share_link_used_up` | Ask whoever shared the file for a new link |
| 416 | `files.range_not_satisfiable` | Ask for a range inside the file (`Content-Range` gives its size) |

## For AI agents (MCP)

The tools `files.start_upload`, `files.list_upload_parts`, `files.complete_upload`, `files.get_upload` and `files.cancel_upload` do the same with the same permissions; file bytes never travel through MCP. The agent sends the bytes to the `target` itself (an HTTP `PUT`), then calls `files.complete_upload`. `files.get_download_url` gives a download address for a file of any size (or a thumbnail, `variant`); `files.create_share_link`, `files.list_share_links` and `files.revoke_share_link` manage share links; `files.list_file_variants` lists thumbnails.

## Set up the bucket (S3, R2)

- **CORS**, for browsers: allow `PUT` from your website's origin with the headers `content-type` and `x-amz-checksum-sha256` — see "Uploads straight to S3" in [`docs/DEPLOY.md`](../DEPLOY.md).
- **Lifecycle**: add a rule that aborts incomplete multipart uploads after a day. The server aborts the ones it knows about, but a server that dies between starting a multipart upload and recording it leaves one behind.
- Cloudflare R2 works like S3 (`AWS_ENDPOINT_URL=https://<account>.r2.cloudflarestorage.com`). Parts carry no checksum header, because R2 does not take one per part; the server checks every part's size and reads the whole file back anyway.

## With the SDK

```ts
import { createClient } from "@autoxide/sdk";

const API = "https://api.example.com";
const api = createClient({ baseUrl: API, token: "axk1_…" /* read it from your secret store */ });
declare const file: File; // e.g. from <input type="file">

const upload = await api.post("/api/v1/files/uploads", {
  body: { name: file.name, content_type: file.type || "application/octet-stream", size: file.size },
});
const send = async (target: { method: string; url: string; headers: Record<string, string> }, body: Blob) => {
  const headers = { ...target.headers };
  delete headers["content-length"]; // the browser sets it
  const url = target.url.startsWith("/") ? API + target.url : target.url;
  const sent = await fetch(url, { method: target.method, headers, body });
  if (!sent.ok) throw new Error(`upload failed: ${sent.status}`);
};
if (upload.target) {
  await send(upload.target, file);
} else {
  const parts = await api.get("/api/v1/files/uploads/{id}/parts", { path: { id: upload.id }, query: { limit: 200 } });
  // A file of more than 200 parts: follow `pagination.next_cursor`.
  for (const part of parts.data) {
    const start = (part.number - 1) * upload.part_size;
    await send(part.target, file.slice(start, start + part.size));
  }
}
const done = await api.post("/api/v1/files/uploads/{id}/complete", { path: { id: upload.id } });
```

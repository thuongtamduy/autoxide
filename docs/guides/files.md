# Uploading files

Read when: your client uploads, downloads or shares files. One flow for disk, S3, R2 and any S3-compatible store — switching storage changes nothing in the client. File bytes never go in the body of an ordinary API call.

1. **Start**: `POST /api/v1/files/uploads` with name, type, exact size (and `sha256` if known). The answer says where to send the bytes.
2. **Send** the bytes to `target` (S3/R2: a signed bucket URL; disk: this API with a signed `token`).
3. **Complete**: `POST /api/v1/files/uploads/{id}/complete`; the server reads the bytes back, checks them, creates the file.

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

## 1. Start

- `sha256` (64 hex) is checked at the end; S3 refuses other bytes outright. All field errors at once (`422`).
- The upload holds its size in the tenant's storage quota (`403 limit_exceeded` if it does not fit) until it completes, is cancelled, fails or expires.
- The answer: `id` (also the future file's id), `part_size`, `part_count`, `expires_at`, and `target` (`method`, `url`, `headers`, `expires_at`) when the file fits in one part.

<!-- example: start-upload -->
```bash
curl -sS "$API/api/v1/files/uploads" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"hello.txt","content_type":"text/plain","size":11,"sha256":"b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"}'
# expect: 201
# save: ID=.data.id
# save: URL=.data.target.url
```

## 2. Send the bytes

- Use exactly `target.method` and `target.headers`, before `target.expires_at` (`AUTOXIDE_FILES_UPLOAD_LINK_SECONDS`). **No** `Authorization`: the URL carries its own permission.
- A `url` starting with `/` is this API (no `AUTOXIDE_HTTP_PUBLIC_URL` set): prefix your API address.
- A slow network is fine: on disk a request may take as long as an address stays valid (`AUTOXIDE_FILES_UPLOAD_LINK_SECONDS`), 12 hours at most, while bytes keep arriving, at 1 KiB per second or faster (else `503 request_body_too_slow`: send it again).
- Resending replaces what was sent: retries are safe. Disk stops at the declared size (`422 files.part_mismatch` for a wrong size); a wrong or expired address → `403 files.upload_link_invalid` / `files.upload_link_expired`, like S3.

<!-- example: send-bytes -->
```bash
curl -sS -X PUT "$API$URL" -H 'Content-Type: application/octet-stream' --data-binary @hello.txt
# expect: 200
```

## 3. Complete

<!-- example: complete-upload -->
```bash
curl -sS -X POST "$API/api/v1/files/uploads/$ID/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 200
# save: FILE=.data.file.id
```

Checks:

- Size and `sha256` must match → else `422 files.upload_mismatch`.
- The **real type** is read from the magic bytes. It must be allowed (`AUTOXIDE_FILES_ALLOWED_TYPES`) → else `415 files.type_not_allowed`; and in the declared type's group (`image/…`, `video/…`, `application/…`) → else `422 files.type_mismatch`. Within the group the real type wins (declared `image/jpg`, really PNG → `image/png`). Declared text types (`text/*`, JSON, XML, SVG…) must be UTF-8 without binary bytes. No recognizable signature → the declared type stays.

Then the file is created (event, virus scan, quota); the answer is `200`, `status: completed`, with `file`. Repeating answers the same. A failed upload's bytes are removed and quota returned: start a new one. `409 files.upload_incomplete`: bytes not there yet.

Declaring the bytes above as PNG: sending works, completing fails:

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

- Larger than `part_size` (`AUTOXIDE_FILES_UPLOAD_PART_BYTES`): `part_count` parts, no `target`. Every part but the last is exactly `part_size`.
- `GET /api/v1/files/uploads/{id}/parts` (paged, `limit` ≤ 200) gives each part's `target` and `received`. Send in any order, in parallel; resending replaces. **After a cut** or when addresses expired, list again: fresh addresses, and `received` says what arrived.
- Complete answers `202`, `status: completing`: poll `GET /api/v1/files/uploads/{id}` until `completed` (`file`) or `failed` (`error`). Missing part → `409 files.upload_incomplete` naming the first; wrong size → `422 files.part_mismatch` (resend, complete again).
- Complete within `AUTOXIDE_FILES_UPLOAD_HOURS` of the start, or an hourly job removes it. `DELETE /api/v1/files/uploads/{id}` cancels. Largest file: `AUTOXIDE_FILES_MAX_BYTES` (up to 64 GiB).

## Download

`GET /api/v1/files/{id}/content` (own files with `files.upload`, anyone's with `files.manage`), as `attachment`. Only files the virus scanner cleared (or never scanned).

- `Range: bytes=start-end` (one range; `bytes=100-`, `bytes=-100`) → `206` + `Content-Range`; outside → `416 files.range_not_satisfiable` with `Content-Range: bytes */<size>`. `If-Range: <etag>` gets the whole file if it changed. Several ranges → whole file.
- `GET /api/v1/files/{id}/download-url`: an address valid a few minutes (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`) without sign-in, for a browser, `<img>` or player. S3/R2: a signed bucket URL; disk, and an image with metadata anywhere: `GET /api/v1/files/{id}/download?token=…`. Both take `Range`. Cannot be revoked, only expire; on disk it also dies when the file is trashed or quarantined.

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

## Photos do not tell where they were taken

A photo often records its location, date and camera. Whatever someone can open without signing in — a public address, a share link, an address from `download-url` — sends an image **without its metadata** (EXIF, XMP, IPTC, comments, data appended to the picture). Always on, no setting; also for images made public before. Pixels are not re-encoded; rotation and colour profile stay. `Content-Length`, `ETag` and `Range` are those of the copy sent, so its SHA-256 is not the file's `sha256`.

- The original stays as uploaded: `GET /api/v1/files/{id}/content` gives whoever may download the file the exact bytes.
- Handled: JPEG, PNG, WebP, GIF, TIFF (up to 1000 pages, smaller copies of a page counted), HEIC, AVIF, JPEG XL in its container, JPEG 2000, ICO, BMP, SVG up to 20 MiB (pictures embedded in it too). Other than SVG, no limit on the size of the file.
- The server reads an image once before it first sends it. For a very large one that can take longer than a request may: `503 request_timeout`. The reading normally goes on meanwhile: repeat the request a little later (with a new `Idempotency-Key`, if it had one). Each server reads for itself, and leaves only a few such readings running per uploader.
- Any other image type (camera raw, Photoshop, a bare JPEG XL codestream…), an image with a part the server does not know, and a damaged image: `409 files.location_not_removable` when you make it public, share it or ask for an address; one already public answers `404`. The message says why. Save it as JPEG, PNG, WebP or AVIF.
- A module that sends a file of its record out of the system from a job takes this copy with `Attachments::open_cleaned`; `Attachments::open` gives it the original.
- An image attached to an e-mail is sent without its metadata too; one it cannot be removed from is refused ([mail.md](mail.md)).
- **Not** handled: videos, PDF and office documents, web pages (HTML), drawings (DWG, DXF, DjVu). They are sent as uploaded and may hold a location: check before you publish one.

## Delete

`DELETE /api/v1/files/{id}` moves a file to the trash (`POST …/restore` brings it back), `DELETE /api/v1/files/trash/{id}` deletes it for good. `409 files.file_kept`: a record of another module needs the file (a sold download, an accounting document) and nobody can delete it, `files.manage` included, until that record lets it go; `GET /api/v1/files/{id}/usages` names the record if the caller may see it. A module may hold its own copy of a file as evidence (a reported picture): the file is deleted as usual, and only that module reads the copy until its date. A file a module stored itself may have `expires_at`: it is deleted for good then, by an hourly job, unless a record still keeps it.

Several at once: `POST /api/v1/files/trash` and `POST /api/v1/files/trash/restore` take `{"ids": […]}`, up to 100. Each file is judged as if it came alone, and one refused does not stop the others, so the status is `200` even then: read `refused` and, per file, `outcome` (`changed`, `unchanged`, `refused` with a `code`). Send the same request again after a cut: what is done answers `unchanged`. `403` changed nothing.

**Look before deleting**: `GET /api/v1/files/{id}/usages` lists the records of other modules the file is attached to, last attached first. A record you may not see is still counted, as an item whose `record`, `kind`, `title` and `url` are `null`; `must_keep` tells the ones that block deletion. A record is named only to someone who holds `<module>.read` across the tenant, when its module registers that kind of record. A page that only copied the address of a public file is not known here.

## List, filter, name, describe and label

`GET /api/v1/files` lists your files (with `files.manage`, everyone's in the tenant), newest first, paged by cursor. Every filter given must match:

| Parameter | Matches |
| --- | --- |
| `owner_id` | Files of one uploader (another user's id needs `files.manage`) |
| `q` | Name search: every word typed is the start of a word of the name, ignoring case and accents (`bao cao` finds `Báo cáo 2026.pdf`). Best matches first, then by `order` |
| `content_type` | A full type (`application/pdf`) or a prefix ending in `/` or `/*` (`image/`) |
| `created_from`, `created_to` | Created at or after / at or before an RFC 3339 time |
| `scan_status` | `unscanned`, `pending_scan`, `clean`, `infected` or `scan_failed` |
| `label` | Files that carry this label, ignoring case |
| `attached_to` | Files attached to this record, `<module>.<kind>:<id>`, among those you may see anyway. Only for a record you may see, by the rule of `GET /api/v1/files/{id}/usages` ([above](#delete)), `files.manage` included; for any other, the answer is that of a record without files |

An invalid value is `422` naming every bad parameter. The MCP tool `files.list_files` takes the same arguments.

```bash
curl -sS "$API/api/v1/files?q=report&content_type=image/&created_from=2026-12-01T00:00:00Z&limit=20" \
  -H "Authorization: Bearer $TOKEN"
```

`PATCH /api/v1/files/{id}` renames a file (`{"name": "report-final.pdf"}`); the content and its type never change. The name is cleaned like at upload (surrounding spaces removed, 1 to 255 characters, not `.` or `..`, no `/`, `\`, control or invisible characters, else `422`) and becomes the name in `Content-Disposition` on download. Access is the same as for deleting: your own files with `files.upload`, anyone's with `files.manage`; a file you may not see is `404`. `GET /api/v1/files/{id}` returns an `ETag`; send it back in `If-Match` and a rename made meanwhile by someone else answers `412 precondition_failed` instead of being overwritten. Every change emits `files.file_updated` (`before` and `after` details). The MCP tool is `files.update_file` (`files.rename_file` only renames).

A picture library also gets:

- **`width`, `height`**: pixels as shown, after the rotation the camera asked for, known as soon as the upload completes. Set them on the `<img>` so the page does not jump. Read from JPEG, PNG, GIF, WebP, BMP, TIFF, HEIC and AVIF; `null` for other types (SVG, camera raw, JPEG XL) and unreadable images. Images stored by an earlier version of the server get theirs from an hourly job, up to 2,000 per hour; the `ETag` of the file changes then. One the storage cannot return is tried again a day later.
- **`alt_text`**: `PATCH /api/v1/files/{id}` with `{"alt_text": "A blue teapot"}`, at most 1000 characters; `null` removes it. One text per file: a site in several languages keeps its own words with the record that shows the picture. It is plain text, not HTML: escape it when you put it in a page. Modules get it with the public address of a public file (`Files::public_files`).
- **`labels`**: `PATCH /api/v1/files/{id}/labels` with `{"add": ["product photo"], "remove": ["draft"]}`; what you do not name stays, so two people can label at once. At most 20 per file, 50 characters each, kept in lower case. `GET /api/v1/files/labels` lists the labels in use with how many of your files carry each (`files.manage`: of everyone's), the most used first.

## Public share links

Needs `files.share` and access to the file. `expires_at` is required (at most `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS` away); `max_downloads` optional (then each request counts as a whole download and `Range` is ignored).

```bash
curl -sS "$API/api/v1/files/$FILE/share-links" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"expires_at":"2026-12-31T00:00:00Z","max_downloads":5}'
```

- The `url` (`/api/v1/files/shared/<token>`) is shown **once** (only a hash is kept); anyone with it downloads by plain `GET`.
- `GET /api/v1/files/{id}/share-links` lists links with `status` and `downloads`; `DELETE …/share-links/{link_id}` revokes at once. Trashing the file or a virus found revokes all its links (restore does not bring them back). Create, revoke and each download are audited.
- Dead link → `410` (`files.share_link_revoked` / `_expired` / `_used_up`); unknown → `404 files.share_link_not_found`.

## Withheld files

`withheld_at` set on a file: a record it is attached to is hidden (for example after a complaint). Its public address and share links answer `404`, and `PUT /api/v1/files/{id}/public` or a new share link answers `409 files.file_withheld`, until the module that owns the record shows it again. You still see and download your own file. When a record is deleted for good, a file no other record holds stops being public and its share links are revoked, also when you made it public yourself before it was attached; `files.file_unpublished` in the audit log says why (`reason`). If you still may, make it public again: the address stays the same.

## Thumbnails

Made in the background for downloadable JPEG, PNG, WebP and still GIF images, sizes from `AUTOXIDE_FILES_THUMBNAIL_SIZES` (`off` disables); never larger than the image; JPEG, or WebP with transparency. `GET /api/v1/files/{id}/variants` lists them; `content?variant=256` / `download-url?variant=256` fetch one (`404 files.variant_not_found` if absent). Unreadable, animated or over `AUTOXIDE_FILES_THUMBNAIL_MAX_PIXELS` images get none. Thumbnails count against the quota (none when it is full) and go with the file.

## Errors

| Status | `code` | Do |
| --- | --- | --- |
| 403 | `files.upload_link_invalid`, `files.upload_link_expired` | Fresh addresses: `GET /api/v1/files/uploads/{id}/parts` |
| 403 | `files.download_link_invalid`, `files.download_link_expired` | Fresh address: `GET /api/v1/files/{id}/download-url` |
| 409 | `files.location_not_removable` | Save the image as JPEG, PNG, WebP or AVIF and upload that |
| 409 | `files.file_withheld` | Wait until the record holding the file is shown again |
| 409 | `files.file_kept` | Do not retry: a record needs the file; end that need first, in the module of the record (`GET /files/{id}/usages` names it if you may see it) |
| 409 | `files.too_many_labels` | Remove labels in the same request |
| 409 | `files.upload_incomplete` | Send the missing part(s), complete again |
| 409 | `files.upload_expired`, `files.upload_failed` | Start a new upload |
| 409 | `files.upload_completing`, `files.upload_completed` | Poll the upload, or use its file |
| 413 | `files.part_too_large` | Check `part_size` |
| 415 / 422 | `files.type_not_allowed`, `files.upload_mismatch`, `files.type_mismatch` | Start again with the right file and type |
| 422 | `files.part_mismatch` | Resend that part |
| 503 | `request_body_too_slow` | Resend that part; smaller parts (`AUTOXIDE_FILES_UPLOAD_PART_BYTES`) help |

## MCP

Tools `files.update_file`, `files.rename_file`, `files.change_file_labels`, `files.list_labels`, `files.list_file_usages`, `files.delete_files`, `files.restore_files`, `files.start_upload`, `files.list_upload_parts`, `files.complete_upload`, `files.get_upload`, `files.cancel_upload`, `files.get_download_url`, share-link and variant tools mirror REST with the same permissions. Bytes never travel through MCP: the agent `PUT`s them to `target` itself.

## Bucket setup (S3, R2)

- **CORS** for browsers: allow `PUT` from your origin with headers `content-type` and `x-amz-checksum-sha256` — [uploads straight to S3](../OPERATIONS.md#uploads-straight-to-s3).
- **Lifecycle**: abort incomplete multipart uploads after a day (a server dying between starting and recording one leaves it behind).
- R2 = S3 with `AWS_ENDPOINT_URL=https://<account>.r2.cloudflarestorage.com`; parts carry no checksum header (R2 takes none per part), sizes are still checked and the whole file read back.

## TypeScript (parts included)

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

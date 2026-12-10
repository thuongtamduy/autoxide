# Tải file lên

Tiếng Anh: [`files.md`](files.md). Ví dụ dùng `curl` với `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`), và SDK TypeScript (`sdk/typescript`). Các ví dụ chạy như test với mọi bản build, nên luôn khớp máy chủ của phiên bản này.

Chỉ có **một cách** tải file lên, dù máy chủ lưu file ở đâu — ổ đĩa của chính nó, Amazon S3, Cloudflare R2 hay dịch vụ tương thích S3 khác. Client không bao giờ gửi nội dung file trong thân một lời gọi API thường:

1. **Bắt đầu** một lượt tải lên: `POST /api/v1/files/uploads` với tên, loại và cỡ của file. Câu trả lời cho biết gửi nội dung tới đâu (một URL, một method và các header).
2. **Gửi** nội dung tới đó, đúng method và header đã cho. Trên S3 hay R2 đó là URL đã ký của bucket; trên ổ đĩa đó là một địa chỉ của chính API này kèm `token` đã ký. Cả hai đều không cần đăng nhập.
3. **Hoàn tất** lượt tải lên: `POST /api/v1/files/uploads/{id}/complete`. Máy chủ đọc lại nội dung, kiểm tra rồi tạo file.

Viết một lần: đổi máy chủ từ ổ đĩa sang S3 hay R2 không đổi gì ở client.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## 1. Bắt đầu lượt tải lên

Đưa tên, loại nội dung và cỡ chính xác (byte) của file; có SHA-256 thì đưa luôn (64 chữ số hex, vd `sha256sum file`) — nó được kiểm lúc cuối, và S3 từ chối ngay nội dung khác. Mọi lỗi báo một lần (`422`). Từ lúc này lượt giữ cỡ của nó trong hạn mức dung lượng của khách (`403 limit_exceeded` nếu không đủ chỗ), tới khi hoàn tất, bị huỷ, hỏng hay hết hạn.

Ví dụ này tải lên `hello world` (11 byte).

<!-- example: start-upload -->
```bash
curl -sS "$API/api/v1/files/uploads" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"hello.txt","content_type":"text/plain","size":11,"sha256":"b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"}'
# expect: 201
# save: ID=.data.id
# save: URL=.data.target.url
```

Câu trả lời có `id` của lượt (cũng là id của file sẽ thành), `part_count`, `part_size`, `expires_at` và, với file gửi một phần, `target`:

```json
{"data": {"id": "0193f2a0-…", "status": "pending", "size": 11, "part_size": 11, "part_count": 1,
  "target": {"method": "PUT", "url": "/api/v1/files/uploads/0193f2a0-…/parts/1?token=1765363200-9f2c…",
    "headers": {"content-length": "11"}, "expires_at": "2026-12-10T11:00:00Z"},
  "expires_at": "2026-12-11T10:00:00Z", "…": "…"}}
```

Trên S3, cùng `target` đó trỏ tới bucket, ví dụ
`"url": "https://my-bucket.s3.amazonaws.com/files-parts/0193f2a0-…/…?X-Amz-Signature=…"` kèm các header
`content-type` và `x-amz-checksum-sha256`.

## 2. Gửi nội dung

Gửi nội dung làm thân request `target.method` tới `target.url`, đúng `target.headers`, trước `target.expires_at` (mặc định một giờ, `AUTOXIDE_FILES_UPLOAD_LINK_SECONDS`). Đừng thêm header `Authorization` của bạn: URL tự mang quyền. `url` bắt đầu bằng `/` là địa chỉ của chính API này (máy chủ chưa đặt địa chỉ công khai, `AUTOXIDE_HTTP_PUBLIC_URL`): ghép địa chỉ API của bạn vào trước.

<!-- example: send-bytes -->
```bash
curl -sS -X PUT "$API$URL" -H 'Content-Type: application/octet-stream' --data-binary @hello.txt
# expect: 200
```

Gửi lại thì thay nội dung đã gửi, nên thử lại luôn an toàn. Trên ổ đĩa máy chủ dừng đọc ở đúng cỡ đã khai và trả `422 files.part_mismatch` khi cỡ sai; địa chỉ sai hay hết hạn trả `403` (`files.upload_link_invalid`, `files.upload_link_expired`), như S3.

## 3. Hoàn tất lượt tải lên

<!-- example: complete-upload -->
```bash
curl -sS -X POST "$API/api/v1/files/uploads/$ID/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 200
# save: FILE=.data.file.id
```

Máy chủ đọc lại nội dung và kiểm:

- cỡ và SHA-256 (nếu đã khai) phải khớp, không thì lượt hỏng với `422 files.upload_mismatch`;
- **loại thật** đọc từ các byte đầu (magic bytes). Nó phải được phép ở đây (`AUTOXIDE_FILES_ALLOWED_TYPES`), không thì lượt hỏng với `415 files.type_not_allowed` nêu loại thật. Nó phải cùng nhóm với loại đã khai (`image/…`, `video/…`, `application/…`): file khai `image/png` mà là chương trình hay trang web thì hỏng với `422 files.type_mismatch`. Trong cùng nhóm, file mang loại thật (khai `image/jpg`, thật là PNG: file là `image/png`). Loại chữ đã khai (`text/*`, JSON, XML, SVG…) thì nội dung phải là UTF-8, không có byte nhị phân. Loại không có chữ ký nhận ra được thì giữ loại đã khai.

Rồi file được tạo như mọi file khác (event, quét virus, hạn mức) và câu trả lời là `200` với `status` `completed` và `file`. Gọi lại trả y như vậy. Nội dung của lượt hỏng bị xoá và hạn mức được trả lại; hãy bắt đầu lượt mới. `409 files.upload_incomplete` nghĩa là nội dung chưa tới: gửi đi rồi hoàn tất lại.

File tải xuống được như thường (trừ khi máy quét virus còn chưa cho qua):

<!-- example: download -->
```bash
curl -sS "$API/api/v1/files/$FILE/content" -H "Authorization: Bearer $TOKEN"
# expect: 200
```

### Khai sai loại

Ở đây cùng nội dung đó được khai là ảnh PNG. Gửi vẫn được; hoàn tất thấy nội dung là chữ, không phải PNG, và lượt hỏng:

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

## File lớn: từng phần

File lớn hơn `part_size` (mặc định 8 MiB, `AUTOXIDE_FILES_UPLOAD_PART_BYTES`) có `part_count` phần và không có `target`. Mọi phần trừ phần cuối đúng `part_size` byte. Lấy địa chỉ của từng phần ở `GET /api/v1/files/uploads/{id}/parts` (phân trang như mọi danh sách, `limit` tới 200):

```json
{"data": [{"number": 1, "size": 8388608, "received": false,
  "target": {"method": "PUT", "url": "…", "headers": {"content-length": "8388608"}, "expires_at": "…"}}, "…"],
  "pagination": {"limit": 50, "next_cursor": null}}
```

- Gửi các phần theo thứ tự nào cũng được, nhiều phần cùng lúc cũng được; gửi lại một phần thì thay phần đó.
- **Sau khi rớt mạng**, hỏi lại đúng danh sách đó: `received` cho biết phần nào đã tới; gửi phần còn lại. Mỗi lần gọi cho địa chỉ mới, nên đây cũng là cách làm mới địa chỉ đã hết hạn.
- Rồi hoàn tất. Ghép một file lớn mất một lúc, nên câu trả lời là `202` với `status` `completing`; hỏi `GET /api/v1/files/uploads/{id}` tới khi `status` là `completed` (`file`) hay `failed` (`error`). Thiếu phần thì `409 files.upload_incomplete` nêu phần thiếu đầu tiên; phần sai cỡ thì `422 files.part_mismatch` (gửi lại rồi hoàn tất lại).

Lượt phải hoàn tất trong `AUTOXIDE_FILES_UPLOAD_HOURS` (mặc định 24) giờ kể từ lúc bắt đầu; quá hạn thì bị một job chạy mỗi giờ xoá cùng nội dung đã gửi. `DELETE /api/v1/files/uploads/{id}` huỷ sớm hơn. File lớn nhất là `AUTOXIDE_FILES_MAX_BYTES` (mặc định 5 GiB, tối đa 64 GiB).

## Tải xuống

`GET /api/v1/files/{id}/content` gửi file (file của bạn với `files.upload`, của mọi người với `files.manage`), kèm loại, cỡ và tên dạng `attachment`. Chỉ file máy quét virus đã cho qua (hay không quét) mới tải được.

- **Một đoạn của file**: gửi `Range: bytes=đầu-cuối` (một đoạn; `bytes=100-` và `bytes=-100` cũng được). Câu trả lời là `206` kèm `Content-Range`; đoạn nằm ngoài file trả `416 files.range_not_satisfiable` kèm `Content-Range: bytes */<cỡ>`. Thêm `If-Range: <etag>` để nhận cả file khi file đã đổi. Nhiều đoạn trong một request thì nhận cả file.
- **Không qua API này**: `GET /api/v1/files/{id}/download-url` cho một địa chỉ dùng được vài phút (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, mặc định 5) mà không cần đăng nhập — cho trình duyệt tải về, thẻ `<img>` hay trình phát video. Trên S3 hay R2 đó là URL ký sẵn của bucket, byte không đi qua máy chủ; trên ổ đĩa đó là `GET /api/v1/files/{id}/download?token=…` của API này. Cả hai nhận `Range`. Như URL ký sẵn của S3, nó không thu hồi được, chỉ hết hạn; trên ổ đĩa nó còn thôi dùng được ngay khi file vào thùng rác hay bị cách ly.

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

## Chia sẻ bằng link công khai

Người có `files.share` và được xem một file có thể chia sẻ nó bằng một link không cần đăng nhập. Link phải có hạn (`expires_at`, không quá `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS` ngày, mặc định 30) và có thể giới hạn số lượt tải (`max_downloads`; khi đó mỗi request tính là một lượt tải cả file và `Range` bị bỏ qua):

```bash
curl -sS "$API/api/v1/files/$FILE/share-links" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"expires_at":"2026-12-31T00:00:00Z","max_downloads":5}'
```

Câu trả lời (`201`) chứa link ở `url` — `/api/v1/files/shared/<token>` — **một lần duy nhất**: máy chủ chỉ giữ băm của token. Ai có link thì tải file bằng một lệnh `GET` thường. `GET /api/v1/files/{id}/share-links` liệt kê link của một file kèm `status` (`active`, `expired`, `used_up`, `revoked`) và `downloads`; `DELETE /api/v1/files/{id}/share-links/{link_id}` thu hồi ngay một link. Đưa file vào thùng rác, hay file bị phát hiện virus, thu hồi mọi link của nó (khôi phục file không làm link sống lại). Tạo, thu hồi và mỗi lượt tải đều ghi vào audit log. Link đã chết trả `410` (`files.share_link_revoked`, `files.share_link_expired`, `files.share_link_used_up`); link không có trả `404 files.share_link_not_found`.

## Ảnh thu nhỏ

Khi một ảnh (JPEG, PNG, WebP, GIF tĩnh) tải xuống được, máy chủ dựng ảnh thu nhỏ ở nền, theo các cỡ của `AUTOXIDE_FILES_THUMBNAIL_SIZES` (cạnh dài `256` và `1024` theo mặc định; `off` để tắt): không bao giờ lớn hơn ảnh gốc, dạng JPEG (WebP khi ảnh có vùng trong suốt). `GET /api/v1/files/{id}/variants` liệt kê các ảnh đã dựng; `GET /api/v1/files/{id}/content?variant=256` (và `download-url?variant=256`) tải một ảnh. Ảnh không đọc được, lớn hơn `AUTOXIDE_FILES_THUMBNAIL_MAX_PIXELS` hay ảnh động thì không có ảnh thu nhỏ; bản thân file không bị ảnh hưởng. Ảnh thu nhỏ tính vào hạn mức dung lượng (khách hết chỗ thì không có) và bị xoá cùng file.

## Lỗi

| Mã trạng thái | `code` | Cần làm gì |
| --- | --- | --- |
| 403 | `files.upload_link_invalid`, `files.upload_link_expired` | Lấy địa chỉ mới: `GET /api/v1/files/uploads/{id}/parts` |
| 409 | `files.upload_incomplete` | Gửi (các) phần còn thiếu rồi hoàn tất lại |
| 409 | `files.upload_expired`, `files.upload_failed` | Bắt đầu lượt mới |
| 409 | `files.upload_completing`, `files.upload_completed` | Không còn gì để gửi: theo dõi lượt, hay dùng file của nó |
| 413 | `files.part_too_large` | Phần lớn hơn mức máy chủ này nhận: xem `part_size` |
| 415 | `files.type_not_allowed` | Loại thật không được nhận ở đây |
| 422 | `files.part_mismatch` | Gửi lại phần đó với đúng nội dung |
| 422 | `files.upload_mismatch`, `files.type_mismatch` | Lượt đã hỏng: bắt đầu lại với đúng file và đúng loại |
| 403 | `files.download_link_invalid`, `files.download_link_expired` | Lấy địa chỉ mới: `GET /api/v1/files/{id}/download-url` |
| 404 | `files.variant_not_found` | Chưa có ảnh thu nhỏ cỡ đó: xem `GET /api/v1/files/{id}/variants` |
| 404 | `files.share_link_not_found` | Link chia sẻ sai |
| 410 | `files.share_link_revoked`, `files.share_link_expired`, `files.share_link_used_up` | Xin người chia sẻ file một link mới |
| 416 | `files.range_not_satisfiable` | Xin một đoạn nằm trong file (`Content-Range` cho biết cỡ file) |

## Cho AI agent (MCP)

Các tool `files.start_upload`, `files.list_upload_parts`, `files.complete_upload`, `files.get_upload` và `files.cancel_upload` làm đúng như vậy với cùng permission; nội dung file không bao giờ đi qua MCP. Agent tự gửi nội dung tới `target` (một lệnh HTTP `PUT`), rồi gọi `files.complete_upload`. `files.get_download_url` cho địa chỉ tải một file cỡ bất kỳ (hay một ảnh thu nhỏ, `variant`); `files.create_share_link`, `files.list_share_links` và `files.revoke_share_link` quản lý link chia sẻ; `files.list_file_variants` liệt kê ảnh thu nhỏ.

## Thiết lập bucket (S3, R2)

- **CORS**, cho trình duyệt: cho phép `PUT` từ origin của website với các header `content-type` và `x-amz-checksum-sha256` — xem "Tải thẳng lên S3" trong [`docs/DEPLOY.vi.md`](../DEPLOY.vi.md).
- **Lifecycle**: thêm rule huỷ multipart upload dở sau một ngày. Máy chủ tự huỷ những multipart upload nó biết, nhưng máy chủ chết giữa lúc tạo một multipart upload và lúc ghi lại nó thì để sót một cái.
- Cloudflare R2 chạy như S3 (`AWS_ENDPOINT_URL=https://<account>.r2.cloudflarestorage.com`). Các phần không mang header checksum, vì R2 không nhận checksum cho từng phần; dù sao máy chủ cũng kiểm cỡ từng phần và đọc lại cả file.

## Với SDK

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

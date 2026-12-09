# Tải file lớn theo từng phần (nối lại được)

Tiếng Anh: [`resumable-uploads.md`](resumable-uploads.md). Ví dụ dùng `curl` với `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`). Các ví dụ chạy như test với mọi bản build, nên luôn khớp máy chủ của phiên bản này.

Một **phiên tải lên** (upload session) gửi file lớn thành các phần có số thứ tự, mỗi phần một request. Rớt mạng thì hỏi máy chủ những phần nào đã tới và chỉ gửi phần còn thiếu; các phần gửi theo thứ tự nào cũng được, nhiều phần cùng lúc cũng được. Khi đủ mọi phần, bạn **hoàn tất** phiên và các phần thành một file, y như file gửi bằng `POST /api/v1/files`. Cách này chạy giống nhau dù máy chủ giữ file trên ổ đĩa của nó hay trên S3 (`/api/v1/files/upload-sessions`).

Nếu file nằm trên S3 và client gọi thẳng được S3, file tới 5 GiB còn có thể bỏ qua máy chủ hoàn toàn: xem [Tải file lớn thẳng lên nơi lưu](direct-uploads.vi.md). Phiên tải lên chạy ở mọi nơi lưu, nối lại được sau khi rớt mạng, và nhận file tới `AUTOXIDE_FILES_SESSION_MAX_BYTES` (mặc định 5 GiB, tối đa 64 GiB).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## 1. Bắt đầu phiên

Cho biết tên file, loại nội dung và cỡ chính xác theo byte. Có thể chọn `part_size` (không chọn thì máy chủ lấy 8 MiB, lớn hơn với file cần quá 10 000 phần; tối đa `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES`, mặc định 64 MiB) và cho SHA-256 của cả file (64 chữ số hex, vd `sha256sum file`), được kiểm khi hoàn tất. Mọi lỗi báo một lần (`422`). Từ lúc này phiên giữ trọn cỡ file trong hạn mức dung lượng của khách (`403 limit_exceeded` nếu không vừa), tới khi file được tạo hay phiên bị huỷ, hết hạn hoặc hỏng.

Ví dụ gửi `hello world` (11 byte) thành các phần 6 byte: phần 1 là `hello `, phần 2 là `world`.

<!-- example: start-session -->
```bash
curl -sS "$API/api/v1/files/upload-sessions" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"hello.txt","content_type":"text/plain","size":11,"part_size":6,"sha256":"b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"}'
# expect: 201
# save: SESSION=.data.id
```

Câu trả lời có `part_count` (ở đây là 2), `part_size` và `expires_at`. Phiên không nhận được phần nào trước `expires_at` bị xoá cùng các phần của nó; mỗi phần nhận được đẩy `expires_at` lùi lại (mặc định 24 giờ, `AUTOXIDE_FILES_SESSION_HOURS`), nhưng không bao giờ quá 7 lần chừng đó kể từ lúc bắt đầu phiên. Hãy giữ `id` của phiên ở chỗ còn lại sau khi ứng dụng khởi động lại.

## 2. Gửi các phần

Gửi mỗi phần làm thân thô của `PUT /api/v1/files/upload-sessions/{id}/parts/{number}` (số thứ tự từ 1), kèm SHA-256 của chính phần đó trong `sha256`. Mọi phần trừ phần cuối đúng bằng `part_size` byte. Phần sai cỡ hay sai SHA-256 không được giữ (`422 files.part_mismatch`); gửi lại một phần thì thay phần cũ, nên thử lại lúc nào cũng an toàn.

<!-- example: put-part-2 -->
```bash
curl -sS -X PUT "$API/api/v1/files/upload-sessions/$SESSION/parts/2?sha256=486ea46224d1bb4fb680f34f7c9ad96a8f24ec88be73ea8e5a6c65260e9cb8a7" \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/octet-stream' --data-binary @hello-part-2.txt
# expect: 200
```

## 3. Sau khi rớt mạng: hỏi đã nhận tới đâu

`received_parts` và `received_bytes` cho biết phiên đã tới đâu; `GET …/parts` liệt kê các phần đã nhận theo số thứ tự (chia trang như mọi danh sách). Gửi những số còn thiếu.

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

Ở đây còn thiếu phần 1, nên hoàn tất lúc này trả `409 files.upload_session_incomplete` (thông báo nêu phần thiếu đầu tiên):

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

## 4. Hoàn tất

Ghép một file lớn mất một lúc, nên máy chủ làm việc đó ở nền: hoàn tất trả `202` kèm phiên ở `status` `completing` (`Location` là phiên). Từ lúc đó phiên không nhận phần và không huỷ được.

<!-- example: complete-session -->
```bash
curl -sS -X POST "$API/api/v1/files/upload-sessions/$SESSION/complete" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
# expect: 202
```

Theo dõi phiên tới khi nó kết thúc (vài giây một lần; vài GiB mất vài phút):

<!-- example: follow-session -->
```bash
curl -sS "$API/api/v1/files/upload-sessions/$SESSION" -H "Authorization: Bearer $TOKEN"
# expect: 200
```

- `status` `completed`: file đã có; ID của nó là `file_id` (trùng ID phiên). Nó giống file gửi bằng `POST /api/v1/files` (cùng các bước kiểm, event `files.file_uploaded`); tải về bằng `GET /api/v1/files/{file_id}/content`.
- `status` `pending` kèm `error` `files.upload_session_mismatch`: các phần ghép lại không có SHA-256 bạn đã khai. Gửi lại đúng các phần (mỗi phần thay phần cùng số), rồi hoàn tất lại.
- `status` `failed` (`error` `files.upload_session_failed`): nơi lưu lỗi liên tục; các phần đã bị xoá. Bắt đầu phiên mới.

Gọi hoàn tất lần nữa trả `202` với phiên như đang có, không làm việc hai lần, nên thử lại an toàn. Hoàn tất khi còn thiếu phần trả `409 files.upload_session_incomplete`; phiên đã hết hạn trả `409 files.upload_session_expired`.

## Huỷ

`DELETE /api/v1/files/upload-sessions/{id}` xoá một phiên cùng các phần của nó (`204`) và trả lại chỗ trong hạn mức. Phiên đang hoàn tất hay đã hoàn tất không huỷ được (`409 files.upload_session_completing` / `files.upload_session_completed`): hãy xoá file.

## Ai được làm gì

Bắt đầu phiên cần `files.upload`. Gửi phần, xem, hoàn tất và huỷ phiên cần `files.upload` với phiên của mình, hay `files.manage` với phiên của mọi người; file thuộc về người bắt đầu phiên. Phiên của người khác trả `404`, như không tồn tại.

## Cho AI agent (MCP)

Các tool `files.start_upload_session`, `files.upload_part` (phần mã hoá base64: chọn `part_size` nhỏ), `files.get_upload_session`, `files.list_upload_parts`, `files.complete_upload_session` và `files.cancel_upload_session` làm đúng việc trên, cùng permission. `files.complete_upload_session` trả phiên ở `completing`: gọi `files.get_upload_session` tới khi nó `completed`.

## Cấu hình

| Biến | Mặc định | Ý nghĩa |
| --- | --- | --- |
| `AUTOXIDE_FILES_SESSION_MAX_BYTES` | `5368709120` (5 GiB) | File lớn nhất, tối đa 64 GiB. |
| `AUTOXIDE_FILES_SESSION_PART_MAX_BYTES` | `67108864` (64 MiB) | Phần lớn nhất (một request); để ý cả `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`. |
| `AUTOXIDE_FILES_SESSION_HOURS` | `24` | Phiên chờ phần kế tiếp bao lâu (1 đến 168); một phiên sống tối đa 7 lần chừng đó. |

Các phần nằm cùng nơi lưu với file, dưới `files-parts/`, tới khi phiên hoàn tất, bị huỷ hay bị dọn; sau đó một job nền xoá chúng. Hoàn tất đọc lại các phần một lần rồi ghi file, nên trong lúc hoàn tất cần chừng gấp đôi cỡ file trên nơi lưu.

## D-20261128-etag-encoding · ETag mạnh của bản nén mang hậu tố cách nén; `If-Match` nhận danh sách — 2026-11-28 — agent quyết

Chủ đề: HTTP, REST, OpenAPI

Quyết định: lớp HTTP (ngoài lớp nén) thêm `-gzip` / `-br` vào ETag mạnh của response đã nén (`"123"` → `"123-gzip"`);
ETag yếu giữ nguyên. `IfMatch` và `if_none_match` của kernel đọc ETag có hậu tố như phiên bản gốc; `304` trả lại đúng ETag
client gửi. `If-Match` nhận danh sách (nhiều giá trị hay nhiều dòng header): bỏ ETag yếu (so mạnh), `*` thì không kiểm,
còn lại so với phiên bản **mới nhất** được nêu — bản ghi chỉ có một phiên bản nên khớp khi đó là bản mới nhất trong danh
sách, còn không thì 412, không bao giờ ghi đè lên phiên bản client không nêu.

Lý do: bước 71 G7. RFC 9110 §8.8.3: hai biểu diễn khác byte (nén và không nén) không được chung một ETag mạnh — cache trung
gian có thể ráp nhầm khúc `Range`. Hậu tố (cách Apache `mod_deflate` làm) giữ ETag mạnh nên `If-Match` vẫn dùng được; đổi
sang ETag yếu thì `If-Match` (so mạnh) không bao giờ khớp và mọi lệnh sửa của client đọc qua bản nén sẽ bị 412. Danh sách
so với bản mới nhất vì service nhận một phiên bản và kiểm ngay trong câu `UPDATE … WHERE updated_at = ?` (D-084); đọc trước
để so cả danh sách thì thêm một truy vấn ở đường ghi và mất tính nguyên tử.

Đã cân nhắc: ETag yếu cho bản nén (phá `If-Match`); bỏ ETag khi nén (mất `304` và chống ghi đè); kiểm từng phiên bản trong
danh sách (đổi chữ ký service của mọi module); giữ "danh sách luôn 412" (trái RFC, client chuẩn gửi danh sách bị từ chối).

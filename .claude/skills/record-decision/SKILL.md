---
name: record-decision
description: Ghi hay sửa một quyết định có ảnh hưởng lâu dài trong docs/DECISIONS.md — một file, chỉ ghi điều đang đúng, sửa thẳng tại chỗ. Dùng khi đổi hay thêm thư viện, đổi quy ước, cần ngoại lệ cho luật trong CLAUDE.md, chọn giữa hai thiết kế, bỏ mục lộ trình, hoặc chủ dự án "chốt" một điều. Không dùng cho chi tiết cài đặt thường ngày.
---

# Ghi một quyết định

`docs/DECISIONS.md` là trí nhớ của dự án giữa các phiên: agent phiên sau đọc nó để biết đã chốt gì, khỏi quyết lại hay
quyết ngược. File chỉ ghi **điều đang đúng**, chia theo chủ đề. Không có lịch sử, không có mã số: lịch sử nằm trong git.

## Khi nào ghi

Ghi khi việc vừa quyết sẽ ràng buộc việc sau: thêm / đổi / bỏ thư viện, đổi quy ước hay một luật của `CLAUDE.md` (kể cả
ngoại lệ), chọn một thiết kế giữa nhiều cách, bỏ hay dời mục lộ trình, chủ dự án chốt một điều. Không ghi chi tiết cài
đặt mà đọc code là thấy.

## Cách ghi

1. Tìm chủ đề hợp (`## …` trong file; mục lục ở đầu file). Có sẵn mục nói về cùng chuyện thì **sửa thẳng mục đó** — không
   thêm mục mới đặt cạnh mục cũ, không ghi "trước đây…", "thay …".
2. Một bullet = một quyết định, tiếng Việt (thuật ngữ kỹ thuật giữ tiếng Anh), dòng ≤ ~120 ký tự, dòng tiếp thụt 2
   dấu cách:
   ```
   - **<Tên ngắn>.** <Chốt gì, 1–2 câu.> (chủ dự án, <ngày>)
     Vì: <lý do, đánh đổi — khi không hiển nhiên>
     Căn cứ: <văn bản, điều, ngày hiệu lực; "do AI rà <ngày>" + nguồn>
     Giới hạn: <rủi ro / giới hạn đã chấp nhận>
   ```
   Chỉ ghi dòng có nội dung; cả mục thường ≤ 5 dòng. Ghi đủ tên lệnh, file, crate, cấu hình cần để làm theo; chi tiết
   cài đặt (cách code chạy từng bước) thì không — đó là việc của code; lý do an toàn mà code chưa nói thì viết comment
   `//` tại chỗ.
3. Chủ dự án quyết thì thêm "(chủ dự án)" (kèm ngày nếu có). Agent không tự đổi bullet có dấu này — muốn đổi thì hỏi.
4. Luật pháp lý: ghi căn cứ (văn bản, điều, ngày hiệu lực).
5. Quyết định làm một luật của `CLAUDE.md` sai đi thì sửa `CLAUDE.md` trong cùng commit; luật người ngoài cần biết thì
   sửa cả `AGENTS.md`.
6. Bỏ hẳn một quyết định (không còn đúng): xoá bullet đó.

Phiên con được sửa `docs/DECISIONS.md` (nó tự gộp vào `develop`, hay phiên gom của đợt gộp hộ — skill `ship`); xung đột khi gộp thì giữ cả hai ý, sửa câu cho khớp.

Không viết mã quyết định (`D-…`) ở đâu cả — trong code, comment hay tài liệu, lý do viết thẳng ra.

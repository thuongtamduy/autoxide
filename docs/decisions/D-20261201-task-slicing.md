## D-20261201-task-slicing · Chia việc cho phiên con: kernel trước, việc nhỏ một push, phần nhạy cảm tách riêng — 2026-12-01 — chủ dự án quyết

Chủ đề: Quy trình, gate, lộ trình

Bối cảnh: thử giữ phiên con sống (D-20261201-delegation-sessions) với module `plans`. Việc 1 (đổi kiểu thời gian, chỉ
module) xong trong 13,5 phút trên máy mới. Việc 2 giao là "bỏ 7 thư viện khai trực tiếp" kéo theo chuyển cả lớp web,
lớp database và sửa kernel: sửa kernel làm mọi crate phụ thuộc dịch lại (chậm như dịch từ đầu), phạm vi phình ra, và lẫn
phần chạm cách ly dữ liệu giữa khách (`#[record(scope = global)]`) vào cùng một lần push.

Quyết định (bổ sung D-20261201-delegation-sessions):

1. **Kernel trước.** Phiên làm module không sửa `crates/kernel` hay `crates/testkit`. Cần thêm gì vào kernel thì phiên
   dừng, báo phiên điều phối; điều phối giao thành việc riêng, gộp vào `develop` trước, rồi phiên module tách nhánh lại
   từ `origin/develop`.
2. **Việc nhỏ, phạm vi rõ, một push.** Mỗi việc một mục đích (vd kiểu thời gian → `Module::manifest` → lớp web → lớp
   `db`), lời giao nêu cả điều KHÔNG được làm. Việc kéo theo phần lớn hơn dự tính thì phiên dừng và báo, không tự mở
   rộng. Mỗi việc một nhánh, một push; điều phối gộp từng việc vào `develop` ngay khi đọc xong, không chờ cả chuỗi.
3. **Phần nhạy cảm tách riêng.** Thay đổi chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly dữ liệu giữa khách
   (vd chọn `scope` của Record) là một việc riêng, để kiểm độc lập (D-20261126-independent-review) gọn và không giữ
   chân phần khác.
4. **Chuỗi việc cho một phiên** nằm trong cùng một module hay cụm module, khoảng 3–5 việc; hết chuỗi thì đóng phiên.

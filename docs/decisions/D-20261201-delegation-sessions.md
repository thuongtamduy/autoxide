## D-20261201-delegation-sessions · Giao việc: Opus effort trung bình mặc định; giữ phiên con sống, giao nhiều việc liên tiếp — 2026-12-01 — chủ dự án quyết

Chủ đề: Quy trình, gate, lộ trình

Bối cảnh: phiên con mới là một máy mới, phải biên dịch từ đầu (đo được: `cargo test -p autoxide-plans` trên máy mới
quá 6 phút, gần hết là biên dịch). Phiên còn sống chỉ dịch lại phần đổi. Mức effort thấp cho kết quả kém ổn định hơn với
việc tưởng cơ học nhưng chạm nhiều file.

Quyết định:

1. **Effort mặc định là trung bình** khi giao cho phiên con hay subagent (Opus), kể cả việc cơ học; **cao** cho thay
   đổi chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly dữ liệu giữa khách, đồng thời, migration, và cho mọi
   lần kiểm độc lập. Thay phần "thấp (sửa cơ học…)" ở mục 5 của D-20261201-develop-branch.
2. **Giữ phiên con sống**: giao nhiều việc liên tiếp trong cùng một vùng code (cùng module hay cụm module) cho cùng một
   phiên bằng tin nhắn, thay vì mở phiên mới cho mỗi việc. Chỉ đóng phiên khi hết việc trong vùng đó, hay phiên đã quá
   đầy ngữ cảnh. Mỗi việc vẫn theo D-20261201-develop-branch: nhánh riêng tách từ `origin/develop` mới nhất, một push,
   không PR, báo phiên điều phối.
3. **Tạo phiên con không chọn nhánh** lúc tạo (để nhánh mặc định); lời giao bảo phiên tự
   `git fetch origin develop && git checkout -b <nhánh> origin/develop`. Lý do: một phiên tạo kèm chọn nhánh `develop`
   đã không nhận lời giao và đứng (01/12); phiên tạo không chọn nhánh thì chạy bình thường. Nguyên nhân chưa rõ — ghi
   lại để phiên sau không lặp.

Đánh đổi: phiên sống lâu tốn ngữ cảnh và có thể mang giả định cũ sang việc mới; lời giao mỗi việc vẫn phải tự đủ (đủ
bối cảnh như giao cho phiên mới).

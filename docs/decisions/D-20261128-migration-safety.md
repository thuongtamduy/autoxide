## D-20261128-migration-safety · Luật `migration-safety`: migration chưa phát hành không xoá, không đổi tên, không thêm NOT NULL thiếu mặc định — 2026-11-28 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: `cargo xtask check` có luật `migration-safety` (bước 71 G3). Trong `up` của migration **chưa phát hành**, luật
chặn các việc sau:

- xoá bảng hay cột;
- đổi tên bảng hay cột;
- thêm cột NOT NULL không có `.default(…)`;
- `modify_column` thành NOT NULL;
- SQL viết tay có `DROP TABLE`, `DROP COLUMN` hay `RENAME`.

Migration chưa phát hành là migration có tên `<module>/<tên>` chưa có trong `crates/app/migration-releases.json`. Chỗ cố
ý (bước thu hẹp của mở rộng–thu hẹp, bảng vừa tạo nên chưa có dòng) ghi `// migration-safety: <lý do>` ở dòng đó hay
khối comment liền trên. Luật **chặn**, không chỉ cảnh báo: CI là nơi kiểm, cảnh báo trong log CI không ai đọc.

Lý do: G3 hứa bản cũ và bản mới chạy song song sau migration mở rộng, và `rollback --to` lùi được
(D-20261126-upgrade-rollback). Xoá, đổi tên hay thêm NOT NULL trong cùng bản làm bản cũ đang chạy hỏng, và làm `down`
mất dữ liệu. Dùng bảng phát hành để biết migration nào mới, nên không cần danh sách chỗ cũ: migration đã phát hành không
bao giờ bị sửa. Lúc ghi luật, không migration chưa phát hành nào vi phạm. Quét thử cả migration đã phát hành thì bắt
được 7 chỗ (3 xoá bảng khi dời bảng, 4 đổi cột thành NOT NULL).

Giới hạn: luật đọc văn bản (`xtask/src/source.rs`), không biên dịch. Có hai chỗ nó không thấy:

- migration gọi hàm phụ cho phần thân;
- migration kernel sinh cho mỗi module (tên tính lúc chạy, 13 kiểu: outbox, jobs, tokens…). Thay đổi ở đó đã qua kiểm
  độc lập (D-20261126-independent-review).

Luật cũng không áp cho module viết ngoài repo: `cargo xtask check-module` chưa có bảng phát hành của họ.

Đã cân nhắc:

- Chạy thử từng migration mới trên SQLite rồi so schema trước và sau: chính xác hơn, nhưng cần biên dịch toàn bộ và
  database, không hợp với bước kiểm rẻ đầu gate. Cách so schema này đã có ở `rollback --dry-run`.
- Chỉ cảnh báo: đúng chữ của lộ trình, nhưng không ai đọc cảnh báo trong CI.
- Danh sách chỗ cũ như `security-baseline.txt`: không cần, vì đã có bảng phát hành.

## D-20261128-upgrade-command · `autoxide upgrade`: cài phần (c), chỗ khác thiết kế ban đầu — 2026-11-28 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: lệnh `autoxide upgrade` (phần c của D-20261126-upgrade-rollback, mục 4) cài như sau.

1. **Bảng tương thích** ở `crates/app/src/compatibility.rs`:
   - `OLDEST_UPGRADE_FROM = 0.14.0`, bản đầu tiên có trong bảng phát hành và có image;
   - `MANUAL_STEPS` (`id`, `since`, `summary`), xác nhận bằng `--confirm <id>`.
2. **Bản đang cài** suy từ migration đã áp dụng của database chính (`MigrationReleases::installed`), lấy hai cận:
   - `newest`: bản mới nhất có ít nhất một migration đã áp dụng. Dùng để báo, để kiểm bản cũ nhất, và cho
     `rollback --to` (lùi về đúng bản này chỉ gỡ phần lượt nâng thêm vào);
   - `complete`: bản mới nhất mà mọi migration đã có, chỉ xét module có migration đã áp dụng. Dùng để tính bước tay:
     module tắt qua vài bản rồi bật lại thì hỏi thừa, không bỏ sót.
3. **Lập kế hoạch chỉ đọc**: đọc trạng thái từng placement bằng `Migrator::status`, không dùng `Placements::check`
   (hàm này ghi `schema_state`, làm khách của máy chủ bản cũ nhận 503 khi chỉ xem trước). Từ chối, không đổi gì, khi:
   - một placement đã được bản mới hơn migrate;
   - có sao lưu mà một placement không đọc được, hay trống. Placement mới đã được bản cũ migrate lúc thêm, nên trống
     lúc nâng cấp thường là địa chỉ sai hay volume chưa gắn.
4. **Sao lưu một lần** trước migration đầu tiên, bằng chính `autoxide backup` (`--all` ở chế độ `multi`), vào
   `--backup-dir` (mặc định `backups/upgrade-<từ>-to-<đến>-<giờ>` ở thư mục hiện tại). Sao lưu hỏng thì từ chối, trừ
   khi có `--no-backup`. Module đang tắt mà còn dữ liệu làm backup từ chối, nên khi đó chỉ nâng được bằng
   `--no-backup` (ghi trong DEPLOY).
5. **Migrate database chính riêng trước** (`Migrator::up`), rồi mọi placement (`Placements::up_all_report`, tuần tự,
   cùng đường với `migrate up --all`). Placement hỏng sau khi database chính đã nâng thì `partial`, không bao giờ báo
   "chưa đổi gì".
6. **Báo cáo**: chữ, hay `--json` (luôn là JSON, kể cả khi lỗi); các trường `outcome`, `from`, `to`, `backup`,
   `databases`, `doctor_failed`, `rollback`. Báo cáo không chứa địa chỉ database: lời nào có `://` hay `password` thì
   thay bằng lời chung, bản đầy đủ ghi vào log. Mã thoát: 0 xong, 1 hỏng hay từ chối, 2 cấu hình sai, 3 xong trừ vài
   placement.
7. **Kiểm sau khi nâng**: thả khoá rồi chạy mọi bước kiểm của `doctor`, kể cả bước gọi mạng (SMTP, kho file). Khác
   D-20261126-upgrade-rollback ("không gọi mạng"): đó là đúng những bước người vận hành sẽ chạy, và lỗi ở đây chỉ được
   báo, không đổi mã thoát (máy chủ vẫn chạy được; compose / Kubernetes dừng khi mã thoát khác 0).

Kiểm độc lập (28/11/2026) tìm ra 8 điểm và đã sửa trước khi mở PR:

- lộ URL placement trong JSON;
- báo "hỏng" khi database chính đã nâng;
- `--dry-run` ghi trạng thái placement;
- bỏ qua placement trống (có thể là địa chỉ sai);
- `--json` không phải lúc nào cũng in JSON;
- đoán bản đang cài quá thấp;
- placement mới hơn không bị chặn;
- thiếu test.

Lý do: dùng lại đúng đường đã có (backup giữ schema nguồn, `up_all_report` giữ khoá và lượt chạy) thì lệnh mới không có
logic migrate riêng. Bản đang cài suy từ database nên chạy được cả với database cài từ trước khi có lệnh này.

Khác thiết kế ban đầu, để sau:

- sao lưu vào kho của backup định kỳ thay vì thư mục;
- sao lưu từng placement ngay trước migration của nó, và dùng lại bản sao lưu khi chạy lại;
- `--backup=recent`;
- `--parallel` (migrate placement song song);
- kiểm bảng tương thích cho từng placement (giờ chỉ database chính; placement còn ở bản rất cũ do lần nâng trước
  hỏng thì vẫn được migrate);
- lượt `kind = upgrade` trong `kernel_migration_runs` (cần thêm hàm ở kernel; hiện lượt `placements` của
  `up_all_report` vẫn được ghi).

Đã cân nhắc:

- Bắt buộc `--backup-dir`: thêm một bước cho người vận hành, trong khi mặc định hợp lý đã có.
- Đọc bản đang cài từ một bảng riêng: database cũ không có bảng đó (xem D-20261126-upgrade-rollback, "Đã cân nhắc").

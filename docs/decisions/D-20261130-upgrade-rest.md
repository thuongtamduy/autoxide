## D-20261130-upgrade-rest · `autoxide upgrade`: lượt `upgrade`, `--parallel`, `--backup recent`, chỉ sao lưu database còn chờ, `doctor` báo bản mới — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: làm phần còn lại của (a) và (d) trong D-20261128-upgrade-command / D-20261126-upgrade-rollback như sau.

1. **Lượt `kind = upgrade`**: phần placement của `autoxide upgrade` đi qua `Placements::upgrade_report(held,
   &UpgradeRun)` (kernel), ghi một dòng `kernel_migration_runs` loại `upgrade` kèm `from_version` / `to_version` và
   chỗ sao lưu (cột mới `backup`, m0045), thay lượt `placements` của `up_all_report`. Lượt `placements` do API xếp đang
   chờ thì lượt `upgrade` NHẬN nó (đổi loại), như `up_all_report` vẫn làm — không báo `busy` sau khi đã migrate
   database chính. Chạy lại sau `partial`: bản đi lấy từ lượt `upgrade` dở gần nhất tới cùng bản (database chính đã ở
   bản mới), không có thì bản cũ nhất trong các database; báo cáo nêu chỗ sao lưu của lượt đó (`earlier_backup`). Database chính migrate trước, ngoài lượt: bảng lượt (và cột `kind`, m0043)
   nằm trong chính database chính, bản cũ có thể chưa có, nên lượt mở sau khi database chính đã nâng.
2. **`--parallel N`** (1–16, mặc định 2): placement chạy theo nhóm N (`join_all`, giữ thứ tự báo cáo, kiểm khoá trước
   mỗi nhóm). Database chính là SQLite thì luôn 1 (một người ghi; trạng thái placement ghi vào đó).
   `Placements::effective_parallel` trả số thật, báo cáo ghi ở `parallel`. Placement trỏ cùng một database thật (URL
   chuẩn hoá: scheme, host, port, tên database / file) chạy nối tiếp trong một "làn": data upgrade không chạy hai lần
   song song trên cùng dữ liệu. Lỗi database điều khiển giữa nhóm: ghi hết kết quả của nhóm rồi mới trả lỗi.
3. **Chỉ sao lưu database còn chờ**: `--backup now` (mặc định) sao lưu database chính và những placement còn migration
   chờ (hay đọc lỗi), cùng định dạng `backup --all`. Thay cho "sao lưu từng placement ngay trước migration của nó, chạy
   lại dùng lại bản đó": lần chạy lại sau `partial` chỉ sao lưu phần còn lại, nên không chép lại placement đã nâng, mà
   bản sao lưu vẫn là một thư mục khôi phục được như cũ.
4. **`--backup recent`** (+ `--backup-max-age-hours`, mặc định 24): không sao lưu; đòi mỗi database còn chờ (database
   chính chỉ khi nó còn chờ) có một bản tốt trong `kernel_backups` mới hơn chừng đó giờ VÀ còn manifest trong kho file.
   Thiếu thì từ chối, kể cả `--dry-run` (chỉ đọc). Bản được chọn được **ghim 30 ngày** (cột mới
   `kernel_backups.pinned_until`, m0045; `prune` bỏ qua bản đang ghim) ngay khi database chính có cột, nên
   `AUTOXIDE_BACKUP_KEEP` nhỏ không xoá mất đường lui; hết hạn thì tự về luật xoay vòng, không cần lệnh gỡ. Báo cáo liệt
   kê ở `recent_backups` (`id`, `storage_prefix`); đường lui chỉ đúng thư mục đó. Bản định kỳ mặc định không chép kho
   file (`AUTOXIDE_BACKUP_INCLUDE_FILES=false`), khác `--backup now` — ghi trong DEPLOY. Sổ ghi theo tên database (tên
   placement duy nhất, không đổi được), nên so theo tên.
5. **Không sao lưu vào kho của backup định kỳ** (`kernel/backups/<db>/…`): kho đó xoay vòng (`AUTOXIDE_BACKUP_KEEP`),
   nên bản trước nâng cấp hoặc bị xoá sau vài lượt định kỳ, hoặc đẩy bản định kỳ ra; kho cần module `files` và bảng
   `kernel_backups` mà bản cũ có thể chưa có. Người muốn dùng kho định kỳ dùng `--backup recent`.
6. **Kiểm tương thích từng placement**: bảng tương thích (bản cũ nhất, bước tay) áp cho từng placement như database
   chính, luôn chặn (kể cả `--no-backup`): lần nâng trước hỏng có thể để một placement rất cũ.
7. **`doctor` báo bản mới** (`AUTOXIDE_UPDATE_CHECK` đọc dễ dãi: chỉ `false`/`0`/`no`/`off` là tắt, giá trị lạ không
   làm `serve` từ chối khởi động) (dòng `update`, chỉ cảnh báo): `GET <repository>/releases/latest` của `Cargo.toml`, KHÔNG
   đi theo chuyển hướng mà đọc tên tag trong `Location` (không đọc thân, nên không cần trần 64 KB; không thể bị dẫn sang
   host khác), client của kernel cho nhà cung cấp (timeout 3 giây), `User-Agent: autoxide` (không phiên bản). Chạy song
   song với các bước khác; hỏi không được thì `ok` kèm lời "không kiểm được" (máy không ra Internet không bị cảnh báo
   mãi). Bật mặc định, tắt bằng `AUTOXIDE_UPDATE_CHECK=false`. `serve` không gọi; `upgrade` chạy `doctor` không có bước
   này.

Lý do: giữ đúng một đường migrate (kernel), một định dạng sao lưu; phần còn thiếu của thiết kế ban đầu được thay bằng
cách đơn giản hơn mà vẫn đạt mục tiêu (chạy lại rẻ, có đường lui, không gửi gì về bản cài).

Kiểm độc lập #687 (30/11/2026) tìm ra 7 điểm, đã sửa trước khi merge: bản định kỳ bị xoay vòng xoá (→ ghim, kiểm
manifest), lượt `placements` đang chờ làm `upgrade` báo `busy` sau khi migrate database chính (→ nhận lượt), placement
cùng database chạy song song (→ làn), bản đi sai khi chạy lại (→ lượt dở), test gọi GitHub (→ tắt), mất kết quả nhóm khi
lỗi, lặt vặt (`requires`, đọc dễ dãi, file dài).

Kiểm lại độc lập (30/11/2026): chạy lại có sao lưu không được đè chỗ sao lưu của lần đầu trong sổ lượt (bản mới có
database chính đã ở bản mới, binary bản cũ không khôi phục được) — sổ giữ `earlier_backup`, bước lùi trỏ vào nó. Cột
`backup` không nằm trong entity của `kernel_migration_runs`: mở, nhận, dọn, đóng lượt chỉ dùng câu không đọc lại mọi cột
(`Entity::insert(…).exec`, `update_many`), cột `backup` ghi / đọc riêng theo tên — sổ lượt vẫn dùng được trên database đã
lùi qua m0045 (chạy lại `rollback --to` sau một lần dở). `down` của `adopt` đổi theo D-20261130-adopt-down-no-tenant.

Đã cân nhắc:

- Gọi API GitHub (`api.github.com/…/releases/latest`): thân JSON lớn (ghi chú phát hành, asset), giới hạn 60 lần/giờ mỗi
  IP; trang `/releases/latest` chỉ cần header.
- Mở lượt `upgrade` trước khi migrate database chính: bản cũ có thể chưa có bảng hay cột `kind`.
- Chỉ từ chối `--backup recent` khi `AUTOXIDE_BACKUP_KEEP` < 2: lượt định kỳ vẫn có thể xoá bản đó sau vài lượt.
- Chặn URL trùng ở `placement add`: placement cũ đã trùng vẫn còn; làn giải quyết cả hai.
- `buffer_unordered` cho `--parallel`: cần kiểm khoá trong closure (mượn `&mut`), báo cáo mất thứ tự.

Thay: phần "Khác thiết kế ban đầu, để sau" của D-20261128-upgrade-command (trừ ma trận CI và compose / Kubernetes, làm ở
PR sau)

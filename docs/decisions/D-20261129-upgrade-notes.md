## D-20261129-upgrade-notes · Ghi chú nâng cấp hạng nhất: mục changelog `upgrade` và `Setting::renamed_from` — 2026-11-29 — agent quyết

Chủ đề: Quy trình, gate, lộ trình

Quyết định:

1. **Mục changelog `upgrade`** ("Upgrade notes", in đầu tiên trong mỗi bản): mảnh `changelog.d/<tên>.upgrade.md` ghi
   việc người vận hành phải làm khi nâng lên bản đó:
   - bước tay mà `autoxide upgrade` hỏi `--confirm <id>` (`MANUAL_STEPS` trong `crates/app/src/compatibility.rs`);
   - migration thu hẹp không lùi được (`MigrationTrait::irreversible`, D-20261126-upgrade-rollback);
   - biến cấu hình đổi tên.
2. **`Setting::renamed_from(old)`** (kernel, đúng lời hứa của `docs/COMPATIBILITY.md`): đọc tên cũ khi tên mới không
   đặt; đặt cả hai thì tên mới thắng.
   - Cảnh báo lấy từ `SettingValue::rename_warning`. `serve` ghi vào log, `doctor` báo dòng `renamed_settings` (cảnh
     báo), `config` in kèm biến.
   - `.env.example` ghi "Formerly <tên cũ>". Tên cũ không bị báo là biến lạ.

Lý do: G3 hứa nâng cấp một nút. Việc người vận hành phải làm tay cần một chỗ cố định, đọc được trước khi nâng: đầu
changelog, và chính lệnh `upgrade` hỏi lại. Đổi tên biến mà không làm `.env` cũ hỏng là điều `COMPATIBILITY.md` đã hứa
nhưng chưa có công cụ.

Đã cân nhắc:

- Ghi chú nâng cấp trong file riêng (`UPGRADING.md`): tách khỏi changelog thì dễ quên. Mảnh changelog đã có gate kiểm.
- Đọc tên cũ ở `ConfigSource` (đổi tên khi nạp): mất thông tin biến nào đến từ tên cũ, không cảnh báo được.

Còn lại của mục ROADMAP:

- báo cáo semver (`cargo-semver-checks`) nêu đúng item và cách sửa;
- hướng dẫn chuyển cho người viết module mỗi bản.

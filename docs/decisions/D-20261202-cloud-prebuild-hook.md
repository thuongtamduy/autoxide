## D-20261202-cloud-prebuild-hook · Máy cloud: biên dịch nền cho gate nhẹ chạy từ hook SessionStart, không từ setup script của môi trường — 2026-12-02 — agent quyết

Chủ đề: Quy trình, gate, lộ trình

Quyết định:

1. **Biên dịch nền ở hook, không ở setup script.** `scripts/cloud-setup.sh --prebuild-bg` khởi động nền (tách khỏi hook bằng
   `setsid`, script thoát ngay) đúng hai thứ gate nhẹ (`GATE_LOCAL=off`) dựng: `cargo clippy --workspace --all-targets
   --locked -- -D warnings` và `cargo build --locked -p autoxide --bin autoxide` (cho `cargo xtask regen --check`), cùng
   `CARGO_INCREMENTAL=0` như `gate.sh`, nên lần gate đầu chỉ dựng phần đã sửa. Hook SessionStart trong `.claude/settings.json`
   gọi cờ này. Log ở `/tmp/autoxide-prebuild.log`.
2. **Một bản một lúc:** `flock` trên `/tmp/autoxide-prebuild.lock`; resume phiên gọi lại hook thì nhận ra bản đang chạy.
   Đĩa trống dưới 15 GB thì bỏ qua.
3. **Hook không chờ khoá `target/`:** khi bản nền đang chạy, `--warm` bỏ qua và mục lục quyết định sinh bằng binary
   `target/debug/xtask` đã dựng (không có thì bỏ qua) thay cho `cargo xtask` — nếu không, hook treo tới khi bản nền xong.
4. **Setup script của môi trường** gọi `--warm --prebuild-budget=240`: dựng hai thứ trên ngay (không nền) và dừng khi cả
   script chạy đủ 240 giây; cargo giữ mọi crate đã dựng xong, nên phần đó vào snapshot (`target/` là "bản build để sẵn" mà
   mọi phiên sau dùng lại), hook làm nốt phần thiếu. Ghi số giây từng dòng vào `/tmp/autoxide-setup.log` để đo; mẫu ở
   `docs/CLOUD-SESSIONS.md`. Đã thử: hạn 25 giây dừng đúng giây 25, không còn tiến trình mồ côi, lần sau chỉ dựng phần thiếu.

Lý do: setup script của môi trường không chạy ở các phiên mở từ snapshot, nên tiến trình nền khởi động từ đó chỉ có ở phiên
dựng snapshot (và bị cắt khi chụp); hook chạy ở mọi phiên. Bổ sung D-20261125-cloud-session-setup và D-20261125-cloud-dev-friction
(`--prebuild` dựng test cả workspace, ~13 phút, vẫn giữ để chạy tay).

Đã cân nhắc: cache biên dịch từ xa (`sccache` với bucket S3/R2, hay tải `target/` từ cache của CI) — cần secret của
kho lưu trữ, `sccache` không cache clippy của crate trong workspace, còn `target/` của CI nằm ở đường dẫn khác và mtime của
bản clone mới làm cargo dựng lại crate trong workspace; snapshot của môi trường giữ nguyên đường dẫn và mtime nên lợi hơn mà
không cần gì thêm. biên dịch nền trong setup script (chủ dự án thử ngày 2/12/2026: chỉ có ở phiên dựng snapshot); dựng sẵn test cả
workspace từ hook (~13 phút, ~12 GB, không cần cho gate nhẹ); thư mục `target/` riêng cho bản nền để không giữ khoá (không
dùng lại được kết quả, mất ý nghĩa).

Cái giá: lệnh cargo agent gõ trong vài phút đầu phiên máy lạnh chờ khoá tới khi bản nền xong (rồi dùng lại kết quả, không
dựng hai lần); `target/` nóng thì bản nền xong trong vài giây.

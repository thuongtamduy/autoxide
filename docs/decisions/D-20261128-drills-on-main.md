## D-20261128-drills-on-main · Bài diễn tập khôi phục chạy ở pull request chỉ khi PR chạm sao lưu / khôi phục / migration; push `main` luôn chạy — 2026-11-28 — agent quyết

Chủ đề: Quy trình, gate, lộ trình

Quyết định: `cargo xtask test-filter` (filterset của gate `--pr` trên CI) trừ các test có đường `…::restore_drill…`
(`e2e::restore_drill`, `e2e::restore_drill_tenants`) khỏi pull request, trừ khi PR đổi file dưới
`crates/app/src/commands/backup*`, `crates/app/src/runtime.rs`, `crates/app/src/e2e/{media.rs,restore_drill*}`, `crates/testkit/src/storage.rs`, `crates/kernel/src/data/{backup,transfer,tenancy}`,
`crates/kernel/src/contracts/storage*`, `modules/files/src`, `xtask/src/affected.rs` hay một file có `migration` trong
đường dẫn. PR làm filterset thành `all()` (đổi `Cargo.lock`, `Cargo.toml`, toolchain — nâng thư viện dễ làm hỏng sao lưu / khôi phục) cũng giữ chúng. Push vào `main` (filterset `all()`) và gate đầy đủ trước phát hành vẫn chạy chúng trên cả SQLite và PostgreSQL.
Không có test nào bị đánh dấu bỏ qua.

Lý do: kiểm độc lập của lô 4 đo được hai bài diễn tập (migrate mọi module, backup, restore) tốn ~200 s trên PostgreSQL và
~70 s trên SQLite ở MỌI pull request, làm shard dài nhất của CI miễn phí chậm đi (D-20261127-ci-runner-budget), trong
khi chúng chỉ có thể đỏ vì thay đổi ở đường sao lưu / khôi phục, nơi lưu file hay migration. Lỗi lọt qua PR không chạm
những chỗ đó vẫn bị push `main` bắt trước khi phát hành (D-300).

Đã cân nhắc: job CI riêng theo mẫu file trong job `plan` của ci.yml (thêm một máy và một lần build test riêng); `#[ignore]`
(cấm: không đánh dấu bỏ qua test).

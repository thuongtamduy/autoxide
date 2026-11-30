## D-20261130-bench-seed-testkit · `bench_seed` ở testkit; module khai testkit là phụ thuộc tuỳ chọn của feature `bench-seed` — 2026-11-30 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: phần dùng chung của các lệnh `autoxide task <module>.bench_seed` chuyển từ `autoxide_kernel::bench_seed` sang
`autoxide_testkit::bench_seed` (D-20261126-contract-tiers, bảng §2.1 của `docs/research/kernel-contract-1-0.md`). Bốn
module có lệnh đó (`auth`, `media`, `content`, `comments`) khai `autoxide-testkit = { workspace = true, optional = true }`
ở `[dependencies]` và `bench-seed = ["dep:autoxide-testkit"]`. Ngoại lệ cho luật "testkit chỉ khai ở
`[dev-dependencies]`" (`CLAUDE.md`, luật `dependency` của `cargo xtask check`): module được khai testkit ở phụ thuộc
thường **chỉ khi `optional`**; phụ thuộc thường không tuỳ chọn vẫn đỏ.

Lý do: lệnh sinh dữ liệu đo chạy trong binary (`autoxide task …`) nên phần dùng chung phải là phụ thuộc thường của module
lúc bật feature; feature `bench-seed` không bao giờ bật trong bản phát hành (`scripts/bench-seed.sh` tự dựng binary riêng),
nên testkit không vào binary thường. Testkit bật feature `testing` và `permission-audit` của kernel; hai feature đó chỉ
thêm hàm cho test (không đổi hành vi nếu không gọi), nên binary đo vẫn đo đúng đường thật.

Đã cân nhắc: giữ `bench_seed` trong kernel nhưng sau `unstable` (vẫn là hợp đồng của kernel, trái bảng §2.1); crate riêng
cho `bench_seed` (thêm một crate phát hành chỉ cho bốn lệnh đo); chép phần dùng chung vào từng module (bốn bản giống
nhau).

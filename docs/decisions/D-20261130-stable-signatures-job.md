## D-20261130-stable-signatures-job · Luật `stable-signatures` đọc rustdoc JSON, là lệnh riêng của gate và job riêng của CI — 2026-11-30 — agent quyết

Chủ đề: Quy trình, gate, lộ trình

Quyết định: luật `stable-signatures` (D-20261126-contract-tiers) là lệnh `cargo xtask stable-signatures`, không nằm
trong `cargo xtask check`. Lệnh dựng rustdoc JSON của `autoxide-kernel` và `autoxide-testkit` với feature mặc định
(`cargo rustdoc … -Z unstable-options --output-format json` với `RUSTC_BOOTSTRAP=1` trên toolchain ghim, như
`cargo semver-checks`; target dir riêng `target/rustdoc-json`), đi từ mô-đun gốc theo mô-đun và `pub use` công khai, rồi
báo item đi tới được mà chữ ký (tham số, kết quả, ràng buộc generic, trường công khai, hàm của `impl` riêng, mục của
trait) nhắc (1) kiểu của thư viện trong `xtask/wrapped-libraries.txt` — chỗ cũ ở `xtask/stable-signatures-baseline.txt`,
chỉ giảm — hay (2) kiểu của chính crate chỉ đi tới được qua `unstable::` — không có baseline. `impl` của trait không xét
(cài trait thư viện ngoài không bắt module khai thư viện đó); item `#[doc(hidden)]` không tính (rustdoc bỏ hẳn). Gate trên
máy chạy lệnh sau clippy khi thay đổi chạm Rust; CI chạy job `stable-signatures` khi thay đổi chạm `crates/kernel`,
`crates/testkit`, `crates/macros`, `xtask`, `Cargo.toml`/`Cargo.lock` hay `ci.yml`, và `ci-ok` chờ job đó. Luật
`module-api-tier` (`api` của module core / official không nhắc `unstable::`) và `unstable-feature` (crate dùng
`autoxide_kernel::unstable` mà không bật feature) chỉ đọc chữ nên nằm trong `cargo xtask check`.

Lý do: rustdoc JSON là cách duy nhất biết chắc chữ ký công khai thật (re-export, kiểu lộ qua chữ ký) mà không tự viết bộ
phân giải tên; nó cần một lần dựng tài liệu (~100 giây lần đầu trên máy 4 nhân, nhanh hơn ở lần sau) — quá chậm cho
`xtask check` vốn là bước kiểm rẻ chạy đầu gate. `api` của module không được nhắc `crate::…` (D-031) nên kiểu thử nghiệm
chỉ vào `api` bằng đường `autoxide_kernel::unstable::…` viết ra: đọc chữ đủ chắc, không cần dựng rustdoc cho ~20 module.

Đã cân nhắc: đặt trong `xtask check` (gate rẻ thành chậm vài phút); dùng thư viện `rustdoc-types` (thêm phụ thuộc, phải
nâng theo mỗi lần định dạng JSON đổi — đọc bằng `serde_json::Value` chỉ dựa vào vài trường ổn định); chạy trong job
`semver` (job đó chỉ chạy trên PR chạm phần công khai và cần mạng để dựng bản cũ); dựng rustdoc cho `api` của từng module
ổn định (thêm ~20 lần dựng mà không bắt thêm được gì).

//! Gate nhanh có cần chạy `cargo clippy -p autoxide` (bản dựng binary, feature `testing` của kernel tắt thật) không,
//! khi clippy cả workspace (`--workspace --all-targets`) đã xanh: `cargo xtask release-clippy --needed-since <mốc>`.
//!
//! Vì sao bỏ được. Hai lần dựng biên dịch CÙNG mã nguồn của mọi crate trong cây của binary (thư viện / binary của
//! chúng, không `cfg(test)` — lần workspace dựng thêm bản test, không bớt bản thường), cùng toolchain, cùng
//! `clippy.toml`, cùng profile. Khác nhau duy nhất là bộ feature cargo bật cho từng crate phía đích (đọc mỗi lần bằng
//! `cargo tree`, [`features`]): lần workspace gộp thêm feature của dev-dependency và testkit (kernel `testing`,
//! `permission-audit`; address `testing`; opentelemetry `testing`…). Gọi K là crate có feature khác nhau. Bản binary đỏ
//! riêng chỉ khi mã nó thấy gặp mã mà hai lần dựng thấy khác (`#[cfg(feature …)]`, `cfg(not(…))`, `cfg_attr`,
//! `unstable_pub(feature = …)`, `cfg!`):
//! 1. trong chính K, hay ở crate mà K dùng (mã `cfg(not(…))` của K gọi vào): lint theo mọi chỗ dùng (`dead_code`, import
//!    trait dùng ngầm, `macro_rules!`, `match` đủ nhánh…) — không lần được theo tên. Vì thế file đổi của các crate này
//!    chỉ được bỏ khi bản binary không thấy dòng mã nào đổi (chỉ comment, khoảng trắng, mã trong vùng nó không thấy);
//! 2. từ crate khác: chỉ gọi được item của K bằng tên — đường dẫn / `use` (item, biến thể; tên kiểu có trường / biến
//!    thể vắng ở một bản), `.tên` / `Kiểu::tên` (item của `impl`, kể cả qua bí danh kiểu), `tên!` (macro), `.tên` /
//!    `S { tên }` (trường), hay qua macro mà thân chạm các tên đó (lời gọi macro là "vỏ");
//! 3. dùng ngầm không lộ tên: `impl` trait sau feature cho kiểu có ở cả hai bản, `cfg_attr(…, derive)`, thuộc tính lạ
//!    nhắc feature, `macro_rules!` đặt `cfg` lên mã nó nhận, `pub use …::*` hay `pub use` có thể là trait (với file có
//!    `use …::*`), `build.rs` của crate ngoài — gặp là chạy;
//! 4. thứ ngoài mã Rust thường: manifest, `Cargo.lock`, toolchain, `build.rs`, crate proc-macro, `include!`,
//!    `#[path = "../…"]` — chạy.
//!
//! File mới / xoá được so như mọi dòng đều đổi; file đổi tên là xoá + thêm (`changed_files` dùng `--no-renames`). Dòng
//! cùng chữ mà vào / ra vùng là dòng đổi. Không đọc được, không tách được token: chạy. Gate đầy đủ, `--pr` và CI luôn
//! chạy bước này.
//!
//! Giả định: mốc (`origin/develop`) xanh ở bước này — CI chạy nó mỗi lần push `develop`; feature của dependency phía máy
//! dựng (của proc-macro, build script) không đổi mã proc-macro sinh ra (chúng chỉ thêm item / `impl` cho thư viện; mã
//! proc-macro không đổi thì biên dịch được ở cả hai bản như ở mốc).

mod cfg;
pub mod command;
mod decide;
mod features;
mod gated;
mod items;
mod lines;
mod model;
mod tree;

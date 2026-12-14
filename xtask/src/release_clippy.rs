//! Gate nhanh có cần chạy `cargo clippy -p autoxide` (bản dựng binary, feature `testing` của kernel tắt thật) không,
//! khi clippy cả workspace (`--workspace --all-targets`) đã xanh: `cargo xtask release-clippy --needed-since <mốc>`.
//!
//! Vì sao bỏ được. Hai lần dựng biên dịch CÙNG mã nguồn của mọi crate trong cây của binary (thư viện / binary của
//! chúng, không `cfg(test)` — lần workspace dựng thêm bản test, không bớt bản thường), cùng toolchain, cùng
//! `clippy.toml`, cùng profile. Khác nhau duy nhất là bộ feature cargo bật cho từng crate: lần workspace gộp thêm
//! feature của dev-dependency và của testkit (kernel `testing`, `permission-audit`; address `testing`;
//! opentelemetry `testing`…). Danh sách đọc mỗi lần bằng `cargo tree` ([`features`]), không ghi cứng. Vậy lần binary
//! đỏ mà lần workspace xanh chỉ khi mã bên ngoài vùng feature (`#[cfg(feature = …)]`, `cfg_attr`,
//! `unstable_pub(feature = …)`, `cfg!`, `not(…)`) gặp mã trong vùng theo một trong các cách:
//! 1. gọi tới item chỉ có khi bật feature (hay `pub` chỉ khi bật) — phải viết tên nó, hay gọi một macro nở ra tên nó;
//! 2. lint tính theo chỗ dùng (`dead_code`, import thừa, `unused_mut`, `len_without_is_empty`…) đổi vì chỗ dùng nằm
//!    trong vùng — chỗ dùng nhắc tên item / biến đó, hay nằm cùng hàm / khối `impl` với vùng;
//! 3. lint xét cả một hàm hay khối `impl` (`unnecessary_wraps`, `unused_async`, `unused_self`…) mà trong đó có vùng;
//! 4. cài trait sau feature cho kiểu có ở cả hai bản: dùng ngầm (`?`, toán tử, ràng buộc trait) không lộ tên;
//! 5. đổi chính mã / tài liệu trong vùng (vd mã chỉ bản phát hành có: `cfg(not(feature = …))`);
//! 6. thứ ngoài mã Rust thường: manifest, `Cargo.lock`, toolchain, `build.rs`, crate proc-macro, `include!`.
//!
//! Gate nhanh vì thế chỉ bỏ khi với mọi file `.rs` đổi thuộc cây của binary (file test / bench / ví dụ và crate ngoài
//! cây không vào lần dựng này): không dòng đổi nào nằm trong vùng hay đưa mã vào / ra vùng (5); không dòng mã đổi nào
//! nằm trong item / khối `impl` chứa vùng, khối `impl` của kiểu có `impl` sau feature, hay lời gọi macro mà thân nhắc
//! tên cần tránh (2, 3); không định danh (hay chữ trong chuỗi — `format!("{x}")`) nào trên dòng mã đổi trùng tên mà
//! mã trong vùng của crate trong workspace dùng hay khai, hay tên item sau feature của crate ngoài (1, 2). So dòng ở
//! CẢ bản ở mốc và bản hiện tại (xoá một chỗ dùng cũng tính). Gặp (4) hay (6), file mới / xoá, không đọc được hay
//! không tách được token: chạy. Không chắc thì chạy; gate đầy đủ, `--pr` và CI luôn chạy bước này.
//!
//! Giả định: mốc (`origin/develop`) xanh ở bước này — CI chạy nó mỗi lần push `develop`; chỉ thay đổi kể từ mốc được
//! xét, như `stable-signatures --needed-since`.

mod cfg;
pub mod command;
mod decide;
mod features;
mod gated;
mod items;
mod lines;
mod model;
mod tree;

//! Gate nhanh có cần chạy `cargo clippy -p autoxide` (bản dựng binary, feature `testing` của kernel tắt thật) không,
//! khi clippy cả workspace (`--workspace --all-targets`) đã xanh: `cargo xtask release-clippy --needed-since <mốc>`.
//!
//! Vì sao bỏ được. Hai lần dựng biên dịch cùng mã nguồn, khác nhau ở bộ feature cargo bật cho từng crate (đọc mỗi lần
//! bằng `cargo tree`, [`features`]: kernel `testing`, `permission-audit`; address `testing`…). Mốc (`origin/develop`) xanh
//! ở bước này — CI chạy nó mỗi lần push `develop`. Nếu bản dựng binary thấy đúng các token như ở mốc thì kết quả của nó
//! như ở mốc. Vì thế chỉ bỏ khi mọi file đổi:
//! - không vào bản dựng binary: test / bench / ví dụ, crate ngoài cây của binary (`modules/notes`, xtask…), dữ liệu
//!   nhúng bằng `include_str!` của crate có cùng feature ở hai lần dựng (là hằng chuỗi), file của mô-đun khai sau `cfg`
//!   sai ở bản binary (`#[cfg(test)] mod x;`) mà không `mod` nào bản binary có trỏ tới;
//! - hay chỉ đổi dòng trống, comment thường (`//`), hay dòng trong vùng `cfg` sai ở bản binary (giá trị `cfg` tính từ bộ
//!   feature thật của crate; `test` luôn sai; điều kiện khác — `unix`… — là "không biết") ([`gated`]); dòng chỉ "vắng"
//!   khi mọi token trên nó vắng, vùng không bao giờ dài hơn item / câu lệnh mang `cfg`. Dòng cùng chữ mà
//!   vào / ra vùng là dòng đổi; comment tài liệu (`///`, `//!`, trong comment khối) là mã; mọi dòng trong vùng mà hai lần
//!   dựng thấy khác (`cfg(not(feature …))`, `cfg_attr`, `unstable_pub(feature = …)`, `cfg!`) là đổi.
//!
//! Manifest, `Cargo.lock`, toolchain, `clippy.toml`, `build.rs`, crate proc-macro, `include!`, `#[path = "../…"]`, file không đọc / không
//! tách được token: chạy. File mới / xoá được so như mọi dòng đều đổi; file đổi tên là xoá + thêm (`changed_files` dùng
//! `--no-renames`). Gate đầy đủ, `--pr` và CI luôn chạy bước này.
//!
//! Vì sao không so tên: kiểm độc lập chỉ ra lint theo chỗ dùng (`dead_code`, import trait dùng ngầm, `match` đủ nhánh) và
//! hình dạng kiểu (trường / biến thể / phương thức trait sau feature, đi qua bí danh, chữ ký của item khác, `impl` trait)
//! lan qua đường không lộ tên; kernel đã có kiểu như vậy (`Database` có trường chỉ `testing`). Đổi mã thật thì chạy.

mod cfg;
pub mod command;
mod decide;
mod features;
mod gated;
mod lines;
mod tree;

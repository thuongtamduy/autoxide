//! Không sinh gì: chỉ để dòng `syn` ở `[build-dependencies]` có chỗ dùng (lý do của dòng đó ở `Cargo.toml`).

use syn as _;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
}

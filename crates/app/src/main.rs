//! Binary `autoxide` chính thức: mọi module chính thức, không thêm gì. Toàn bộ chương trình nằm ở
//! thư viện (`lib.rs`), để binary của người viết module ở repo riêng chạy đúng cùng một code.

use std::process::ExitCode;

// Bộ cấp phát bộ nhớ là việc của binary, không của thư viện: binary của người viết module tự chọn. jemalloc tranh lock
// giữa các thread ít hơn bộ cấp phát của glibc (đo: Postgres `auth/me` bớt CPU mỗi request — docs/DECISIONS.md). Windows
// MSVC không có jemalloc: dùng bộ cấp phát của hệ điều hành.
#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> ExitCode {
    autoxide::Autoxide::new().run()
}

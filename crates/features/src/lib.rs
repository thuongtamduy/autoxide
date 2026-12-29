//! Shared feature set of third-party libraries: see `Cargo.toml`. Nothing to call here.

// Nhắc tên từng thư viện để cargo không báo dòng phụ thuộc là thừa (`unused_dependencies`).
use clap as _;
use getrandom_0_2 as _;
use hashbrown as _;
use lazy_static as _;
use num_traits as _;
use rand_0_9 as _;
use reqwest as _;
use rustls as _;
use simd_adler32 as _;
use subtle as _;
use thiserror as _;
use tokio_rustls as _;
use tracing_subscriber as _;

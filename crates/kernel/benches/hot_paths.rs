//! Micro benchmarks for the kernel's hot paths: the small pure functions that run on nearly
//! every request — currency lookup, permission checks, cursor encoding and email checks.
//! Run with `cargo bench -p autoxide-kernel --bench hot_paths`. Numbers are for comparing before and after a
//! change on the same machine; they are reported weekly by `.github/workflows/load.yml`, not used as a limit.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::pagination::Order;
use autoxide_kernel::unstable::email;
use autoxide_kernel::unstable::pagination::text_key_cursor;
use divan::black_box;
use uuid::Uuid;

fn main() {
    divan::main();
}

const READ: Permission = Permission::new("notes.read", "Read notes.");

#[divan::bench]
fn currency_parse() -> Currency {
    Currency::parse(black_box("vnd")).unwrap()
}

#[divan::bench]
fn permission_require(bencher: divan::Bencher) {
    let principal = Principal::new(
        Uuid::now_v7(),
        ["notes.read", "notes.write", "organizations.read", "organizations.write"]
            .map(str::to_owned),
    );
    bencher.bench_local(|| black_box(&principal).require(&READ).unwrap());
}

#[divan::bench]
fn cursor_encode() -> String {
    text_key_cursor(black_box("name"), black_box("Nguyen Van A"), Order::Desc)
}

#[divan::bench]
fn email_normalize_and_check() -> bool {
    let normalized = email::normalize(black_box("  Someone.Name@Example.COM "));
    email::is_valid(&normalized)
}

#[divan::bench]
fn uuid_v7() -> Uuid {
    Uuid::now_v7()
}

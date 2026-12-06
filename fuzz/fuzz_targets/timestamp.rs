//! RFC 3339 timestamps from request bodies and settings: parsing never panics.
#![no_main]

use autoxide_kernel::time::Timestamp;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let _ = Timestamp::parse_rfc3339(text);
});

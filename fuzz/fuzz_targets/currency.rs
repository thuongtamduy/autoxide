//! Currency codes in request bodies and settings: parsing never panics, whatever the text.
#![no_main]

use autoxide_kernel::currency::Currency;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|code: &str| {
    let _ = Currency::parse(code);
});

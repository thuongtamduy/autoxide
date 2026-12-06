//! The `Host` and `Autoxide-Tenant` headers pick the tenant before any authentication, so they are fully untrusted:
//! any header bytes must produce a hint (possibly empty), never a panic.
#![no_main]

use autoxide_kernel::unstable::tenancy::TenantHint;
use http::HeaderValue;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&[u8], &[u8])| {
    let (host, tenant) = input;
    // Như kernel đọc header: giá trị không phải chữ hiển thị được thì coi như không có.
    let text = |bytes: &[u8]| {
        HeaderValue::from_bytes(bytes).ok().and_then(|value| value.to_str().ok().map(str::to_owned))
    };
    let hint = TenantHint::new(text(host), text(tenant));
    let _ = (hint.host(), hint.tenant());
});

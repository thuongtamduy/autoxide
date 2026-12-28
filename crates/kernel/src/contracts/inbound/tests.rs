// Tests của phần không cần database: khoá thông báo, `Debug` không lộ nội dung, lỗi JSON không trích thân.

use super::*;
use crate::tenancy::TenantId;

#[test]
fn khoa_thong_bao_theo_khach_cap_duong_va_ma() {
    let key = |issuer: u128, path: &str, id: &str| {
        store::delivery_key(TenantId::from_uuid(uuid::Uuid::from_u128(issuer)), path, id)
    };
    let base = key(1, "/a", "bc");
    assert_eq!(base, key(1, "/a", "bc"));
    // `/a` + `bc` và `/ab` + `c` nối lại như nhau nhưng là hai thông báo.
    for other in [key(2, "/a", "bc"), key(1, "/ab", "c"), key(1, "/a", "bd"), key(1, "/a", "")] {
        assert_ne!(base, other);
    }
}

#[test]
fn debug_va_loi_json_khong_lo_than() {
    let headers = Headers::from_pairs([("X-Signature", "s3cret-signature")]);
    let request =
        InboundRequest::new("POST", "vnp_Hash=s3cret-hash", headers, "{\"card\": \"s3cret-card\"");
    let shown = format!("{request:?}");
    assert!(!shown.contains("s3cret"), "{shown}");
    let error = request.json::<serde_json::Value>().unwrap_err();
    assert_eq!(error.code(), "bad_request");
    assert!(!error.to_string().contains("s3cret"), "{error}");
    let typed = InboundRequest::new("POST", "", Headers::new(), "{\"n\": \"s3cret\"}");
    let error = typed.json::<std::collections::HashMap<String, u32>>().unwrap_err();
    assert!(!format!("{error} {error:?}").contains("s3cret"), "{error:?}");
}

#[test]
fn doc_query_da_giai_ma() {
    let request = InboundRequest::new("GET", "a=1&b=x%20y&a=2", Headers::new(), "");
    let pairs = request.query_pairs();
    assert_eq!(pairs, [("a", "1"), ("b", "x y"), ("a", "2")].map(|(n, v)| (n.into(), v.into())));
    assert_eq!((request.query(), request.body()), ("a=1&b=x%20y&a=2", &b""[..]));
}

#[test]
fn khach_cap_dia_chi_dat_duoc_trong_test() {
    let request = InboundRequest::new("POST", "", Headers::new(), "x");
    assert_eq!(request.issued_by(), crate::tenancy::DEFAULT_TENANT);
    let other = TenantId::from_uuid(uuid::Uuid::from_u128(7));
    assert_eq!(request.at_address_of(other).issued_by(), other);
}

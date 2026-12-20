//! Test của `token.rs`.

use super::*;
use autoxide_kernel::time::Duration as TimeSpan;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

fn tokens() -> AccessTokens {
    AccessTokens::new(b"0123456789abcdef0123456789abcdef".to_vec(), Duration::from_secs(900))
}

pub(super) fn now() -> Timestamp {
    Timestamp::from_unix_seconds(1_800_000_000).unwrap()
}

pub(super) fn stamp() -> crate::session::Stamp {
    crate::session::Stamp {
        id: Uuid::nil(),
        authenticated_at: now(),
        multi_factor: false,
        ends_at: now() + autoxide_kernel::time::Duration::from_days(365),
    }
}

pub(super) fn stamp_at(id: Uuid, at: Timestamp) -> crate::session::Stamp {
    crate::session::Stamp {
        id,
        authenticated_at: at,
        multi_factor: false,
        ends_at: at + autoxide_kernel::time::Duration::from_days(365),
    }
}

#[tokio::test]
async fn header_da_ma_hoa_dung() {
    assert_eq!(
        String::from_utf8(URL_SAFE_NO_PAD.decode(HEADER).unwrap()).unwrap(),
        r#"{"alg":"HS256","typ":"JWT"}"#
    );
}

/// Ký `claims` (JSON) bằng `key` như bản một khách cũ (khoá cấu hình, không theo khách).
fn sign_with(key: &[u8], claims: &str) -> String {
    let payload = URL_SAFE_NO_PAD.encode(claims.as_bytes());
    let signing_input = format!("{HEADER}.{payload}");
    let mut mac = hmac(key).unwrap();
    mac.update(signing_input.as_bytes());
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

#[tokio::test]
async fn cap_roi_kiem_lai_duoc() {
    let user = Uuid::now_v7();
    let token = tokens().issue(DEFAULT_TENANT, user, now(), stamp()).await.unwrap();

    assert_eq!(token.split('.').count(), 3);
    assert_eq!(
        tokens().verify(&token, now()).await.map(|v| (v.tenant, v.user)).unwrap(),
        (DEFAULT_TENANT, user)
    );
    let (_, payload) = token.split_once('.').unwrap();
    let claims: Claims = decode_json(payload.split_once('.').unwrap().0).unwrap();
    assert_eq!(claims.tid, Some(DEFAULT_TENANT.as_uuid()));
}

/// Khách khác ký bằng khoá riêng; đổi `tid` mà giữ chữ ký thì bị từ chối; token thiếu `tid` hay
/// thiếu `sid` bị từ chối.
#[tokio::test]
async fn khoa_theo_khach_va_token_cu() {
    let other = TenantId::from_uuid(Uuid::now_v7());
    let user = Uuid::now_v7();
    let token = tokens().issue(other, user, now(), stamp()).await.unwrap();
    assert_eq!(
        tokens().verify(&token, now()).await.map(|v| (v.tenant, v.user)).unwrap(),
        (other, user)
    );
    // Khoá của khách khác khác khoá cấu hình: cùng nội dung, khác chữ ký.
    let in_default = tokens().issue(DEFAULT_TENANT, user, now(), stamp()).await.unwrap();
    assert_ne!(token.rsplit_once('.').unwrap().1, in_default.rsplit_once('.').unwrap().1);

    // `tid` đổi sang khách mặc định (hay khách khác), chữ ký giữ nguyên.
    let signature = token.rsplit_once('.').unwrap().1;
    for tid in [DEFAULT_TENANT, TenantId::from_uuid(Uuid::now_v7())] {
        let claims = format!(
            r#"{{"iss":"autoxide","sub":"{user}","tid":"{tid}","iat":0,"exp":9999999999}}"#
        );
        let forged = format!("{HEADER}.{}.{signature}", URL_SAFE_NO_PAD.encode(claims.as_bytes()));
        assert_eq!(tokens().verify(&forged, now()).await.unwrap_err().code(), "auth.invalid_token");
    }

    // Token không `tid` (ký bằng khoá cấu hình), hay không `sid` (không kiểm được phiên): bị từ chối,
    // phiên bản 0.x không giữ đường token cũ.
    let legacy = sign_with(
        b"0123456789abcdef0123456789abcdef",
        &format!(
            r#"{{"iss":"autoxide","sub":"{user}","sid":"{}","iat":0,"exp":9999999999}}"#,
            Uuid::now_v7()
        ),
    );
    assert_eq!(tokens().verify(&legacy, now()).await.unwrap_err().code(), "auth.invalid_token");
    let sessionless = tokens()
        .sign(
            other,
            &Claims {
                iss: ISSUER.to_owned(),
                sub: user,
                tid: Some(other.as_uuid()),
                iat: 0,
                exp: 9_999_999_999,
                auth_time: None,
                sid: None,
                acr: None,
                act: None,
                vas: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        tokens().verify(&sessionless, now()).await.unwrap_err().code(),
        "auth.invalid_token"
    );

    // Token "xem như" không được mang `sid`, và phải có đủ cả `vas` lẫn `act`.
    let claims = |sid, act, vas| Claims {
        iss: ISSUER.to_owned(),
        sub: user,
        tid: Some(other.as_uuid()),
        iat: 0,
        exp: 9_999_999_999,
        auth_time: None,
        sid,
        acr: None,
        act,
        vas,
    };
    let id = Some(Uuid::now_v7());
    let actor = Some(ActClaim { sub: Uuid::now_v7() });
    for broken in [claims(id, actor, id), claims(None, None, id), claims(None, actor, None)] {
        let token = tokens().sign(other, &broken).await.unwrap();
        assert_eq!(tokens().verify(&token, now()).await.unwrap_err().code(), "auth.invalid_token");
    }
    let view_as = tokens().sign(other, &claims(None, actor, id)).await.unwrap();
    assert!(tokens().verify(&view_as, now()).await.unwrap().view_as.is_some());
}

#[tokio::test]
async fn het_han_thi_bao_rieng() {
    let token = tokens().issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).await.unwrap();

    let still_valid = tokens().verify(&token, now() + TimeSpan::from_secs(899)).await;
    let expired = tokens().verify(&token, now() + TimeSpan::from_secs(900)).await;

    assert!(still_valid.is_ok());
    assert_eq!(expired.unwrap_err().code(), "auth.token_expired");
}

fn keyed(key: &[u8]) -> AccessTokens {
    AccessTokens::new(key.to_vec(), Duration::from_secs(900))
}

const OLD: &[u8] = b"old-key-old-key-old-key-old-key!";
const NEW: &[u8] = b"new-key-new-key-new-key-new-key!";

/// Đổi khoá: token ký bằng khoá cũ vẫn hợp lệ khi khoá cũ nằm trong danh sách chuyển tiếp — ở
/// khách mặc định lẫn khách khác (khoá dẫn theo khách).
#[tokio::test]
async fn token_ky_bang_khoa_cu_van_hop_le_trong_chuyen_tiep() {
    let user = Uuid::now_v7();
    let other = TenantId::from_uuid(Uuid::now_v7());
    let rotated = keyed(NEW).with_previous(vec![OLD.to_vec()]);
    for tenant in [DEFAULT_TENANT, other] {
        let old = keyed(OLD).issue(tenant, user, now(), stamp()).await.unwrap();
        assert_eq!(
            rotated.verify(&old, now()).await.map(|v| (v.tenant, v.user)).unwrap(),
            (tenant, user)
        );
        // Bỏ khoá cũ khỏi danh sách thì token cũ hết hiệu lực.
        assert_eq!(keyed(NEW).verify(&old, now()).await.unwrap_err().code(), "auth.invalid_token");
    }
}

#[tokio::test]
async fn token_ky_bang_khoa_la_bi_tu_choi() {
    let rotated = keyed(NEW).with_previous(vec![OLD.to_vec()]);
    let stranger = keyed(b"someone-elses-key-someone-elses!")
        .issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp())
        .await;
    assert_eq!(
        rotated.verify(&stranger.unwrap(), now()).await.unwrap_err().code(),
        "auth.invalid_token"
    );
}

#[tokio::test]
async fn token_moi_ky_bang_khoa_moi() {
    let rotated = keyed(NEW).with_previous(vec![OLD.to_vec()]);
    let token = rotated.issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).await.unwrap();
    assert!(keyed(NEW).verify(&token, now()).await.is_ok());
    assert!(keyed(OLD).verify(&token, now()).await.is_err());
}

#[tokio::test]
async fn sai_khoa_sua_noi_dung_hay_hong_deu_bi_tu_choi() {
    let token = tokens().issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).await.unwrap();
    let other_key =
        AccessTokens::new(b"another-key-another-key-another!!".to_vec(), Duration::from_secs(900));
    let (signing_input, signature) = token.rsplit_once('.').unwrap();
    let (_, payload) = signing_input.split_once('.').unwrap();
    // Đổi `sub` sang người khác mà giữ chữ ký cũ.
    let forged_claims =
        format!(r#"{{"iss":"autoxide","sub":"{}","iat":0,"exp":9999999999}}"#, Uuid::now_v7());
    let forged =
        format!("{HEADER}.{}.{signature}", URL_SAFE_NO_PAD.encode(forged_claims.as_bytes()));
    // Token "không chữ ký" kiểu `alg: none`.
    let none_header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let unsigned = format!("{none_header}.{payload}.");

    for bad in [
        other_key.issue(DEFAULT_TENANT, Uuid::now_v7(), now(), stamp()).await.unwrap(),
        forged,
        unsigned,
        format!("{token}.extra"),
        "not-a-token".to_owned(),
        String::new(),
    ] {
        let error = tokens().verify(&bad, now()).await.unwrap_err();
        assert_eq!(error.code(), "auth.invalid_token", "{bad}");
    }
}

#[tokio::test]
async fn refresh_token_ngau_nhien_va_bam_on_dinh() {
    let first = random_token(32).unwrap();
    let second = random_token(32).unwrap();

    assert_eq!(first.len(), 43);
    assert_ne!(first, second);
    assert_eq!(hash_refresh_token(&first), hash_refresh_token(&first));
    assert_ne!(hash_refresh_token(&first), first);
}

#[tokio::test]
async fn debug_khong_in_khoa() {
    assert!(!format!("{:?}", tokens()).contains("0123456789"));
}

/// Khách mặc định cũng ký bằng khoá dẫn xuất: token mang `tid` khách mặc định mà ký thẳng bằng khoá ký (như bản cũ)
/// bị từ chối; token do máy chủ cấp thì kiểm được.
#[tokio::test]
async fn khach_mac_dinh_khong_ky_thang_bang_khoa_ky() {
    let user = Uuid::now_v7();
    let issued = tokens().issue(DEFAULT_TENANT, user, now(), stamp()).await.unwrap();
    assert_eq!(tokens().verify(&issued, now()).await.unwrap().tenant, DEFAULT_TENANT);
    let claims = URL_SAFE_NO_PAD.decode(issued.split('.').nth(1).unwrap()).unwrap();
    let raw = sign_with(b"0123456789abcdef0123456789abcdef", &String::from_utf8(claims).unwrap());
    assert_ne!(raw, issued);
    assert_eq!(tokens().verify(&raw, now()).await.unwrap_err().code(), "auth.invalid_token");
}

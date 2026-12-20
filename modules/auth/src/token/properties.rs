//! Thử phá access token: khoá sinh ngẫu nhiên lúc chạy.

use super::*;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use proptest::prelude::*;

fn tenant() -> impl Strategy<Value = TenantId> {
    prop_oneof![
        Just(DEFAULT_TENANT),
        any::<u128>().prop_map(|id| TenantId::from_uuid(Uuid::from_u128(id)))
    ]
}

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).unwrap()
}

/// Không đặt `AUTOXIDE_AUTH_TOKEN_SECRET`: khoá dẫn từ khoá gốc — hai tiến trình (hai `SecretKey` trên cùng
/// database, hay cùng `AUTOXIDE_SECRET_KEY`) nhận token của nhau; đổi khoá gốc (cũ vào `…_PREVIOUS`) thì token cũ
/// vẫn được nhận; khoá gốc khác thì không. Cả SQLite và Postgres.
#[tokio::test]
async fn khoa_dan_xuat_on_dinh_giua_hai_tien_trinh() {
    use autoxide_kernel::secret::SecretKey;
    autoxide_testkit::TestDatabase::run(async |test| {
        let database = crate::testing::services(test).await.database;
        let ttl = Duration::from_secs(900);
        let user = Uuid::now_v7();
        // Khoá gốc kernel tự sinh, giữ trong database.
        let first = AccessTokens::derived(SecretKey::new(database.clone(), None), ttl);
        let second = AccessTokens::derived(SecretKey::new(database.clone(), None), ttl);
        let token = first
            .issue(DEFAULT_TENANT, user, super::tests::now(), super::tests::stamp())
            .await
            .unwrap();
        assert_eq!(second.verify(&token, super::tests::now()).await.unwrap().user, user);

        // `AUTOXIDE_SECRET_KEY` cấu hình: hai máy chủ cùng giá trị nhận token của nhau.
        let master = b"a-configured-master-key-that-is-long-enough-01".to_vec();
        let configured = |key: &[u8]| SecretKey::new(database.clone(), Some(key.to_vec()));
        let one = AccessTokens::derived(configured(&master), ttl);
        let two = AccessTokens::derived(configured(&master), ttl);
        let token = one
            .issue(DEFAULT_TENANT, user, super::tests::now(), super::tests::stamp())
            .await
            .unwrap();
        assert_eq!(two.verify(&token, super::tests::now()).await.unwrap().user, user);

        // Đổi khoá gốc: token ký bằng khoá cũ vẫn được nhận; khoá gốc lạ thì không.
        let next = b"the-next-master-key-after-rotation-0123456789".to_vec();
        let rotated =
            AccessTokens::derived(configured(&next).with_previous(vec![master.clone()]), ttl);
        assert_eq!(rotated.verify(&token, super::tests::now()).await.unwrap().user, user);
        let stranger =
            AccessTokens::derived(configured(b"some-other-master-key-nobody-shares-0123456"), ttl);
        assert!(stranger.verify(&token, super::tests::now()).await.is_err());
    })
    .await
    .unwrap();
}

/// Chạy `future` tới xong trong test proptest (thân proptest không là `async`).
fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(future)
}

proptest! {
    #[test]
    fn cap_roi_kiem_lai_ra_dung_khach_va_nguoi_dung(
        key in proptest::collection::vec(any::<u8>(), 32..64),
        tenant in tenant(),
        user in any::<u128>(),
        session in any::<u128>(),
        now in 1_000_000_000i64..4_000_000_000,
    ) {
        block(async move {
            let tokens = AccessTokens::new(key, Duration::from_secs(900));
            let (user, session) = (Uuid::from_u128(user), Uuid::from_u128(session));
            let token = tokens.issue(tenant, user, at(now), super::tests::stamp_at(session, at(now))).await.unwrap();
            let verified = tokens.verify(&token, at(now + 899)).await.unwrap();
            prop_assert_eq!((verified.tenant, verified.user, verified.session), (tenant, user, Some(session)));
            // Hết hạn đúng lúc `exp`.
            let expired = tokens.verify(&token, at(now + 900)).await.unwrap_err();
            prop_assert_eq!(expired.code(), "auth.token_expired");
            Ok(())
        })?;
    }

    #[test]
    fn sua_mot_ky_tu_hay_khoa_khac_thi_tu_choi(
        key in proptest::collection::vec(any::<u8>(), 32..64),
        other in proptest::collection::vec(any::<u8>(), 32..64),
        tenant in tenant(),
        index in any::<proptest::sample::Index>(),
        replacement in proptest::char::range('-', 'z'),
    ) {
        block(async move {
            let tokens = AccessTokens::new(key.clone(), Duration::from_secs(900));
            let now = at(1_800_000_000);
            let token = tokens.issue(tenant, Uuid::nil(), now, super::tests::stamp_at(Uuid::nil(), now)).await.unwrap();
            if other != key {
                prop_assert!(AccessTokens::new(other, Duration::from_secs(900)).verify(&token, now).await.is_err());
            }
            let mut chars: Vec<char> = token.chars().collect();
            let at_index = index.index(chars.len());
            prop_assume!(chars[at_index] != replacement);
            chars[at_index] = replacement;
            let tampered: String = chars.into_iter().collect();
            prop_assert!(tokens.verify(&tampered, now).await.is_err(), "{tampered}");
            Ok(())
        })?;
    }

    #[test]
    fn chuoi_bat_ky_khong_panic(token in "\\PC{0,300}|[A-Za-z0-9_-]{0,40}\\.[A-Za-z0-9_-]{0,80}\\.[A-Za-z0-9_-]{0,50}") {
        block(async move {
            let tokens = AccessTokens::new(vec![7; 32], Duration::from_secs(900));
            prop_assert!(tokens.verify(&token, at(1_800_000_000)).await.is_err());
            Ok(())
        })?;
    }

    #[test]
    fn khoa_cu_van_kiem_duoc_trong_luc_doi_khoa(
        old in proptest::collection::vec(any::<u8>(), 32..64),
        new in proptest::collection::vec(any::<u8>(), 32..64),
        tenant in tenant(),
    ) {
        block(async move {
            let now = at(1_800_000_000);
            let token = AccessTokens::new(old.clone(), Duration::from_secs(900))
                .issue(tenant, Uuid::nil(), now, super::tests::stamp_at(Uuid::nil(), now)).await
                .unwrap();
            let rotated = AccessTokens::new(new, Duration::from_secs(900)).with_previous(vec![old]);
            prop_assert_eq!(rotated.verify(&token, now).await.unwrap().tenant, tenant);
            Ok(())
        })?;
    }
}

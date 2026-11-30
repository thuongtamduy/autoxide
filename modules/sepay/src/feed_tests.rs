//! Test của `feed.rs`, tách ra file riêng để CodeQL bỏ qua code chỉ dùng cho test (D-20261127-codeql-skip-tests).

use super::*;

#[test]
fn con_tro_ma_hoa_roi_doc_lai_duoc() {
    for cursor in [
        Cursor::From { from: "2026-11-18 09:00:00".to_owned(), page: 3 },
        Cursor::Since { since: "a1b2c3d4-e5f6-7890-abcd-ef1234567890".to_owned(), page: 1 },
    ] {
        assert_eq!(Cursor::parse(&cursor.encode()), Some(cursor));
    }
    for bad in ["", "since|x", "other|x|1", "since|x|0", "since|x|abc"] {
        assert_eq!(Cursor::parse(bad), None, "{bad}");
    }
}

#[test]
fn moc_dau_tinh_theo_gio_viet_nam() {
    let now = Timestamp::parse_rfc3339("2026-11-21T20:00:00Z").unwrap();
    // 20:00 UTC ngày 21 = 03:00 ngày 22 giờ Việt Nam; lùi 3 ngày.
    assert_eq!(
        Cursor::first(now),
        Cursor::From { from: "2026-11-19 03:00:00".to_owned(), page: 1 }
    );
}

/// Thử phá chữ ký webhook (D-20261123-property-fuzzing). Secret sinh ngẫu nhiên lúc chạy.
mod properties {
    use super::*;
    use proptest::prelude::*;

    const NOW: i64 = 1_790_000_000;

    fn signed(secret: &[u8], timestamp: &str, body: &[u8]) -> String {
        let mut raw = timestamp.as_bytes().to_vec();
        raw.push(b'.');
        raw.extend_from_slice(body);
        format!("sha256={}", hex(&hmac_sha256(secret, &raw)))
    }

    proptest! {
        #[test]
        fn chu_ky_dung_trong_cua_so_thi_nhan(
            secret in proptest::collection::vec(any::<u8>(), 1..64),
            body in proptest::collection::vec(any::<u8>(), 0..512),
            skew in -MAX_SKEW_SECONDS..=MAX_SKEW_SECONDS,
        ) {
            let timestamp = (NOW + skew).to_string();
            let signature = signed(&secret, &timestamp, &body);
            prop_assert!(
                check_signature(&secret, Some(&timestamp), Some(&signature), &body, NOW).is_ok()
            );
        }

        #[test]
        fn sua_mot_byte_cua_than_thi_tu_choi(
            secret in proptest::collection::vec(any::<u8>(), 1..64),
            body in proptest::collection::vec(any::<u8>(), 1..512),
            index in any::<proptest::sample::Index>(),
            flip in 1u8..=255,
        ) {
            let timestamp = NOW.to_string();
            let signature = signed(&secret, &timestamp, &body);
            let mut tampered = body.clone();
            let at = index.index(tampered.len());
            tampered[at] ^= flip;
            prop_assert!(
                check_signature(&secret, Some(&timestamp), Some(&signature), &tampered, NOW)
                    .is_err()
            );
        }

        #[test]
        fn ngoai_cua_so_thi_tu_choi_ke_ca_so_bien(
            secret in proptest::collection::vec(any::<u8>(), 1..64),
            signed_at in prop_oneof![
                Just(i64::MIN),
                Just(i64::MAX),
                any::<i64>(),
                (NOW + MAX_SKEW_SECONDS + 1)..i64::MAX,
            ],
        ) {
            prop_assume!(NOW.abs_diff(signed_at) > MAX_SKEW_SECONDS.unsigned_abs());
            let timestamp = signed_at.to_string();
            let body = br#"{"id":1}"#;
            let signature = signed(&secret, &timestamp, body);
            let checked = check_signature(&secret, Some(&timestamp), Some(&signature), body, NOW);
            prop_assert!(checked.is_err());
        }

        #[test]
        fn header_bat_ky_khong_panic(
            timestamp in proptest::option::of("\\PC{0,30}"),
            signature in proptest::option::of("\\PC{0,80}"),
            body in proptest::collection::vec(any::<u8>(), 0..256),
            now in any::<i64>(),
        ) {
            let _ = check_signature(b"k", timestamp.as_deref(), signature.as_deref(), &body, now);
        }

        #[test]
        fn than_webhook_bat_ky_khong_panic(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            if let Ok(parsed) = serde_json::from_slice::<WebhookBody>(&body) {
                let _ = parsed.into_transaction();
            }
        }

        #[test]
        fn con_tro_bat_ky_khong_panic_va_doc_lai_nguyen_ven(
            raw in "\\PC{0,60}",
            mark in "\\PC{0,40}",
            page in 1u32..,
        ) {
            if let Some(cursor) = Cursor::parse(&raw) {
                let _ = cursor.next_page();
            }
            for cursor in [
                Cursor::From { from: mark.clone(), page },
                Cursor::Since { since: mark.clone(), page },
            ] {
                prop_assert_eq!(Cursor::parse(&cursor.encode()), Some(cursor));
            }
        }
    }

    #[test]
    fn timestamp_am_cuc_bien_khong_panic() {
        // Ca tái hiện: `now - i64::MIN` tràn số và panic trước khi sửa.
        let timestamp = i64::MIN.to_string();
        assert!(check_signature(b"k", Some(&timestamp), Some("sha256=00"), b"{}", NOW).is_err());
    }
}

//! Trần tin quảng cáo 24 giờ dùng chung (`MarketingLimits`, NĐ 91/2020 Điều 13 khoản 5) với quy tắc đi kèm gói `vn`
//! (`notifications.send_windows`: 3 SMS, 3 email): đếm theo địa chỉ và kênh, gọi lại cùng khoá không đếm hai lần,
//! trả chỗ, chỗ trống mở lại sau 24 giờ tính từ tin cũ nhất (lần thử lại dời mốc tới lúc gửi thật), gọi đồng thời không
//! vượt trần, khách này đủ trần không chặn khách khác cùng địa chỉ. Cả SQLite và Postgres.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};

use crate::api::{MarketingAllowance, MarketingLimits};
use crate::tests::app;

#[tokio::test]
async fn ba_thu_moi_24_gio_dem_theo_dia_chi_va_kenh() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let start = Timestamp::now();
        for index in 0..3 {
            let at = start + Duration::from_mins(index);
            let answer = limits
                .reserve(DEFAULT_TENANT, "email", "Buyer@Example.com", &format!("t:{index}"), at)
                .await
                .unwrap();
            assert_eq!(answer, MarketingAllowance::Allowed);
        }
        // Thư thứ tư (khác hoa thường vẫn là một địa chỉ): đủ trần, chỗ trống mở sau 24 giờ tính từ thư đầu.
        let at = start + Duration::from_mins(10);
        let fourth =
            limits.reserve(DEFAULT_TENANT, "email", " buyer@example.com", "t:3", at).await.unwrap();
        assert_eq!(
            fourth,
            MarketingAllowance::LimitReached { retry_at: start + Duration::from_hours(24) }
        );
        // Gọi lại khoá đã đếm (job thử lại): không đếm thêm, vẫn cho gửi.
        let again = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:1", at).await;
        assert_eq!(again.unwrap(), MarketingAllowance::Allowed);
        // Địa chỉ khác, kênh khác: đếm riêng.
        let other = limits.reserve(DEFAULT_TENANT, "email", "other@example.com", "o:1", at).await;
        assert_eq!(other.unwrap(), MarketingAllowance::Allowed);
        let sms = limits.reserve(DEFAULT_TENANT, "sms", "+84912345678", "s:1", at).await;
        assert_eq!(sms.unwrap(), MarketingAllowance::Allowed);
        // Kênh không có trần trong quy tắc: không đếm.
        for index in 0..5 {
            let zns = limits
                .reserve(DEFAULT_TENANT, "zns", "+84912345678", &format!("z:{index}"), at)
                .await;
            assert_eq!(zns.unwrap(), MarketingAllowance::Allowed);
        }
        // Trả một chỗ (thư không gửi được): thư kế tiếp đi được.
        limits.release(DEFAULT_TENANT, "t:2").await.unwrap();
        let after = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:3", at).await;
        assert_eq!(after.unwrap(), MarketingAllowance::Allowed);
        // 24 giờ sau thư đầu: thư đầu ra khỏi cửa sổ.
        let full = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:4", at).await;
        assert!(matches!(full.unwrap(), MarketingAllowance::LimitReached { .. }));
        let later = start + Duration::from_hours(24) + Duration::from_mins(1);
        let next = limits.reserve(DEFAULT_TENANT, "email", "buyer@example.com", "t:4", later).await;
        assert_eq!(next.unwrap(), MarketingAllowance::Allowed);
        // Số sai dạng: lỗi rõ, không đếm.
        let bad = limits.reserve(DEFAULT_TENANT, "sms", "abc", "s:2", at).await.unwrap_err();
        assert_eq!(bad.code(), "compliance.marketing_address_invalid");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let at = Timestamp::now();
        let tasks: Vec<_> = (0..8)
            .map(|index| {
                let limits = limits.clone();
                tokio::spawn(async move {
                    limits
                        .reserve(DEFAULT_TENANT, "sms", "+84987654321", &format!("c:{index}"), at)
                        .await
                        .unwrap()
                })
            })
            .collect();
        let mut allowed = 0;
        for task in tasks {
            if task.await.unwrap() == MarketingAllowance::Allowed {
                allowed += 1;
            }
        }
        assert_eq!(allowed, 3);
    })
    .await
    .unwrap();
}

/// Job thử lại cùng khoá muộn hơn: mốc của tin dời tới lần gửi thật, chỗ trống mở lại 24 giờ sau lần đó.
#[tokio::test]
async fn thu_lai_doi_moc_toi_lan_gui_that() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let start = Timestamp::now();
        let address = "late@example.com";
        let first = limits.reserve(DEFAULT_TENANT, "email", address, "r:0", start).await.unwrap();
        assert_eq!(first, MarketingAllowance::Allowed);
        // Lần giữ chỗ đầu hỏng, job thử lại 30 phút sau rồi gửi được.
        let retried = start + Duration::from_mins(30);
        let again = limits.reserve(DEFAULT_TENANT, "email", address, "r:0", retried).await;
        assert_eq!(again.unwrap(), MarketingAllowance::Allowed);
        for index in 1..3 {
            let at = retried + Duration::from_mins(index);
            let answer =
                limits.reserve(DEFAULT_TENANT, "email", address, &format!("r:{index}"), at).await;
            assert_eq!(answer.unwrap(), MarketingAllowance::Allowed);
        }
        let full = limits
            .reserve(DEFAULT_TENANT, "email", address, "r:3", retried + Duration::from_mins(5))
            .await
            .unwrap();
        assert_eq!(
            full,
            MarketingAllowance::LimitReached { retry_at: retried + Duration::from_hours(24) }
        );
        // Thử lại trễ hơn 24 giờ: lần giữ chỗ cũ đã ra khỏi cửa sổ, đếm lại như tin mới.
        let other = "stale@example.com";
        let t0 = start;
        let reserve = |reference: &'static str, at: Timestamp| {
            let limits = limits.clone();
            async move { limits.reserve(DEFAULT_TENANT, "email", other, reference, at).await.unwrap() }
        };
        assert_eq!(reserve("x:0", t0).await, MarketingAllowance::Allowed);
        assert_eq!(reserve("x:1", t0 + Duration::from_hours(1)).await, MarketingAllowance::Allowed);
        assert_eq!(reserve("x:2", t0 + Duration::from_hours(1)).await, MarketingAllowance::Allowed);
        let day = t0 + Duration::from_hours(24);
        assert_eq!(reserve("x:3", day + Duration::from_mins(1)).await, MarketingAllowance::Allowed);
        let late = reserve("x:0", day + Duration::from_mins(5)).await;
        assert!(matches!(late, MarketingAllowance::LimitReached { .. }), "{late:?}");
    })
    .await
    .unwrap();
}

/// Đếm theo khách: khách mặc định gửi đủ trần tới một địa chỉ, khách `acme` vẫn gửi được tới chính địa chỉ đó.
#[tokio::test]
async fn tran_dem_rieng_tung_khach() {
    TestDatabase::run(async |test| {
        let app =
            TestApp::builder(test).tenant("acme").module(crate::module()).build().await.unwrap();
        let acme = app.tenant("acme").await.unwrap().id();
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let at = Timestamp::now();
        for index in 0..3 {
            let answer = limits
                .reserve(DEFAULT_TENANT, "sms", "+84911111111", &format!("d:{index}"), at)
                .await;
            assert_eq!(answer.unwrap(), MarketingAllowance::Allowed);
        }
        let full = limits.reserve(DEFAULT_TENANT, "sms", "+84911111111", "d:3", at).await.unwrap();
        assert!(matches!(full, MarketingAllowance::LimitReached { .. }), "{full:?}");
        for index in 0..3 {
            let answer =
                limits.reserve(acme, "sms", "+84911111111", &format!("a:{index}"), at).await;
            assert_eq!(answer.unwrap(), MarketingAllowance::Allowed, "acme {index}");
        }
        let acme_full = limits.reserve(acme, "sms", "+84911111111", "a:3", at).await.unwrap();
        assert!(matches!(acme_full, MarketingAllowance::LimitReached { .. }), "{acme_full:?}");
    })
    .await
    .unwrap();
}

/// Thử lại cùng khoá nhưng với địa chỉ mới (người nhận đổi email): đếm cho địa chỉ mới — địa chỉ mới đã đủ trần thì
/// chặn; còn chỗ thì cho, và chỗ chuyển khỏi địa chỉ cũ.
#[tokio::test]
async fn thu_lai_voi_dia_chi_moi_dem_cho_dia_chi_moi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let limits = app.api::<dyn MarketingLimits>().unwrap();
        let at = Timestamp::now();
        let reserve = |address: &'static str, reference: &'static str| {
            let limits = limits.clone();
            async move { limits.reserve(DEFAULT_TENANT, "email", address, reference, at).await.unwrap() }
        };
        // Địa chỉ mới đã nhận đủ 3 thư.
        for reference in ["n:0", "n:1", "n:2"] {
            assert_eq!(reserve("new@example.com", reference).await, MarketingAllowance::Allowed);
        }
        assert_eq!(reserve("old@example.com", "r:1").await, MarketingAllowance::Allowed);
        // Thử lại `r:1` với địa chỉ mới: không được coi là "đã đếm".
        let moved = reserve("new@example.com", "r:1").await;
        assert!(matches!(moved, MarketingAllowance::LimitReached { .. }), "{moved:?}");
        // Còn chỗ ở địa chỉ mới: cho, và địa chỉ cũ được trả chỗ (gửi được 3 thư mới).
        limits.release(DEFAULT_TENANT, "n:0").await.unwrap();
        assert_eq!(reserve("new@example.com", "r:1").await, MarketingAllowance::Allowed);
        let full = reserve("new@example.com", "n:3").await;
        assert!(matches!(full, MarketingAllowance::LimitReached { .. }), "{full:?}");
        for reference in ["o:0", "o:1", "o:2"] {
            assert_eq!(reserve("old@example.com", reference).await, MarketingAllowance::Allowed);
        }
    })
    .await
    .unwrap();
}

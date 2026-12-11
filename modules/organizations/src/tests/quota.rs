//! Hạn mức số nút (cả SQLite và Postgres): chỗ giữ theo nút, bỏ lưu trữ dưới bản sao đọc trễ, nhiều lệnh bỏ lưu trữ
//! cùng lúc không làm mất chỗ của bên thắng.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, hold_missing, limit_exceeded,
};

use super::*;

/// Nhà cung cấp hạn mức giả: tối đa `max` chỗ cho mọi mã giữ chỗ (đã xác nhận hay chưa), giống nhà cung cấp thật ở
/// mức cần cho bài test — gọi lại cùng mã không giữ thêm; xác nhận mã không có thì `limit_hold_missing`; trả chỗ
/// mã không có thì `Ok`.
struct Slots {
    max: usize,
    /// Mã giữ chỗ → đã xác nhận chưa.
    held: Mutex<BTreeMap<String, bool>>,
}

impl Slots {
    fn new(max: usize) -> Arc<Self> {
        Arc::new(Slots { max, held: Mutex::new(BTreeMap::new()) })
    }

    fn confirmed(&self) -> Vec<String> {
        let held = self.held.lock().unwrap();
        held.iter()
            .filter(|(_, confirmed)| **confirmed)
            .map(|(reference, _)| reference.clone())
            .collect()
    }
}

#[autoxide_kernel::async_trait]
impl Entitlements for Slots {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default()))
    }

    async fn reserve(
        &self,
        _: TenantId,
        limit: &Limit,
        _: i64,
        reference: &str,
    ) -> Result<(), Error> {
        let mut held = self.held.lock().unwrap();
        if held.contains_key(reference) {
            return Ok(());
        }
        if held.len() >= self.max {
            let used = i64::try_from(held.len()).unwrap();
            return Err(limit_exceeded(limit.key(), used, i64::try_from(self.max).unwrap()));
        }
        held.insert(reference.to_owned(), false);
        Ok(())
    }

    async fn confirm(&self, _: TenantId, limit: &Limit, reference: &str) -> Result<(), Error> {
        match self.held.lock().unwrap().get_mut(reference) {
            Some(confirmed) => {
                *confirmed = true;
                Ok(())
            }
            None => Err(hold_missing(limit.key(), reference)),
        }
    }

    async fn release(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        self.held.lock().unwrap().remove(reference);
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// App với khách `a` (khách mặc định không có hạn mức) dùng nhà cung cấp `slots`; trả cả ID nút gốc của khách đó.
async fn app_with(test: &TestDatabase, slots: &Arc<Slots>) -> (TestApp, String) {
    let provider: Arc<dyn Entitlements> = slots.clone();
    let app = TestApp::builder(test)
        .tenant("a")
        .user_in("a", "admin", 1, &ALL)
        .provide::<dyn Entitlements>(provider)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("a").await.unwrap();
    let root = root_of(tenant.id()).as_uuid().to_string();
    expect(
        &app,
        "POST",
        "/unit-types",
        "admin",
        Some(json!({"code": "store", "name": "Store"})),
        StatusCode::CREATED,
    )
    .await;
    (app, root)
}

async fn new_unit(app: &TestApp, parent: &str, name: &str, status: StatusCode) -> Value {
    let body = json!({"parent_id": parent, "unit_type": "store", "name": name});
    expect(app, "POST", "/units", "admin", Some(body), status).await
}

async fn set_status(app: &TestApp, unit: &str, status: &str) -> (StatusCode, Value) {
    call(app, "POST", &format!("/units/{unit}/status"), "admin", Some(json!({"status": status})))
        .await
}

#[tokio::test]
async fn han_muc_so_nut_chan_nut_thua_va_tra_cho_khi_luu_tru() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(2);
        let (app, root) = app_with(test, &slots).await;
        let first = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        new_unit(&app, &root, "Two", StatusCode::CREATED).await;
        // Hết chỗ: không có nút thứ ba, và lần thử hỏng không để lại chỗ giữ.
        let refused = new_unit(&app, &root, "Three", StatusCode::FORBIDDEN).await;
        assert_eq!(refused["code"], "limit_exceeded", "{refused}");
        assert_eq!(slots.confirmed().len(), 2);
        // Lưu trữ trả chỗ; bỏ lưu trữ giữ lại; hết chỗ thì không bỏ lưu trữ được.
        assert_eq!(set_status(&app, &first, "archived").await.0, StatusCode::OK);
        assert_eq!(slots.confirmed().len(), 1);
        let third = id(&new_unit(&app, &root, "Three", StatusCode::CREATED).await);
        let (status, body) = set_status(&app, &first, "active").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("limit_exceeded")),
            "{body}"
        );
        let (_, archived) = call(&app, "GET", &format!("/units/{first}"), "admin", None).await;
        assert_eq!(archived["data"]["status"], "archived");
        assert_eq!(set_status(&app, &third, "archived").await.0, StatusCode::OK);
        assert_eq!(set_status(&app, &first, "active").await.0, StatusCode::OK);
        let confirmed = slots.confirmed();
        assert_eq!(confirmed.len(), 2, "{confirmed:?}");
        assert!(confirmed.contains(&format!("organizations.unit:{first}")), "{confirmed:?}");
        assert!(!confirmed.contains(&format!("organizations.unit:{third}")), "{confirmed:?}");
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ vẫn thấy nút `active` khi nút đã lưu trữ: bỏ lưu trữ phải đọc bản mới nhất, không thì bỏ qua việc
/// giữ chỗ và nút hoạt động trở lại mà không tốn hạn mức.
#[tokio::test]
async fn bo_luu_tru_giu_cho_du_ban_sao_doc_tre() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        test.freeze_reads(app.database()).await.unwrap();
        // Từ đây `read()` còn thấy nút `active`.
        assert_eq!(set_status(&app, &unit, "archived").await.0, StatusCode::OK);
        assert!(slots.confirmed().is_empty());
        assert_eq!(set_status(&app, &unit, "active").await.0, StatusCode::OK);
        assert_eq!(slots.confirmed(), vec![format!("organizations.unit:{unit}")]);
    })
    .await
    .unwrap();
}

/// Nhiều lệnh bỏ lưu trữ cùng một nút cùng lúc: đúng một lệnh thắng, các lệnh còn lại 409; chỗ của bên thắng còn
/// nguyên (bên thua không trả nhầm chỗ chung mã).
#[tokio::test]
async fn bo_luu_tru_dong_thoi_khong_mat_cho() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        assert_eq!(set_status(&app, &unit, "archived").await.0, StatusCode::OK);
        let (a, b, c, d, e, f) = tokio::join!(
            set_status(&app, &unit, "active"),
            set_status(&app, &unit, "active"),
            set_status(&app, &unit, "active"),
            set_status(&app, &unit, "active"),
            set_status(&app, &unit, "active"),
            set_status(&app, &unit, "active"),
        );
        let answers = [a, b, c, d, e, f];
        let won = answers.iter().filter(|(status, _)| *status == StatusCode::OK).count();
        assert_eq!(won, 1, "{answers:?}");
        assert!(
            answers.iter().all(|(status, body)| *status == StatusCode::OK
                || (*status == StatusCode::CONFLICT
                    && body["code"] == "organizations.invalid_transition")),
            "{answers:?}"
        );
        assert_eq!(slots.confirmed(), vec![format!("organizations.unit:{unit}")]);
    })
    .await
    .unwrap();
}

/// Hết hạn mức mà nút đang lưu trữ bị đổi sang đích không hợp lệ: báo `invalid_transition`, không phải
/// `limit_exceeded`, và không để lại chỗ giữ.
#[tokio::test]
async fn dich_khong_hop_le_tu_nut_luu_tru_khong_cham_han_muc() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(2);
        let (app, root) = app_with(test, &slots).await;
        let first = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        assert_eq!(set_status(&app, &first, "archived").await.0, StatusCode::OK);
        new_unit(&app, &root, "Two", StatusCode::CREATED).await;
        new_unit(&app, &root, "Three", StatusCode::CREATED).await;
        // Hết chỗ: bỏ lưu trữ thật sự bị từ chối vì hạn mức, còn đích sai thì vì chuyển trạng thái.
        let (status, body) = set_status(&app, &first, "suspended").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "organizations.invalid_transition", "{body}");
        let (status, body) = set_status(&app, &first, "bogus").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body) = set_status(&app, &first, "active").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "limit_exceeded", "{body}");
        assert_eq!(slots.confirmed().len(), 2);
    })
    .await
    .unwrap();
}

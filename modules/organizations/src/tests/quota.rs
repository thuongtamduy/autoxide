//! Hạn mức số nút (cả SQLite và Postgres): chỗ giữ theo từng lần tính nút, bỏ lưu trữ dưới bản sao đọc trễ, lệnh song
//! song trên cùng nút không trả nhầm chỗ của nhau, người không có quyền không đụng hạn mức.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, hold_missing, limit_exceeded,
};
use tokio::sync::Notify;

use super::*;

/// Khoá của mức chung; mức theo loại là `organizations.units.<loại>`.
pub(super) const GENERAL: &str = "organizations.units";

/// Nhà cung cấp hạn mức giả, giống nhà cung cấp thật ở mức cần cho bài test: mỗi (khoá mức, mã giữ chỗ) một chỗ; gọi
/// lại cùng mã không giữ thêm; xác nhận mã không có thì `limit_hold_missing`; trả mã không có thì `Ok`. Ghi lại mọi
/// lời gọi, và tạm dừng được lần trả chỗ chung kế tiếp để dựng đúng thứ tự xen kẽ của hai lệnh.
pub(super) struct Slots {
    /// Khoá mức → số chỗ tối đa; khoá không có thì không giới hạn.
    max: BTreeMap<String, usize>,
    /// (khoá mức, mã) → đã xác nhận chưa.
    held: Mutex<BTreeMap<(String, String), bool>>,
    /// `<việc> <khoá mức> <mã>` theo thứ tự gọi.
    calls: Mutex<Vec<String>>,
    /// Lời gọi kế tiếp có dạng `<việc> <khoá mức> ` (vd `release organizations.units `) lỗi một lần.
    fail: Mutex<Option<String>>,
    /// Lần `release` chỗ chung kế tiếp báo `reached` rồi chờ `go`.
    pause: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl Slots {
    /// Tối đa `general` chỗ chung; `parts`: (loại, tối đa).
    pub(super) fn new(general: usize, parts: &[(&str, usize)]) -> Arc<Self> {
        let mut max = BTreeMap::from([(GENERAL.to_owned(), general)]);
        for (part, limit) in parts {
            max.insert(format!("{GENERAL}.{part}"), *limit);
        }
        Arc::new(Slots {
            max,
            held: Mutex::new(BTreeMap::new()),
            calls: Mutex::new(Vec::new()),
            fail: Mutex::new(None),
            pause: Mutex::new(None),
        })
    }

    /// Mã đang giữ (xác nhận hay chưa) của khoá `key`.
    pub(super) fn references(&self, key: &str) -> Vec<String> {
        let held = self.held.lock().unwrap();
        held.keys().filter(|(k, _)| k == key).map(|(_, reference)| reference.clone()).collect()
    }

    /// Mã đã xác nhận của mức chung.
    pub(super) fn confirmed(&self) -> Vec<String> {
        let held = self.held.lock().unwrap();
        held.iter()
            .filter(|((key, _), confirmed)| key == GENERAL && **confirmed)
            .map(|((_, reference), _)| reference.clone())
            .collect()
    }

    /// Số lời gọi có nhắc tới nút `unit`.
    pub(super) fn calls_about(&self, unit: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|call| call.contains(unit)).count()
    }

    /// Lời gọi kế tiếp bắt đầu bằng `prefix` lỗi (giả nhà cung cấp hỏng một lần).
    pub(super) fn fail_next(&self, prefix: &str) {
        *self.fail.lock().unwrap() = Some(prefix.to_owned());
    }

    /// Ghi lời gọi; lời gọi khớp `fail_next` thì lỗi.
    fn record(&self, call: String) -> Result<(), Error> {
        let mut fail = self.fail.lock().unwrap();
        let failing = fail.as_ref().is_some_and(|prefix| call.starts_with(prefix.as_str()));
        self.calls.lock().unwrap().push(call);
        if failing {
            *fail = None;
            return Err(Error::internal("entitlements provider is down"));
        }
        Ok(())
    }

    /// Tạm dừng lần trả chỗ chung kế tiếp: trả (`reached`, `go`).
    fn pause_next_release(&self) -> (Arc<Notify>, Arc<Notify>) {
        let pair = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *self.pause.lock().unwrap() = Some(pair.clone());
        pair
    }

    fn reserve_key(&self, key: String, reference: &str) -> Result<(), Error> {
        self.record(format!("reserve {key} {reference}"))?;
        let mut held = self.held.lock().unwrap();
        let slot = (key.clone(), reference.to_owned());
        if held.contains_key(&slot) {
            return Ok(());
        }
        let used = held.keys().filter(|(k, _)| *k == key).count();
        if let Some(max) = self.max.get(&key)
            && used >= *max
        {
            return Err(limit_exceeded(&key, used as i64, *max as i64));
        }
        held.insert(slot, false);
        Ok(())
    }

    fn confirm_key(&self, key: String, reference: &str) -> Result<(), Error> {
        self.record(format!("confirm {key} {reference}"))?;
        match self.held.lock().unwrap().get_mut(&(key.clone(), reference.to_owned())) {
            Some(confirmed) => {
                *confirmed = true;
                Ok(())
            }
            None => Err(hold_missing(&key, reference)),
        }
    }

    fn release_key(&self, key: String, reference: &str) -> Result<(), Error> {
        self.record(format!("release {key} {reference}"))?;
        self.held.lock().unwrap().remove(&(key, reference.to_owned()));
        Ok(())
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
        self.reserve_key(limit.key().to_owned(), reference)
    }

    async fn confirm(&self, _: TenantId, limit: &Limit, reference: &str) -> Result<(), Error> {
        self.confirm_key(limit.key().to_owned(), reference)
    }

    async fn release(&self, _: TenantId, limit: &Limit, reference: &str) -> Result<(), Error> {
        let pause = self.pause.lock().unwrap().take();
        if let Some((reached, go)) = pause {
            reached.notify_one();
            go.notified().await;
        }
        self.release_key(limit.key().to_owned(), reference)
    }

    async fn reserve_part(
        &self,
        _: TenantId,
        limit: &Limit,
        part: &str,
        _: i64,
        reference: &str,
    ) -> Result<(), Error> {
        self.reserve_key(limit.part_key(part), reference)
    }

    async fn confirm_part(
        &self,
        _: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.confirm_key(limit.part_key(part), reference)
    }

    async fn release_part(
        &self,
        _: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.release_key(limit.part_key(part), reference)
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// Có mọi quyền về nút, nhưng chỉ ở một nhánh khác (nút không có trong cây): mọi nút của bài test nằm ngoài phạm vi.
fn elsewhere() -> autoxide_kernel::access::Principal {
    use autoxide_kernel::access::{Grant, Principal};
    let branch = OrgId::from_uuid(Uuid::now_v7());
    let grants =
        ["organizations.units.read", "organizations.units.write", "organizations.units.manage"]
            .map(|permission| (permission.to_owned(), Grant::new(branch, Scope::Subtree)));
    Principal::with_grants(Uuid::from_u128(4), grants)
}

/// Gọi tool MCP `name` với tư cách `who`; trả có bị từ chối không (tool bị ẩn vì thiếu permission, hay tool báo lỗi).
pub(super) async fn tool_refused(app: &TestApp, who: &str, name: &str, input: Value) -> bool {
    let client = app.mcp(who).await.unwrap();
    match client.call_tool(tool(name, input)).await {
        Err(_) => true,
        Ok(result) => result.is_error == Some(true),
    }
}

/// App với khách `a` (khách mặc định không có hạn mức) dùng nhà cung cấp `slots`, loại `store` và `kiosk`; trả cả ID
/// nút gốc của khách đó. `admin` có mọi quyền; `writer` chỉ đọc và sửa nút (không quản lý vòng đời); `reader` chỉ đọc;
/// `elsewhere` có mọi quyền về nút nhưng ở nhánh khác.
pub(super) async fn app_with(test: &TestDatabase, slots: &Arc<Slots>) -> (TestApp, String) {
    let provider: Arc<dyn Entitlements> = slots.clone();
    let app = TestApp::builder(test)
        .tenant("a")
        .user_in("a", "admin", 1, &ALL)
        .user_in("a", "writer", 2, &["organizations.units.read", "organizations.units.write"])
        .user_in("a", "reader", 3, &["organizations.units.read"])
        .principal_in("a", "elsewhere", elsewhere())
        .provide::<dyn Entitlements>(provider)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("a").await.unwrap();
    let root = root_of(tenant.id()).as_uuid().to_string();
    for (code, name) in [("store", "Store"), ("kiosk", "Kiosk")] {
        let body = json!({"code": code, "name": name});
        expect(&app, "POST", "/unit-types", "admin", Some(body), StatusCode::CREATED).await;
    }
    (app, root)
}

pub(super) async fn new_unit_of(
    app: &TestApp,
    parent: &str,
    unit_type: &str,
    name: &str,
    status: StatusCode,
) -> Value {
    let body = json!({"parent_id": parent, "unit_type": unit_type, "name": name});
    expect(app, "POST", "/units", "admin", Some(body), status).await
}

async fn new_unit(app: &TestApp, parent: &str, name: &str, status: StatusCode) -> Value {
    new_unit_of(app, parent, "store", name, status).await
}

async fn set_status(app: &TestApp, unit: &str, status: &str) -> (StatusCode, Value) {
    call(app, "POST", &format!("/units/{unit}/status"), "admin", Some(json!({"status": status})))
        .await
}

/// Sổ hạn mức khớp dữ liệu thật: mỗi nút không lưu trữ (trừ gốc) đúng một chỗ chung và một chỗ của đúng loại nó, đều
/// đã xác nhận; không chỗ nào thừa.
pub(super) async fn assert_ledger(app: &TestApp, slots: &Slots) {
    let (_, units) = call(app, "GET", "/units?limit=200", "admin", None).await;
    let mut want: BTreeMap<String, usize> = BTreeMap::new();
    for unit in units["data"].as_array().unwrap() {
        if unit["parent_id"].is_null() || unit["status"] == "archived" {
            continue;
        }
        *want.entry(GENERAL.to_owned()).or_default() += 1;
        let part = format!("{GENERAL}.{}", unit["unit_type"].as_str().unwrap());
        *want.entry(part).or_default() += 1;
    }
    let held = slots.held.lock().unwrap();
    let mut got: BTreeMap<String, usize> = BTreeMap::new();
    for ((key, _), confirmed) in held.iter() {
        assert!(*confirmed, "chỗ giữ chưa xác nhận còn sót: {held:?}");
        *got.entry(key.clone()).or_default() += 1;
    }
    assert_eq!(got, want, "sổ hạn mức lệch dữ liệu: {held:?}\n{units}");
}

#[tokio::test]
async fn han_muc_so_nut_chan_nut_thua_va_tra_cho_khi_luu_tru() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(2, &[]);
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
        assert!(confirmed.iter().any(|reference| reference.contains(&first)), "{confirmed:?}");
        assert!(!confirmed.iter().any(|reference| reference.contains(&third)), "{confirmed:?}");
        assert_ledger(&app, &slots).await;
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ vẫn thấy nút `active` khi nút đã lưu trữ: bỏ lưu trữ phải đọc bản mới nhất, không thì bỏ qua việc
/// giữ chỗ và nút hoạt động trở lại mà không tốn hạn mức.
#[tokio::test]
async fn bo_luu_tru_giu_cho_du_ban_sao_doc_tre() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        test.freeze_reads(app.database()).await.unwrap();
        // Từ đây `read()` còn thấy nút `active`.
        assert_eq!(set_status(&app, &unit, "archived").await.0, StatusCode::OK);
        assert!(slots.confirmed().is_empty());
        assert_eq!(set_status(&app, &unit, "active").await.0, StatusCode::OK);
        let confirmed = slots.confirmed();
        assert_eq!(confirmed.len(), 1, "{confirmed:?}");
        assert!(confirmed[0].starts_with(&format!("organizations.unit:{unit}:")), "{confirmed:?}");
    })
    .await
    .unwrap();
}

/// Nhiều lệnh bỏ lưu trữ cùng một nút cùng lúc: đúng một lệnh thắng, các lệnh còn lại 409; chỗ của bên thắng còn
/// nguyên (bên thua chỉ trả chỗ của chính nó).
#[tokio::test]
async fn bo_luu_tru_dong_thoi_khong_mat_cho() {
    TestDatabase::run(async |test| {
        // Mỗi lệnh đang chạy giữ một chỗ của riêng nó: đủ chỗ cho cả sáu, để lệnh thua báo đúng lý do.
        let slots = Slots::new(10, &[]);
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
        assert_eq!(slots.confirmed().len(), 1);
        assert_ledger(&app, &slots).await;
    })
    .await
    .unwrap();
}

/// Lưu trữ đã ghi nhưng chưa kịp trả chỗ thì một lệnh bỏ lưu trữ chen vào và ghi xong: chỗ lệnh lưu trữ trả (chỗ của
/// lần tính cũ) không được là chỗ của lần bỏ lưu trữ. Dùng chung một mã cho mọi lần thì lệnh bỏ lưu trữ "giữ" lại chỗ
/// cũ (chưa trả, nên không giữ gì thêm), rồi lệnh lưu trữ trả nó: nút hoạt động mà không tốn hạn mức.
#[tokio::test]
async fn luu_tru_va_bo_luu_tru_xen_ke_khong_mat_cho() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        let (reached, go) = slots.pause_next_release();
        let archive = set_status(&app, &unit, "archived");
        let revive = async {
            // Lệnh lưu trữ đã commit, đang dừng trước khi trả chỗ.
            reached.notified().await;
            let answer = set_status(&app, &unit, "active").await;
            go.notify_one();
            answer
        };
        let (archived, revived) = tokio::join!(archive, revive);
        assert_eq!(archived.0, StatusCode::OK, "{archived:?}");
        assert_eq!(revived.0, StatusCode::OK, "{revived:?}");
        let (_, now) = call(&app, "GET", &format!("/units/{unit}"), "admin", None).await;
        assert_eq!(now["data"]["status"], "active");
        assert_ledger(&app, &slots).await;
    })
    .await
    .unwrap();
}

/// Lưu trữ / bỏ lưu trữ dồn dập trên vài nút cùng lúc: thứ tự nào thì sổ hạn mức cũng khớp dữ liệu.
#[tokio::test]
async fn doi_trang_thai_dong_thoi_so_khop_du_lieu() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(10, &[]);
        let (app, root) = app_with(test, &slots).await;
        let a = id(&new_unit(&app, &root, "A", StatusCode::CREATED).await);
        let b = id(&new_unit(&app, &root, "B", StatusCode::CREATED).await);
        for _ in 0..3 {
            let (x1, x2, x3, x4, x5, x6) = tokio::join!(
                set_status(&app, &a, "archived"),
                set_status(&app, &a, "active"),
                set_status(&app, &b, "active"),
                set_status(&app, &b, "archived"),
                set_status(&app, &a, "active"),
                set_status(&app, &b, "archived"),
            );
            for (status, body) in [x1, x2, x3, x4, x5, x6] {
                assert!(
                    status == StatusCode::OK
                        || (status == StatusCode::CONFLICT
                            && (body["code"] == "organizations.invalid_transition"
                                || body["code"] == "organizations.unit_changed")),
                    "{status} {body}"
                );
            }
            assert_ledger(&app, &slots).await;
        }
    })
    .await
    .unwrap();
}

/// Hết hạn mức mà nút đang lưu trữ bị đổi sang đích không hợp lệ: báo `invalid_transition`, không phải
/// `limit_exceeded`, và không để lại chỗ giữ.
#[tokio::test]
async fn dich_khong_hop_le_tu_nut_luu_tru_khong_cham_han_muc() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(2, &[]);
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

/// Người không có `organizations.units.manage` bỏ lưu trữ một nút (REST và MCP): bị từ chối, và không có lời gọi hạn
/// mức nào về nút đó (không giữ, không xác nhận, không trả).
#[tokio::test]
async fn khong_co_quyen_doi_trang_thai_khong_cham_han_muc() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        assert_eq!(set_status(&app, &unit, "archived").await.0, StatusCode::OK);
        let before = slots.calls_about(&unit);
        let body = json!({"status": "active"});
        let uri = format!("/units/{unit}/status");
        for (who, refused, code) in [
            ("writer", StatusCode::FORBIDDEN, "permission_denied"),
            ("reader", StatusCode::FORBIDDEN, "permission_denied"),
            // Có permission nhưng ngoài phạm vi: service từ chối (như không có nút) trước khi giữ chỗ.
            ("elsewhere", StatusCode::NOT_FOUND, "organizations.unit_not_found"),
        ] {
            let (status, answer) = call(&app, "POST", &uri, who, Some(body.clone())).await;
            assert_eq!((status, answer["code"].as_str()), (refused, Some(code)), "{who}: {answer}");
            let input = json!({"id": unit, "status": "active"});
            assert!(
                tool_refused(&app, who, "organizations.change_unit_status", input).await,
                "{who}"
            );
        }
        assert_eq!(slots.calls_about(&unit), before, "{:?}", slots.calls.lock().unwrap());
        let (_, now) = call(&app, "GET", &format!("/units/{unit}"), "admin", None).await;
        assert_eq!(now["data"]["status"], "archived");
    })
    .await
    .unwrap();
}

/// Nhà cung cấp hạn mức hỏng ở lời gọi chỗ CHUNG: lời gọi chỗ THEO LOẠI đi sau vẫn chạy (không bị bỏ vì dừng ở lỗi
/// đầu), lệnh đã ghi vẫn trả thành công. Chỗ chung lệch do job đối soát sửa.
#[tokio::test]
async fn loi_cho_chung_khong_bo_cho_theo_loai() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(10, &[("kiosk", 1)]);
        let (app, root) = app_with(test, &slots).await;
        let store = format!("{GENERAL}.store");
        // Tạo: xác nhận chỗ chung lỗi → chỗ loại vẫn được xác nhận.
        slots.fail_next(&format!("confirm {GENERAL} "));
        let unit = id(&new_unit(&app, &root, "One", StatusCode::CREATED).await);
        let confirmed_part =
            slots.held.lock().unwrap().iter().any(|((key, reference), confirmed)| {
                *key == store && reference.contains(&unit) && *confirmed
            });
        assert!(confirmed_part, "{:?}", slots.held.lock().unwrap());
        // Lưu trữ: trả chỗ chung lỗi → chỗ loại vẫn được trả.
        slots.fail_next(&format!("release {GENERAL} "));
        assert_eq!(set_status(&app, &unit, "archived").await.0, StatusCode::OK);
        assert!(slots.references(&store).is_empty(), "{:?}", slots.held.lock().unwrap());
        assert_eq!(slots.references(GENERAL).len(), 1, "chỗ chung lệch, chờ đối soát");
        // Hết chỗ loại `kiosk` mà trả lại chỗ chung cũng lỗi: người gọi vẫn nhận `limit_exceeded`.
        new_unit_of(&app, &root, "kiosk", "Two", StatusCode::CREATED).await;
        slots.fail_next(&format!("release {GENERAL} "));
        let refused = new_unit_of(&app, &root, "kiosk", "Three", StatusCode::FORBIDDEN).await;
        assert_eq!(refused["code"], "limit_exceeded", "{refused}");
    })
    .await
    .unwrap();
}

/// Người không được tạo nút ở đó (hay nêu loại không có) bị từ chối vì đúng lý do ấy, không đụng hạn mức — kể cả khi khách
/// đã hết chỗ.
#[tokio::test]
async fn tao_nut_bi_tu_choi_khong_cham_han_muc() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(1, &[]);
        let (app, root) = app_with(test, &slots).await;
        new_unit(&app, &root, "One", StatusCode::CREATED).await;
        let calls = slots.calls.lock().unwrap().len();
        for (who, unit_type, status, code) in [
            ("elsewhere", "store", StatusCode::FORBIDDEN, "org_out_of_scope"),
            ("reader", "store", StatusCode::FORBIDDEN, "permission_denied"),
            ("admin", "depot", StatusCode::NOT_FOUND, "organizations.unit_type_not_found"),
            ("admin", "tenant", StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
        ] {
            let body = json!({"parent_id": root, "unit_type": unit_type, "name": "Two"});
            let (got, body) = call(&app, "POST", "/units", who, Some(body)).await;
            assert_eq!((got, body["code"].as_str()), (status, Some(code)), "{who}: {body}");
        }
        assert_eq!(slots.calls.lock().unwrap().len(), calls);
    })
    .await
    .unwrap();
}

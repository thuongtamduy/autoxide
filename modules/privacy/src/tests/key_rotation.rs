//! Xoay khoá gốc: chủ thể đăng ký trước khi xoay (mã băm theo khoá cũ) vẫn tra ra khi khoá cũ còn ở
//! `AUTOXIDE_SECRET_KEY_PREVIOUS`; lần đăng ký / tra lại (`resolve`) ghi lại mã băm theo khoá mới — gỡ khoá cũ sau đó
//! không mất chủ thể. Lần tra chỉ đọc không ghi gì. Chạy trên database gate đang chọn (SQLite và Postgres).

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::privacy::{
    ConsentChannel, Subject as ApiSubject, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::{ALL, rest};
use crate::entity::Subject;
use crate::subjects::{EMAIL, Identifier, LOOKUP_KEY, hash_with, renew_hash};

const OLD: &str = "old-root-key-for-the-rotation-test-0123456789";
const NEW: &str = "new-root-key-for-the-rotation-test-0123456789";

/// Mã băm của email `value` theo khoá gốc `master`.
async fn hash_under(app: &TestApp, tenant: &TenantContext, master: &str, value: &str) -> String {
    let key = SecretKey::new(app.database().clone(), Some(master.as_bytes().to_vec()))
        .derive_for(tenant.id(), LOOKUP_KEY)
        .await
        .unwrap();
    hash_with(&key, &Identifier::parse(EMAIL, value).unwrap())
}

/// Ghi thẳng một chủ thể email có mã băm `hash`, giờ `at`; trả ID chủ thể.
async fn insert(tenant: &TenantContext, hash: String, at: Timestamp) -> Uuid {
    let subject_id = Uuid::now_v7();
    let tx = tenant.db().begin_write().await.unwrap();
    tx.insert(Subject {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        subject_id,
        kind: EMAIL.to_owned(),
        lookup_hash: hash,
        contact_id: None,
        birth_date: None,
        representative_basis: None,
        erased_at: None,
        created_at: at,
        updated_at: at,
    })
    .exec()
    .await
    .unwrap();
    tx.commit().await.unwrap();
    subject_id
}

async fn row(tenant: &TenantContext, subject_id: Uuid) -> Subject {
    tenant
        .db()
        .read_latest()
        .find::<Subject>()
        .filter(Subject::SUBJECT_ID.eq(subject_id))
        .one()
        .await
        .unwrap()
        .unwrap()
}

async fn resolve(app: &TestApp, value: &str) -> String {
    let body = json!({"kind": "email", "value": value});
    let (status, found) = rest(app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    found["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn chu_the_ghi_bang_khoa_cu_duoc_bam_lai_khi_tra_lai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", NEW)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)
            .user("dpo", 0xd90, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let at = Timestamp::now() - autoxide_kernel::time::Duration::from_hours(24);
        let old = hash_under(&app, &tenant, OLD, "guest@example.com").await;
        let new = hash_under(&app, &tenant, NEW, "guest@example.com").await;
        assert_ne!(old, new);
        let guest = insert(&tenant, old.clone(), at).await;

        // Tra chỉ đọc (module khác hỏi đồng ý): tìm ra bằng khoá cũ, không ghi gì.
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let subject = ApiSubject::Email("guest@example.com".to_owned());
        assert!(
            !consents
                .has_subject_consent(&tenant, &subject, "newsletter")
                .await
                .is_ok_and(|yes| yes)
        );
        assert_eq!(row(&tenant, guest).await.lookup_hash, old);

        // Hai lần đăng ký / tra lại cùng lúc: cùng chủ thể (không chủ thể mới), mã băm ghi lại theo khoá mới một lần,
        // `updated_at` không đổi.
        let (a, b) =
            tokio::join!(resolve(&app, "Guest@Example.com"), resolve(&app, "guest@example.com"));
        assert_eq!(
            (a.as_str(), b.as_str()),
            (guest.to_string().as_str(), guest.to_string().as_str())
        );
        let renewed = row(&tenant, guest).await;
        assert_eq!(renewed.lookup_hash, new, "the hash now follows the current key");
        assert_eq!(renewed.updated_at, at);
        let count = tenant.db().read_latest().find::<Subject>().count().await.unwrap();
        assert_eq!(count, 1);

        // Xoay khoá mà quên đặt khoá cũ: cùng người có hai dòng. Dòng theo khoá hiện tại thắng, dòng cũ giữ nguyên.
        let stale =
            insert(&tenant, hash_under(&app, &tenant, OLD, "twin@example.com").await, at).await;
        let current =
            insert(&tenant, hash_under(&app, &tenant, NEW, "twin@example.com").await, at).await;
        assert_eq!(resolve(&app, "twin@example.com").await, current.to_string());
        let twin = hash_under(&app, &tenant, OLD, "twin@example.com").await;
        assert_eq!(row(&tenant, stale).await.lookup_hash, twin);
    })
    .await
    .unwrap();
}

/// Băm lại có điều kiện (`renew_hash`): dòng đã đổi mã băm (bên khác vừa băm lại, hay chủ thể vừa bị xoá thành
/// `erased:…`) thì không chạm — chủ thể đã xoá không sống lại, lần băm lại trễ không ghi đè lần mới hơn.
#[tokio::test]
async fn bam_lai_khong_ghi_de_dong_da_doi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", NEW)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)
            .user("dpo", 0xd90, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let at = Timestamp::now();
        let old = hash_under(&app, &tenant, OLD, "late@example.com").await;
        let new = hash_under(&app, &tenant, NEW, "late@example.com").await;
        let late = insert(&tenant, old, at).await;
        let stale = row(&tenant, late).await;

        assert_eq!(renew_hash(&tenant, &stale, &new).await.unwrap(), 1);
        // Lần thứ hai với bản đọc cũ: dòng đã mang mã mới, không đổi gì.
        assert_eq!(renew_hash(&tenant, &stale, &new).await.unwrap(), 0);
        assert_eq!(row(&tenant, late).await.lookup_hash, new);

        // Chủ thể bị xoá sau lần đọc: không ghi mã băm tra được lên dòng đã xoá.
        let erased = format!("erased:{}", stale.id.simple());
        let tx = tenant.db().begin_write().await.unwrap();
        tx.update::<Subject>()
            .set(Subject::LOOKUP_HASH, erased.clone())
            .filter(Subject::ID.eq(stale.id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let fresh = Subject { lookup_hash: new.clone(), ..stale };
        assert_eq!(renew_hash(&tenant, &fresh, "another").await.unwrap(), 0);
        assert_eq!(row(&tenant, late).await.lookup_hash, erased);
    })
    .await
    .unwrap();
}

/// Chủ thể không tài khoản ghi bằng khoá cũ chỉ quay lại bằng cách xin link qua email: job gửi link băm lại mã theo khoá
/// hiện tại (mã theo khoá mới là thứ còn tra được sau khi gỡ khoá cũ), `updated_at` không đổi.
#[tokio::test]
async fn xin_link_bam_lai_chu_the_khoa_cu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", NEW)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)
            .user("dpo", 0xd90, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let at = Timestamp::now() - autoxide_kernel::time::Duration::from_hours(24);
        let old = hash_under(&app, &tenant, OLD, "walker@example.com").await;
        let new = hash_under(&app, &tenant, NEW, "walker@example.com").await;
        let walker = insert(&tenant, old, at).await;

        let answer = app
            .request(Method::POST, "/api/v1/privacy/subject-requests/links")
            .json(json!({"email": "Walker@Example.com"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        while app.run_jobs().await.unwrap() > 0 {}

        let renewed = row(&tenant, walker).await;
        assert_eq!(renewed.lookup_hash, new, "the hash now follows the current key");
        assert_eq!(renewed.updated_at, at);
    })
    .await
    .unwrap();
}

/// Địa chỉ luật email chung của kernel nay từ chối (chữ Kirin trông như Latin: `КОТ`) mà sổ còn một chủ thể cũ lưu theo
/// luật lỏng trước đây: không đăng ký mới, không tra theo email được nữa (chủ thể cũ vẫn ở theo ID cho nhân sự); xin link
/// với địa chỉ đó bị từ chối chỉ theo chuỗi gõ vào — y hệt địa chỉ cùng dạng không có trong sổ, không lộ ai có hồ sơ.
#[tokio::test]
async fn dia_chi_nay_bi_tu_choi_nhu_nhau_du_co_trong_so() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("dpo", 0xd90, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let key =
            app.api::<SecretKey>().unwrap().derive_for(tenant.id(), LOOKUP_KEY).await.unwrap();
        // Chủ thể cũ: mã băm của dạng chuẩn hoá theo luật lỏng trước đây.
        let old = hash_with(
            &key,
            &Identifier::text(EMAIL, "\u{43a}\u{43e}\u{442}@example.com".to_owned()),
        );
        insert(&tenant, old, Timestamp::now()).await;

        let ask = async |email: &str| {
            let answer = app
                .request(Method::POST, "/api/v1/privacy/subject-requests/links")
                .json(json!({ "email": email }))
                .send()
                .await
                .unwrap();
            let body = answer.json();
            let codes: Vec<String> = body["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| format!("{}:{}", error["field"], error["code"]))
                .collect();
            (answer.status_code(), body["code"].clone(), codes)
        };
        let known = ask("\u{41a}\u{41e}\u{422}@example.com").await;
        let unknown = ask("\u{41a}\u{410}\u{422}@example.com").await;
        assert_eq!(known.0, StatusCode::UNPROCESSABLE_ENTITY, "{known:?}");
        assert_eq!(known, unknown);
        assert_eq!(known.2, ["\"email\":\"email_confusable\""]);

        // Nhân sự không đăng ký / tra được theo địa chỉ đó nữa: lỗi kiểm nói rõ phải sửa gì.
        let body = json!({"kind": "email", "value": "\u{41a}\u{41e}\u{422}@example.com"});
        let (status, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{found}");
        assert_eq!(found["errors"][0]["code"], "email_confusable", "{found}");
        let count = tenant.db().read_latest().find::<Subject>().count().await.unwrap();
        assert_eq!(count, 1, "no new subject");
    })
    .await
    .unwrap();
}

/// Người có hai dòng chủ thể (xoay khoá mà quên đặt khoá cũ, sau đặt lại): nêu email khớp được dòng theo khoá cũ, bản xuất
/// gom cả hai dòng, xoá một lần là hết — không dòng nào, đồng ý nào của họ được tra ra lại.
#[tokio::test]
async fn xuat_xoa_du_hai_dong_cua_cung_mot_nguoi() {
    TestDatabase::run(async |test| {
        let forms = std::sync::Arc::new(super::subject_data::Store::default());
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", NEW)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)
            .user("dpo", super::DPO, &ALL)
            .module(crate::module())
            .module(super::subject_data::Holder("forms", forms.clone()))
            .build()
            .await
            .unwrap();
        super::purpose(&app, "newsletter").await;
        let tenant = app.default_tenant();
        let person = ApiSubject::Email("twin@example.com".to_owned());
        forms.add(&tenant, person.clone(), "quote request");
        let at = Timestamp::now();
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        // Dòng mới có đồng ý trước; dòng theo khoá cũ xuất hiện sau, và là dòng nhân sự gọi tên.
        let answer = SubjectConsent::grant("newsletter", 1, ConsentChannel::Web);
        assert!(consents.record_subject_consent(&tenant, &person, answer).await.unwrap());
        let stale =
            insert(&tenant, hash_under(&app, &tenant, OLD, "twin@example.com").await, at).await;
        let current = resolve(&app, "twin@example.com").await;
        assert_ne!(current, stale.to_string());

        let body = json!({"value": "twin@example.com"});
        let uri = |action: &str| format!("/subjects/{stale}/{action}");
        let (status, exported) =
            rest(&app, "POST", &uri("export"), "dpo", Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{exported}");
        assert_eq!(exported["data"]["consents"].as_array().unwrap().len(), 1, "{exported}");
        assert_eq!(exported["data"]["modules"]["forms"], json!(["quote request"]));
        let (status, _) = rest(&app, "POST", &uri("erase"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(forms.texts().is_empty());
        for id in [stale, current.parse().unwrap()] {
            assert!(row(&tenant, id).await.erased_at.is_some());
        }
        assert!(!consents.has_subject_consent(&tenant, &person, "newsletter").await.unwrap());
    })
    .await
    .unwrap();
}

/// Mã băm theo khoá không còn giữ (khoá cũ đã gỡ, hay chủ thể chuyển sang từ khách đã gộp): không kiểm được giá trị nên
/// chỉ bỏ qua module được; đăng ký lại giá trị đó rồi xoá thì tới được các module.
#[tokio::test]
async fn chu_the_khong_con_kiem_duoc_van_xoa_het_duoc() {
    TestDatabase::run(async |test| {
        let forms = std::sync::Arc::new(super::subject_data::Store::default());
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", NEW)
            .user("dpo", super::DPO, &ALL)
            .module(crate::module())
            .module(super::subject_data::Holder("forms", forms.clone()))
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        forms.add(&tenant, ApiSubject::Email("lost@example.com".to_owned()), "quote request");
        let hash = hash_under(&app, &tenant, OLD, "lost@example.com").await;
        let lost = insert(&tenant, hash, Timestamp::now()).await;
        let value = json!({"value": "lost@example.com"});
        let uri = format!("/subjects/{lost}/erase");
        let (_, problem) = rest(&app, "POST", &uri, "dpo", Some(value.clone())).await;
        assert_eq!(problem["errors"][0]["code"], "mismatch", "{problem}");
        assert_eq!(super::erase_subject(&app, "dpo", lost).await.0, StatusCode::NO_CONTENT);
        assert_eq!(forms.texts().len(), 1);

        let again = resolve(&app, "lost@example.com").await;
        let uri = format!("/subjects/{again}/erase");
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(value)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(forms.texts().is_empty());
    })
    .await
    .unwrap();
}

/// Cùng một bản ghi người có hai dòng (một dòng chuyển sang từ khách đã gộp, băm theo khoá khác): xoá từ dòng nào cũng hết
/// cả hai, kể cả khi bỏ qua module.
#[tokio::test]
async fn ban_ghi_nguoi_hai_dong_xoa_ca_hai() {
    TestDatabase::run(async |test| {
        let app = super::app(test).await;
        let tenant = app.default_tenant();
        for (record, body) in [(1u128, json!({})), (2, json!({"skip_modules": true}))] {
            let contact = Uuid::from_u128(record);
            let moved = insert(&tenant, format!("moved-{record}"), Timestamp::now()).await;
            let tx = tenant.db().begin_write().await.unwrap();
            tx.update::<Subject>()
                .set(Subject::KIND, crate::subjects::CONTACT.to_owned())
                .set(Subject::CONTACT_ID, Some(contact))
                .filter(Subject::SUBJECT_ID.eq(moved))
                .exec()
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let found = json!({"kind": "contact", "value": contact.to_string()});
            let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(found)).await;
            let current: Uuid = found["data"]["id"].as_str().unwrap().parse().unwrap();
            assert_ne!(current, moved);
            let uri = format!("/subjects/{current}/erase");
            assert_eq!(rest(&app, "POST", &uri, "dpo", Some(body)).await.0, StatusCode::NO_CONTENT);
            for id in [current, moved] {
                assert!(row(&tenant, id).await.erased_at.is_some(), "{record}");
            }
        }
    })
    .await
    .unwrap();
}

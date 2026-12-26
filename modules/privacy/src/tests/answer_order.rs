//! Đồng ý và yêu cầu dừng xử lý của một người xếp theo thứ tự database ghi, không theo đồng hồ của máy ghi: lời ghi sau thắng, dù
//! hai máy lệch giờ theo chiều nào. Chạy trên SQLite và Postgres.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::{
    ConsentChannel, Guardian, GuardianRelation, Subject, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::subject_requests::service;
use super::*;
use crate::api::{Consents, Subjects};
use crate::consent::{ConsentInput, Party, Recorder, answer_key};
use crate::entity::Request;

const AHEAD: Duration = Duration::from_secs(120);

async fn answer(app: &TestApp, who: &str, purpose: &str, granted: bool) -> Value {
    let uri = format!("/me/consents/{purpose}");
    let body = json!({"granted": granted, "notice_version": 1});
    let (status, body) = rest(app, "PUT", &uri, who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].clone()
}

async fn ask(app: &TestApp, who: &str, body: Value) -> String {
    let (status, body) = rest(app, "POST", "/me/requests", who, Some(body)).await;
    assert!(status.is_success(), "{body}");
    body["data"]["id"].as_str().unwrap().to_owned()
}

/// Trạng thái của `who` với mục đích duy nhất họ đã trả lời.
async fn state(app: &TestApp, who: &str) -> Value {
    let (_, states) = rest(app, "GET", "/me/consents", who, None).await;
    states["data"][0].clone()
}

/// Đồng ý ghi ở máy nhanh giờ, phản đối (nêu mục đích hay không) ghi ngay sau đó ở máy đúng giờ: phản đối có hiệu lực ngay và về sau.
/// Đồng ý lại sau đó thì gỡ được, dù máy ghi nó chậm giờ hơn.
#[tokio::test]
async fn loi_ghi_sau_thang_du_hai_may_lech_gio() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        for (who, body) in [
            ("ada", json!({"kind": "object", "purpose_id": purpose})),
            ("bob", json!({"kind": "restrict"})),
        ] {
            test.clock().advance(AHEAD);
            assert_eq!(answer(&app, who, &purpose, true).await["effective"], true);
            test.clock().advance(-AHEAD);
            ask(&app, who, body).await;
            assert_eq!(state(&app, who).await["effective"], false, "{who}");
            test.clock().advance(Duration::from_days(2));
            assert_eq!(state(&app, who).await["effective"], false, "{who}: hai ngày sau");
            test.clock().advance(-Duration::from_days(2));

            test.clock().advance(-AHEAD);
            assert_eq!(answer(&app, who, &purpose, true).await["effective"], true, "{who}");
            assert_eq!(state(&app, who).await["effective"], true, "{who}: đồng ý lại");
            test.clock().advance(AHEAD);
        }
    })
    .await
    .unwrap();
}

/// Yêu cầu rút không nêu mục đích, đóng `completed`: rút lần đồng ý ghi trước nó ở máy nhanh giờ, giữ lần ghi sau nó ở máy chậm giờ.
#[tokio::test]
async fn dong_yeu_cau_rut_theo_thu_tu_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let close = async |id: &str| {
            let body = json!({"outcome": "completed", "resolution": "Done."});
            let uri = format!("/requests/{id}/close");
            let (status, body) = rest(&app, "POST", &uri, "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        };
        test.clock().advance(AHEAD);
        answer(&app, "ada", &purpose, true).await;
        test.clock().advance(-AHEAD);
        let request = ask(&app, "ada", json!({"kind": "withdraw_consent"})).await;
        close(&request).await;
        assert_eq!(state(&app, "ada").await["granted"], false, "đồng ý có trước yêu cầu");

        let request = ask(&app, "bob", json!({"kind": "withdraw_consent"})).await;
        test.clock().advance(-AHEAD);
        answer(&app, "bob", &purpose, true).await;
        test.clock().advance(AHEAD);
        close(&request).await;
        assert_eq!(state(&app, "bob").await["granted"], true, "đồng ý có sau yêu cầu");
    })
    .await
    .unwrap();
}

/// Đồng ý và phản đối ghi CÙNG LÚC, máy ghi đồng ý nhanh giờ suốt cuộc đua: hai bên xếp hàng. Ai trước cũng vậy, một lời phản đối ghi
/// sau khi cả hai xong luôn có hiệu lực, và một lần đồng ý ghi sau nữa luôn gỡ được.
#[tokio::test]
async fn dong_y_va_phan_doi_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let effective = async |purpose: &str| {
            let (_, states) = rest(&app, "GET", "/me/consents", "ada", None).await;
            let states = states["data"].as_array().unwrap().iter();
            let mut of = states.filter(|state| state["purpose_id"] == purpose);
            of.next().unwrap()["effective"].as_bool().unwrap()
        };
        test.clock().advance(AHEAD);
        for round in 0..10u64 {
            let purpose = purpose(&app, &format!("offers.{round}")).await;
            let purpose = purpose["id"].as_str().unwrap().to_owned();
            let object = || json!({"kind": "object", "purpose_id": purpose});
            tokio::join!(
                async {
                    tokio::time::sleep(std::time::Duration::from_millis(round % 3 * 2)).await;
                    answer(&app, "ada", &purpose, true).await
                },
                ask(&app, "ada", object()),
            );
            ask(&app, "ada", object()).await;
            assert!(!effective(&purpose).await, "{round}: phản đối sau cùng");
            answer(&app, "ada", &purpose, true).await;
            assert!(effective(&purpose).await, "{round}: đồng ý sau cùng");
        }
    })
    .await
    .unwrap();
}

/// Phản đối rồi đồng ý lại ngay, sát nhau trong cùng mili giây hay không, nhiều lần liền: luôn theo lời ghi sau.
#[tokio::test]
async fn doi_y_lien_tuc_luon_theo_loi_sau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        for round in 0..8 {
            answer(&app, "ada", &purpose, true).await;
            assert_eq!(state(&app, "ada").await["effective"], true, "{round}");
            ask(&app, "ada", json!({"kind": "object"})).await;
            assert_eq!(state(&app, "ada").await["effective"], false, "{round}");
        }
    })
    .await
    .unwrap();
}

fn yes(purpose: &str) -> ConsentInput {
    ConsentInput {
        purpose_id: purpose.parse().unwrap(),
        granted: true,
        notice_version: 1,
        channel: "web".to_owned(),
        evidence: None,
        party: Party::Subject,
    }
}

/// `has_consent` và `is_restricted` cùng trả lời theo `effective`.
async fn check(app: &TestApp, user: Uuid, key: &str, effective: bool, case: &str) {
    let (tenant, consents) = (app.default_tenant(), app.api::<dyn Consents>().unwrap());
    assert_eq!(consents.has_consent(&tenant, user, key).await.unwrap(), effective, "{case}");
    let restricted = consents.is_restricted(&tenant, user, key).await.unwrap();
    assert_eq!(restricted, !effective, "{case}");
}

/// Phản đối tới lúc một lần đồng ý (máy nhanh giờ) đã ghi mà chưa commit: phải chờ, rồi thắng.
#[tokio::test]
async fn phan_doi_cho_lan_dong_y_dang_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        test.clock().advance(AHEAD);
        let transaction = tenant.db().begin_write().await.unwrap();
        let by = Recorder::Module;
        service(&app).append(&transaction, &tenant, by, ada, yes(&purpose)).await.unwrap();
        tokio::join!(ask(&app, "ada", json!({"kind": "object"})), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            transaction.commit().await.unwrap();
        });
        check(&app, ada, "offers", false, "phản đối commit sau").await;
    })
    .await
    .unwrap();
}

/// Đồng ý tới lúc một phản đối (máy nhanh giờ) đã ghi mà chưa commit: phải chờ, rồi gỡ được nó.
#[tokio::test]
async fn dong_y_cho_phan_doi_dang_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        ask(&app, "ada", json!({"kind": "object"})).await;
        let read = tenant.db().read_latest();
        let mut request = read.find::<Request>().all().await.unwrap().remove(0);
        let later = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap() + 300;
        request.id = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, later, 0));
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.lock_key(&answer_key(ada)).await.unwrap();
        transaction.insert(request).exec().await.unwrap();
        tokio::join!(answer(&app, "ada", &purpose, true), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            transaction.commit().await.unwrap();
        });
        check(&app, ada, "offers", true, "đồng ý commit sau").await;
    })
    .await
    .unwrap();
}

/// Đóng yêu cầu rút không nêu mục đích trong lúc người đó đang đồng ý lại: lần đồng ý ghi sau yêu cầu được giữ.
#[tokio::test]
async fn dong_yeu_cau_rut_cho_lan_dong_y_dang_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        answer(&app, "ada", &purpose, true).await;
        let request = ask(&app, "ada", json!({"kind": "withdraw_consent"})).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let by = Recorder::Module;
        service(&app).append(&transaction, &tenant, by, ada, yes(&purpose)).await.unwrap();
        let close = json!({"outcome": "completed", "resolution": "Done."});
        let uri = format!("/requests/{request}/close");
        let ((status, body), ()) =
            tokio::join!(rest(&app, "POST", &uri, "dpo", Some(close)), async {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                transaction.commit().await.unwrap();
            });
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(state(&app, "ada").await["granted"], true);
    })
    .await
    .unwrap();
}

/// Trẻ cần cả hai bên, hai máy lệch ngược nhau: phản đối chỉ được gỡ khi cả hai đã đồng ý sau nó.
#[tokio::test]
async fn hai_ben_o_hai_may_lech_nguoc_nhau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        purpose(&app, "offers").await;
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let year = crate::rules::vietnam_date(Timestamp::now()).year() - 10;
        let birth = Date::new(year, 1, 1).unwrap();
        let registry = app.api::<dyn Subjects>().unwrap();
        registry.record_birth_date(&tenant, &Subject::User(ada), birth).await.unwrap();
        let subjects = app.api::<dyn SubjectConsents>().unwrap();
        let say = async |guardian: bool, skew: Duration| {
            test.clock().advance(skew);
            let body = SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form");
            let body = if guardian {
                body.guardian(Guardian::new(GuardianRelation::Parent, "Mother"))
            } else {
                body
            };
            subjects.record_subject_consent(&tenant, &Subject::User(ada), body).await.unwrap();
            test.clock().advance(-skew);
        };
        for (first, second) in [(AHEAD, -AHEAD), (-AHEAD, AHEAD), (AHEAD, AHEAD)] {
            for guardian in [true, false] {
                let case = format!("{first:?} {second:?} {guardian}");
                ask(&app, "ada", json!({"kind": "object"})).await;
                check(&app, ada, "offers", false, &case).await;
                say(guardian, first).await;
                check(&app, ada, "offers", false, &case).await;
                say(!guardian, second).await;
                check(&app, ada, "offers", true, &case).await;
            }
        }
    })
    .await
    .unwrap();
}

/// Mốc của lần đồng ý được dời về sau để giữ thứ tự: tài khoản bị khoá ngay sau đó thì nó vẫn bị vô hiệu; lần đồng ý sau lúc khoá thì giữ.
#[tokio::test]
async fn khoa_tai_khoan_vo_hieu_ca_lan_dong_y_co_moc_da_doi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let early = purpose(&app, "early").await["id"].as_str().unwrap().to_owned();
        let offers = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        test.clock().advance(AHEAD);
        answer(&app, "ada", &early, true).await;
        test.clock().advance(-AHEAD);
        // Không nêu mục đích: mốc theo lần đồng ý ở máy nhanh giờ, và kéo theo mốc của lần đồng ý kế.
        ask(&app, "ada", json!({"kind": "object"})).await;
        answer(&app, "ada", &offers, true).await;
        lock_out(&app, &tenant, ada).await;
        check(&app, ada, "offers", false, "đồng ý trước lúc khoá").await;
        answer(&app, "ada", &offers, true).await;
        check(&app, ada, "offers", true, "đồng ý sau lúc khoá").await;
        // Máy khoá chậm giờ hay nhanh giờ hơn máy ghi đồng ý: chỉ thứ tự ghi được tính.
        for (agreed, locked) in [(AHEAD, -AHEAD), (-AHEAD, AHEAD)] {
            test.clock().advance(agreed);
            answer(&app, "ada", &offers, true).await;
            test.clock().advance(-agreed);
            test.clock().advance(locked);
            lock_out(&app, &tenant, ada).await;
            test.clock().advance(-locked);
            check(&app, ada, "offers", false, &format!("{agreed:?} {locked:?}")).await;
            test.clock().advance(-locked);
            answer(&app, "ada", &offers, true).await;
            test.clock().advance(locked);
            check(&app, ada, "offers", true, &format!("{agreed:?} {locked:?}, lại")).await;
        }
    })
    .await
    .unwrap();
}

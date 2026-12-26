//! Đóng yêu cầu rút đồng ý: rút lời đồng ý có từ trước yêu cầu, giữ lời đưa ra sau nó; mỗi bên (chính người đó, cha mẹ / người giám hộ)
//! xét riêng. Trước / sau là thứ tự database ghi, không phải giờ của máy ghi. Chạy trên SQLite và Postgres.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::{
    ConsentChannel, Guardian, GuardianRelation, Subject, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use serde_json::json;

use super::*;
use crate::api::{Consents, Subjects};
use crate::entity::{Consent, ConsentState};

const AHEAD: Duration = Duration::from_secs(120);
/// Lệch giờ của máy ghi ở bước trước và bước sau yêu cầu.
const SKEWS: [(Duration, Duration); 3] =
    [(Duration::ZERO, Duration::ZERO), (AHEAD, AHEAD), (AHEAD, Duration::ZERO)];

fn ada() -> Uuid {
    Uuid::from_u128(ADA)
}

async fn agree(app: &TestApp, purpose: &str) {
    let body = json!({"granted": true, "notice_version": 1});
    let uri = format!("/me/consents/{purpose}");
    let (status, body) = rest(app, "PUT", &uri, "ada", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Ada xin rút: mục đích `purpose`, hay mọi mục đích.
async fn ask(app: &TestApp, purpose: Option<&str>) -> String {
    let body = json!({"kind": "withdraw_consent", "purpose_id": purpose});
    let (status, body) = rest(app, "POST", "/me/requests", "ada", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["data"]["id"].as_str().unwrap().to_owned()
}

async fn close(app: &TestApp, id: &str) {
    let body = json!({"outcome": "completed", "resolution": "Done."});
    let (status, body) =
        rest(app, "POST", &format!("/requests/{id}/close"), "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn state(app: &TestApp, purpose: &str) -> ConsentState {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let id: Uuid = purpose.parse().unwrap();
    let find = read.find::<ConsentState>().filter(ConsentState::PURPOSE_ID.eq(id));
    find.one().await.unwrap().unwrap()
}

/// Sổ của một mục đích, theo thứ tự ghi: bên trả lời và câu trả lời.
async fn ledger(app: &TestApp, purpose: &str) -> Vec<(String, bool)> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let id: Uuid = purpose.parse().unwrap();
    let find = read.find::<Consent>().filter(Consent::PURPOSE_ID.eq(id));
    // ID theo giờ của máy ghi: máy lệch giờ thì thứ tự ID không phải thứ tự ghi, nên các test lệch giờ chỉ đếm.
    let rows = find.order_asc(Consent::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.party, row.granted)).collect()
}

async fn purpose_id(app: &TestApp, key: &str) -> String {
    purpose(app, key).await["id"].as_str().unwrap().to_owned()
}

/// Đồng ý lại sau khi gửi yêu cầu rút là câu trả lời mới hơn, giữ; yêu cầu gửi sau lần đồng ý ấy thì lại rút nó. Nêu mục đích hay không.
#[tokio::test]
async fn dong_y_lai_sau_yeu_cau_rut_thi_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for named in [true, false] {
            for (index, (before, after)) in SKEWS.into_iter().enumerate() {
                let key = format!("offers.{named}.{index}");
                let case = format!("{named} {before:?} {after:?}");
                let purpose = purpose_id(&app, &key).await;
                let named = named.then_some(purpose.as_str());
                test.clock().advance(before);
                agree(&app, &purpose).await;
                test.clock().advance(-before);
                let first = ask(&app, named).await;
                test.clock().advance(-after);
                agree(&app, &purpose).await;
                test.clock().advance(after);
                let consents = app.api::<dyn Consents>().unwrap();
                let tenant = app.default_tenant();
                close(&app, &first).await;
                assert!(consents.has_consent(&tenant, ada(), &key).await.unwrap(), "{case}");
                assert_eq!(
                    ledger(&app, &purpose).await.len(),
                    2,
                    "{case}: không ghi thêm lần rút nào"
                );

                let second = ask(&app, named).await;
                close(&app, &second).await;
                assert!(!consents.has_consent(&tenant, ada(), &key).await.unwrap(), "{case}");
                assert_eq!(ledger(&app, &purpose).await.len(), 3, "{case}");
            }
        }
    })
    .await
    .unwrap();
}

/// Mục đích nêu trong yêu cầu mà người đó chưa trả lời: vẫn ghi một lần từ chối, làm bằng chứng yêu cầu đã được làm.
#[tokio::test]
async fn rut_muc_dich_chua_tra_loi_van_vao_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose_id(&app, "offers").await;
        let request = ask(&app, Some(&purpose)).await;
        close(&app, &request).await;
        assert_eq!(ledger(&app, &purpose).await, [("subject".to_owned(), false)]);
        assert!(!state(&app, &purpose).await.granted);
    })
    .await
    .unwrap();
}

/// Một bên đồng ý trước yêu cầu, bên kia đồng ý sau: chỉ lời có trước bị rút. Người đã đủ tuổi tự quyết thì lời mới của chính họ vẫn đủ
/// hiệu lực khi lời cũ của cha mẹ bị rút.
#[tokio::test]
async fn chi_rut_ben_dong_y_truoc_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for named in [true, false] {
            for guardian_first in [true, false] {
                let key = format!("offers.{named}.{guardian_first}");
                let purpose = purpose_id(&app, &key).await;
                let (tenant, person) = (app.default_tenant(), Subject::User(ada()));
                let subjects = app.api::<dyn Subjects>().unwrap();
                let year = crate::rules::vietnam_date(Timestamp::now()).year();
                let born = async |age: i16| {
                    let date = Date::new(year - age, 1, 1).unwrap();
                    subjects.record_birth_date(&tenant, &person, date).await.unwrap();
                };
                born(10).await;
                let answers = app.api::<dyn SubjectConsents>().unwrap();
                let say = async |guardian: bool| {
                    let mut grant =
                        SubjectConsent::grant(&key, 1, ConsentChannel::Paper).evidence("form");
                    if guardian {
                        grant = grant.guardian(Guardian::new(GuardianRelation::Parent, "Mother"));
                    }
                    answers.record_subject_consent(&tenant, &person, grant).await.unwrap();
                };
                let case = format!("{named} {guardian_first}");
                say(guardian_first).await;
                let request = ask(&app, named.then_some(purpose.as_str())).await;
                if guardian_first {
                    born(20).await;
                }
                say(!guardian_first).await;
                close(&app, &request).await;
                let state = state(&app, &purpose).await;
                assert_eq!(
                    (state.granted, state.guardian_granted),
                    (guardian_first, !guardian_first),
                    "{case}"
                );
                let old = if guardian_first { "guardian" } else { "subject" };
                assert_eq!(ledger(&app, &purpose).await[2], (old.to_owned(), false), "{case}");
                let consents = app.api::<dyn Consents>().unwrap();
                let valid = consents.has_consent(&tenant, ada(), &key).await.unwrap();
                assert_eq!(valid, guardian_first, "{case}: trẻ cần đủ cả hai lời");
            }
        }
    })
    .await
    .unwrap();
}

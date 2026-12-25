//! Rút đồng ý chạy CÙNG LÚC với lượt duyệt của agent, trên SQLite và Postgres: ai commit trước cũng vậy, cuối cùng đồng ý
//! không còn. Mỗi ca chạy hai kiểu: để hai bên tự đua, và ép lần rút chen vào giữa lúc lượt duyệt đang chờ khoá.

use std::time::Duration;

use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

use super::agent_consent::{agents, decide, history, paper, put};
use super::*;
use crate::consent::answer_key;
use crate::entity::ConsentState;

/// Agent xin ghi đồng ý cho `bob` và đã được duyệt: `(đường dẫn, khoá idempotency, lượt duyệt)`.
async fn approved(app: &TestApp, purpose: &str) -> (String, String, String) {
    let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(BOB));
    let key = Uuid::now_v7().to_string();
    let waiting = put(app, "robot", &path, &paper(true), &key, None).await;
    let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
    assert_eq!(decide(app, "dpo", &approval).await.status_code(), StatusCode::OK);
    (path, key, approval)
}

/// Token link rút của `bob` cho mục đích `purpose`, dạng thân request.
async fn link(app: &TestApp, purpose: &str) -> Value {
    let uri = format!("/subjects/{}/withdrawal-token?purpose_id={purpose}", Uuid::from_u128(BOB));
    let (status, token) = rest(app, "GET", &uri, "dpo", None).await;
    assert_eq!(status, StatusCode::OK, "{token}");
    json!({"token": token["data"]["token"]})
}

async fn click(app: &TestApp, token: &Value) -> TestResponse {
    app.post("/api/v1/privacy/withdrawals").json(token.clone()).send().await.unwrap()
}

/// Sau cuộc đua: lượt duyệt hoặc đã ghi (rồi bị rút), hoặc bị từ chối đúng lý do; không còn đồng ý nào của `bob`.
async fn check_withdrawn(app: &TestApp, run: &TestResponse, case: &str) {
    if run.status_code() != StatusCode::OK {
        assert_eq!(run.json()["code"], "privacy.refused_since_asked", "{case}: {}", run.text());
    }
    let (_, states) = rest(app, "GET", "/me/consents", "bob", None).await;
    let granted = |state: &Value| state["granted"] == true || state["effective"] == true;
    assert!(!states["data"].as_array().unwrap().iter().any(granted), "{case}: {states}");
}

/// Chính người đó rút (REST), hay bấm link rút, đua với lượt duyệt; cả khi chưa từng trả lời lẫn khi đã từng từ chối.
#[tokio::test]
async fn rut_dong_thoi_voi_luot_duyet() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        for round in 0..8 {
            let (by_link, answered) = (round % 2 == 0, round % 4 >= 2);
            let case = format!("vòng {round}, link {by_link}, đã trả lời {answered}");
            let purpose = purpose(&app, &format!("offers.{round}")).await;
            let purpose = purpose["id"].as_str().unwrap().to_owned();
            let token = link(&app, &purpose).await;
            let own = format!("/me/consents/{purpose}");
            let refusal = json!({"granted": false, "notice_version": 1});
            if answered {
                let (status, body) = rest(&app, "PUT", &own, "bob", Some(refusal.clone())).await;
                assert_eq!(status, StatusCode::OK, "{body}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let (path, key, approval) = approved(&app, &purpose).await;
            let body = paper(true);
            let (run, withdrawn) =
                tokio::join!(put(&app, "robot", &path, &body, &key, Some(&approval)), async {
                    // Lệch nhau dần: lượt duyệt phải tiêu thụ yêu cầu duyệt trước nên thường tới chậm hơn.
                    tokio::time::sleep(Duration::from_millis(round * 3)).await;
                    if by_link {
                        click(&app, &token).await.status_code()
                    } else {
                        rest(&app, "PUT", &own, "bob", Some(refusal)).await.0
                    }
                },);
            assert_eq!(withdrawn, StatusCode::OK, "{case}");
            check_withdrawn(&app, &run, &case).await;
        }
    })
    .await
    .unwrap();
}

/// Lần rút commit trong lúc lượt duyệt đã bắt đầu và đang chờ khoá: test giữ khoá câu trả lời của người đó, ghi lời từ chối
/// trong chính transaction ấy rồi mới commit. Lượt duyệt chạy tiếp phải thấy lời từ chối, không ghi gì.
#[tokio::test]
async fn rut_chen_vao_luc_luot_duyet_dang_cho_khoa() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let bob = Uuid::from_u128(BOB);
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let own = format!("/me/consents/{purpose}");
        let refusal = json!({"granted": false, "notice_version": 1});
        let (status, body) = rest(&app, "PUT", &own, "bob", Some(refusal)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        tokio::time::sleep(Duration::from_millis(5)).await;
        let (path, key, approval) = approved(&app, &purpose).await;

        // Trên SQLite, giữ transaction ghi thì lượt duyệt chờ ngay ở lần ghi đầu tiên; trên Postgres nó tiêu thụ yêu cầu
        // duyệt xong rồi chờ ở `lock_key`.
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.lock_key(&answer_key(bob)).await.unwrap();
        let body = paper(true);
        let (run, ()) =
            tokio::join!(put(&app, "robot", &path, &body, &key, Some(&approval)), async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let changed = transaction
                    .update::<ConsentState>()
                    .set(ConsentState::REFUSED_AT, Some(autoxide_kernel::time::Timestamp::now()))
                    .filter(ConsentState::USER_ID.eq(bob))
                    .exec()
                    .await
                    .unwrap();
                assert_eq!(changed, 1);
                transaction.commit().await.unwrap();
            });
        assert_eq!(run.json()["code"], "privacy.refused_since_asked", "{}", run.text());
        assert_eq!(history(&app, BOB).await.len(), 1, "chỉ có lần từ chối đầu");
        check_withdrawn(&app, &run, "chen giữa").await;
    })
    .await
    .unwrap();
}

/// Hai lần bấm link ĐẦU TIÊN cùng lúc (chưa có dòng trạng thái nào để khoá): đúng một dòng sổ, một event. Bấm lại trả lúc rút
/// cũ, không phải lúc bấm.
#[tokio::test]
async fn hai_lan_bam_link_dau_tien_cung_luc_ghi_mot_dong() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let token = link(&app, &purpose).await;
        let (first, second, third) =
            tokio::join!(click(&app, &token), click(&app, &token), click(&app, &token));
        let at = first.json()["data"]["withdrawn_at"].clone();
        for answer in [first, second, third, click(&app, &token).await] {
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"]["withdrawn_at"], at);
        }
        assert_eq!(history(&app, BOB).await.len(), 1);
        let recorded = events(app.database()).await;
        assert_eq!(recorded.iter().filter(|name| *name == "privacy.consent_recorded").count(), 1);
    })
    .await
    .unwrap();
}

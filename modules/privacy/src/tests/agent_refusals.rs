//! Phản đối còn hiệu lực chặn lần "đồng ý" agent ghi, dù ghi trước hay sau lúc agent xin. Người đó tự đồng ý lại, hay nhân sự
//! gỡ, thì hết chặn. Chạy trên SQLite và Postgres.

use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use serde_json::{Value, json};
use uuid::Uuid;

use super::agent_consent::{agents, decide, history, paper, put};
use super::*;

const HELD: &str = "privacy.restriction_in_force";

/// Agent xin ghi đồng ý cho `user`, người có quyền duyệt, agent gửi lại đúng lệnh.
async fn approved_grant(app: &TestApp, user: u128, purpose: &str) -> TestResponse {
    let path = format!("/users/{}/consents/{purpose}", Uuid::from_u128(user));
    let key = Uuid::now_v7().to_string();
    let waiting = put(app, "robot", &path, &paper(true), &key, None).await;
    assert_eq!(waiting.status_code(), StatusCode::ACCEPTED, "{}", waiting.text());
    let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
    assert_eq!(decide(app, "dpo", &approval).await.status_code(), StatusCode::OK);
    put(app, "robot", &path, &paper(true), &key, Some(&approval)).await
}

async fn ask(app: &TestApp, who: &str, body: Value) -> String {
    let (status, answer) = rest(app, "POST", "/me/requests", who, Some(body)).await;
    assert!(status.is_success(), "{answer}");
    answer["data"]["id"].as_str().unwrap().to_owned()
}

async fn close(app: &TestApp, request: &str) {
    let body = json!({"outcome": "completed", "resolution": "Stopped."});
    let uri = format!("/requests/{request}/close");
    let (status, closed) = rest(app, "POST", &uri, "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{closed}");
}

/// Phản đối / hạn chế ghi từ lâu trước lúc agent xin, còn mở hay đã làm xong, nêu mục đích hay không: đều chặn, không ghi gì.
#[tokio::test]
async fn phan_doi_truoc_luc_xin_van_chan() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let object = ask(&app, "bob", json!({"kind": "object", "purpose_id": purpose})).await;
        ask(&app, "eve", json!({"kind": "restrict"})).await;
        test.clock().advance(autoxide_kernel::time::Duration::from_days(2));
        for user in [BOB, 0xe7e] {
            let late = approved_grant(&app, user, &purpose).await;
            assert_eq!(late.status_code(), StatusCode::CONFLICT, "{}", late.text());
            assert_eq!(late.json()["code"], HELD);
            assert!(history(&app, user).await.is_empty());
        }
        close(&app, &object).await;
        test.clock().advance(autoxide_kernel::time::Duration::from_days(2));
        assert_eq!(approved_grant(&app, BOB, &purpose).await.json()["code"], HELD, "đã làm xong");
        assert!(history(&app, BOB).await.is_empty());

        // Nhân sự gỡ: hết hiệu lực, agent xin lại thì ghi được.
        let uri = format!("/requests/{object}/lift");
        let reason = json!({"reason": "The person took it back."});
        let (status, lifted) = rest(&app, "POST", &uri, "dpo", Some(reason)).await;
        assert_eq!(status, StatusCode::OK, "{lifted}");
        test.clock().advance(autoxide_kernel::time::Duration::from_days(2));
        let done = approved_grant(&app, BOB, &purpose).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
    })
    .await
    .unwrap();
}

/// Phản đối một mục đích không chặn mục đích khác; người đó tự đồng ý lại sau phản đối thì phản đối hết hiệu lực cho mục
/// đích ấy, agent ghi được.
#[tokio::test]
async fn phan_doi_da_het_hieu_luc_thi_khong_chan() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let offers = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let news = purpose(&app, "news").await["id"].as_str().unwrap().to_owned();
        ask(&app, "bob", json!({"kind": "object", "purpose_id": offers})).await;
        test.clock().advance(autoxide_kernel::time::Duration::from_days(2));
        let other = approved_grant(&app, BOB, &news).await;
        assert_eq!(other.status_code(), StatusCode::OK, "{}", other.text());

        let own = format!("/me/consents/{offers}");
        let again = json!({"granted": true, "notice_version": 1});
        let (status, body) = rest(&app, "PUT", &own, "bob", Some(again)).await;
        assert_eq!((status, &body["data"]["effective"]), (StatusCode::OK, &json!(true)), "{body}");
        test.clock().advance(autoxide_kernel::time::Duration::from_days(2));
        let done = approved_grant(&app, BOB, &offers).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
    })
    .await
    .unwrap();
}

/// Phản đối đang ghi (chưa commit) lúc lượt duyệt chạy, mà agent xin từ trước đó: hai bên xếp hàng, đồng ý không có hiệu lực
/// dù ai trước. Nhiều vòng, phản đối không nêu mục đích.
#[tokio::test]
async fn phan_doi_moi_muc_dich_dua_voi_luot_duyet() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        for round in 0..6 {
            let purpose = purpose(&app, &format!("offers.{round}")).await;
            let purpose = purpose["id"].as_str().unwrap().to_owned();
            let (run, _) = tokio::join!(approved_grant(&app, BOB, &purpose), async {
                tokio::time::sleep(std::time::Duration::from_millis(round * 8)).await;
                ask(&app, "bob", json!({"kind": "object"})).await
            });
            let ran = run.status_code();
            assert!(ran == StatusCode::OK || ran == StatusCode::CONFLICT, "{}", run.text());
            let (_, states) = rest(&app, "GET", "/me/consents", "bob", None).await;
            let effective = |state: &Value| state["effective"] == true;
            assert!(!states["data"].as_array().unwrap().iter().any(effective), "{states}");
            if round > 0 {
                assert_eq!(ran, StatusCode::CONFLICT, "phản đối của vòng trước còn hiệu lực");
            }
        }
    })
    .await
    .unwrap();
}

/// Máy chủ nhận lời xin của agent chạy nhanh hai phút so với máy ghi lời từ chối: lời từ chối đến sau lúc xin mà giờ ghi lại sớm hơn.
/// Vẫn là "sau lúc xin", ở mọi đường nói không.
#[tokio::test]
async fn dong_ho_lech_van_thay_loi_tu_choi_sau_luc_xin() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let ahead = autoxide_kernel::time::Duration::from_secs(120);
        let ways = ["rút", "link", "phản đối bị từ chối", "yêu cầu rút đã đóng"];
        for (index, way) in ways.into_iter().enumerate() {
            let purpose = purpose(&app, &format!("offers.{index}")).await;
            let purpose = purpose["id"].as_str().unwrap().to_owned();
            let bob = Uuid::from_u128(BOB);
            let path = format!("/users/{bob}/consents/{purpose}");
            let key = Uuid::now_v7().to_string();
            test.clock().advance(ahead);
            let waiting = put(&app, "robot", &path, &paper(true), &key, None).await;
            test.clock().advance(-ahead);
            let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
            match way {
                "rút" => {
                    let own = format!("/me/consents/{purpose}");
                    let no = json!({"granted": false, "notice_version": 1});
                    let (status, body) = rest(&app, "PUT", &own, "bob", Some(no)).await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                }
                "link" => {
                    let uri = format!("/subjects/{bob}/withdrawal-token?purpose_id={purpose}");
                    let (_, token) = rest(&app, "GET", &uri, "dpo", None).await;
                    let token = json!({"token": token["data"]["token"]});
                    let link = app.post("/api/v1/privacy/withdrawals").json(token);
                    assert_eq!(link.send().await.unwrap().status_code(), StatusCode::OK);
                }
                "phản đối bị từ chối" => {
                    let body = json!({"kind": "object", "purpose_id": purpose});
                    let request = ask(&app, "bob", body).await;
                    let close = json!({"outcome": "rejected", "resolution": "Needed by law.",
                                       "refusal_basis": "legal_obligation"});
                    let uri = format!("/requests/{request}/close");
                    let (status, body) = rest(&app, "POST", &uri, "dpo", Some(close)).await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                }
                _ => {
                    let body = json!({"kind": "withdraw_consent", "purpose_id": purpose});
                    let request = ask(&app, "bob", body).await;
                    close(&app, &request).await;
                }
            }
            assert_eq!(decide(&app, "dpo", &approval).await.status_code(), StatusCode::OK);
            let late = put(&app, "robot", &path, &paper(true), &key, Some(&approval)).await;
            assert_eq!(late.status_code(), StatusCode::CONFLICT, "{way}: {}", late.text());
            assert_eq!(late.json()["code"], "privacy.refused_since_asked", "{way}");
        }
    })
    .await
    .unwrap();
}

/// Lần đồng ý lại ghi ở máy chủ chạy nhanh hai phút, rồi người đó phản đối ở máy khác: phản đối là lời sau, vẫn chặn agent.
#[tokio::test]
async fn dong_ho_lech_khong_lam_phan_doi_sau_thanh_cu() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let ahead = autoxide_kernel::time::Duration::from_secs(120);
        test.clock().advance(ahead);
        let own = format!("/me/consents/{purpose}");
        let yes = json!({"granted": true, "notice_version": 1});
        let (status, body) = rest(&app, "PUT", &own, "bob", Some(yes)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        test.clock().advance(-ahead);
        ask(&app, "bob", json!({"kind": "object", "purpose_id": purpose})).await;
        test.clock().advance(autoxide_kernel::time::Duration::from_days(2));
        assert_eq!(approved_grant(&app, BOB, &purpose).await.json()["code"], HELD);
        assert_eq!(history(&app, BOB).await.len(), 1, "chỉ có lần người đó tự trả lời");
    })
    .await
    .unwrap();
}

/// Người đó phản đối rồi tự đồng ý lại chỉ vài phút sau: phản đối đã hết hiệu lực, agent xin sau đó thì ghi được.
#[tokio::test]
async fn dong_y_lai_som_cung_go_phan_doi() {
    TestDatabase::run(async |test| {
        let app = agents(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        ask(&app, "bob", json!({"kind": "object", "purpose_id": purpose})).await;
        let own = format!("/me/consents/{purpose}");
        let yes = json!({"granted": true, "notice_version": 1});
        let (status, body) = rest(&app, "PUT", &own, "bob", Some(yes)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        test.clock().advance(autoxide_kernel::time::Duration::from_days(30));
        let done = approved_grant(&app, BOB, &purpose).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.text());
    })
    .await
    .unwrap();
}

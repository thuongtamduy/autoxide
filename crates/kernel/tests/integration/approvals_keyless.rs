//! Agent không có credential uỷ quyền (không API key, không grant OAuth): nhiều request song song cùng một lệnh
//! cần duyệt vẫn chỉ ghi MỘT yêu cầu chờ. Hai database đều coi hai NULL là khác nhau trong chỉ mục duy nhất, nên
//! nhánh "không credential" có chỉ mục riêng (migration kernel m0003).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn agent_khong_credential_gui_song_song_chi_mot_yeu_cau_cho() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(1), ["kernel.domains.manage".to_owned()])
            .with_actor_kind(ActorKind::Agent);
        assert!(robot.credential_id().is_none());
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", robot)
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let ask = || {
            let (app, path) = (&app, &path);
            async move {
                let response = app.delete(path).token("robot").send().await.unwrap();
                assert_eq!(response.status_code(), StatusCode::ACCEPTED, "{}", response.json());
                response.json()["data"]["id"].as_str().unwrap().to_owned()
            }
        };
        // Tám request cùng lúc: cùng một yêu cầu.
        let ids = futures_util::future::join_all((0..8).map(|_| ask())).await;
        assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
        // Tuần tự sau đó: vẫn yêu cầu cũ.
        assert_eq!(ask().await, ids[0]);

        use sea_orm::ConnectionTrait;
        use sea_orm::sea_query::{Alias, Expr, ExprTrait, Query};
        let count = Query::select()
            .expr(Expr::col(Alias::new("id")).count())
            .from(Alias::new("kernel_approval_requests"))
            .and_where(Expr::col(Alias::new("status")).eq("pending"))
            .and_where(Expr::col(Alias::new("api_key_id")).is_null())
            .to_owned();
        let row = app.database().write().query_one(&count).await.unwrap().unwrap();
        let pending: i64 = row.try_get_by_index(0).unwrap();
        assert_eq!(pending, 1, "một lệnh, một yêu cầu chờ");
    })
    .await
    .unwrap();
}

// Cùng người, cùng lệnh: qua API key và không credential là hai yêu cầu khác nhau, và bản đã duyệt của bên này không
// dùng được bằng bên kia (NULL chỉ khớp NULL).
#[tokio::test]
async fn khong_credential_va_api_key_la_hai_yeu_cau_khong_dung_cheo() {
    TestDatabase::run(async |test| {
        let agent = || {
            Principal::new(Uuid::from_u128(1), ["kernel.domains.manage".to_owned()])
                .with_actor_kind(ActorKind::Agent)
        };
        let app = TestApp::builder(test)
            // Người duyệt là user khác: hai "người" giả cùng ID, cùng không credential thì lúc dùng bản duyệt không rõ tra ra ai.
            .user("owner", 2, &["kernel.domains.manage"])
            .principal("keyless", agent())
            .principal("keyed", agent().via_api_key(Uuid::from_u128(10)))
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let ask = |who: &'static str| {
            let (app, path) = (&app, &path);
            async move {
                let response = app.delete(path).token(who).send().await.unwrap();
                assert_eq!(response.status_code(), StatusCode::ACCEPTED, "{}", response.json());
                response.json()["data"]["id"].as_str().unwrap().to_owned()
            }
        };
        let (keyless, keyed) = tokio::join!(ask("keyless"), ask("keyed"));
        assert_ne!(keyless, keyed, "hai credential, hai yêu cầu");
        for id in [&keyless, &keyed] {
            let approved = app
                .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token("owner")
                .json(json!({}))
                .send()
                .await
                .unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
        }
        // Dùng chéo: bị từ chối.
        for (who, id) in [("keyed", &keyless), ("keyless", &keyed)] {
            let used = app
                .delete(&path)
                .token(who)
                .header("Autoxide-Approval", id.as_str())
                .send()
                .await
                .unwrap();
            assert_eq!(used.status_code(), StatusCode::CONFLICT, "{who}");
            assert_eq!(used.json()["code"], "kernel.approval_invalid");
        }
        // Đúng credential: dùng được (lệnh chạy, không còn là 202 / 409).
        for (who, id) in [("keyless", &keyless), ("keyed", &keyed)] {
            let used = app
                .delete(&path)
                .token(who)
                .header("Autoxide-Approval", id.as_str())
                .send()
                .await
                .unwrap();
            assert!(
                ![StatusCode::ACCEPTED, StatusCode::CONFLICT].contains(&used.status_code()),
                "{who}: {}",
                used.json()
            );
        }
    })
    .await
    .unwrap();
}

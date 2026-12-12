//! Agent không có credential uỷ quyền (không API key, không grant OAuth): nhiều request song song cùng một lệnh
//! cần duyệt vẫn chỉ ghi MỘT yêu cầu chờ. Hai database đều coi hai NULL là khác nhau trong chỉ mục duy nhất, nên
//! nhánh "không credential" có chỉ mục riêng (migration kernel m0003).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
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

//! Lệnh ghi trên cuộc trò chuyện quyết trên bản vừa commit, không trên bản sao đọc trễ (`freeze_reads`): mỗi test
//! đóng băng bản đọc rồi đổi cuộc trò chuyện, lệnh sau phải thấy thay đổi đó.

use super::*;
use autoxide_kernel::db::Queries as _;

/// Nhân viên độ sâu `own` ở nút gốc.
const MINE: u128 = 0xa9;

/// Cuộc vừa chuyển từ `mine` sang người khác mà bản sao còn ghi `mine`: `mine` không tiến con trỏ đọc, không phát
/// "đang gõ" được nữa.
#[tokio::test]
async fn nguoi_duoc_giao_cu_khong_danh_dau_doc_khong_go() {
    TestDatabase::run(async |test| {
        let h = harness_with(test, false, |builder| {
            builder.publish_users().member(
                "mine",
                MINE,
                root_of(DEFAULT_TENANT),
                &[("conversations.read", Scope::Own), ("conversations.reply", Scope::Own)],
            )
        })
        .await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let assign = |user: u128| json!({"assignee_user_id": Uuid::from_u128(user)});
        let uri = format!("/threads/{id}/assign");
        let (status, body) = call(&h.app, "POST", &uri, "agent", Some(assign(MINE))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Của mình: đánh dấu đọc và gõ được.
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/read"), "mine", Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        test.freeze_reads(h.app.database()).await.unwrap();
        let (status, body) = call(&h.app, "POST", &uri, "agent", Some(assign(AGENT2))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/read"), "mine", Some(json!({}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/typing"), "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    })
    .await
    .unwrap();
}

/// Người mua vừa đóng cuộc mà bản sao còn thấy mở: "Gặp nhân viên" báo đã đóng, không ghi event với trạng thái cũ.
#[tokio::test]
async fn gap_nhan_vien_tren_cuoc_vua_dong() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let (status, body) =
            call(&h.app, "POST", &format!("/me/threads/{id}/close"), "buyer", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) =
            call(&h.app, "POST", &format!("/me/threads/{id}/handoff"), "buyer", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "conversations.thread_closed");
    })
    .await
    .unwrap();
}

/// Người mua đã "Gặp nhân viên", nhân viên trả lời (hết chờ người) sau khi bản đọc đóng băng; người mua bấm lại: cuộc
/// phải chờ người lần nữa — bản sao còn thấy "đang chờ" thì lệnh tưởng không có gì để đổi.
#[tokio::test]
async fn gap_nhan_vien_lan_hai_sau_khi_nhan_vien_tra_loi() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let handoff = format!("/me/threads/{id}/handoff");
        let (status, body) = call(&h.app, "POST", &handoff, "buyer", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        test.freeze_reads(h.app.database()).await.unwrap();
        reply(&h.app, "agent", &id, "Mình đây").await;

        let (status, body) = call(&h.app, "POST", &handoff, "buyer", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let thread_id: Uuid = id.parse().unwrap();
        let row = h
            .app
            .default_tenant()
            .db()
            .read_latest()
            .find::<crate::entity::thread::Model>()
            .filter(crate::entity::thread::Model::ID.eq(thread_id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert!(row.needs_agent, "waiting for a person again");
    })
    .await
    .unwrap();
}

/// Cuộc bị đóng giữa lúc "Gặp nhân viên" đọc (còn mở) và lúc ghi: lần ghi không đổi gì, báo đã đóng, không ghi event.
#[tokio::test]
async fn gap_nhan_vien_dua_voi_dong_cuoc() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let tenant = h.app.default_tenant();
        let service = service_of();
        let buyer = Uuid::from_u128(BUYER);
        let thread_id: Uuid = id.parse().unwrap();
        // Bản `handoff` vừa đọc: còn mở.
        let read = service.get_latest(&tenant, crate::service::Viewer::Customer(buyer), thread_id);
        let before = read.await.unwrap();
        let (status, body) =
            call(&h.app, "POST", &format!("/me/threads/{id}/close"), "buyer", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let events = || async {
            autoxide_testkit::all_tenants(h.app.database())
                .read_latest()
                .sql("SELECT name FROM conversations_events WHERE name = :name")
                .bind("name", "conversations.thread_updated".to_owned())
                .all::<(String,)>()
                .await
                .unwrap()
                .len()
        };
        let updated = events().await;

        let error = service.mark_waiting(&tenant, buyer, &before).await.unwrap_err();
        assert_eq!(error.code(), "conversations.thread_closed");
        let row = tenant
            .db()
            .read_latest()
            .find::<crate::entity::thread::Model>()
            .filter(crate::entity::thread::Model::ID.eq(thread_id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert!(!row.needs_agent && !row.auto_reply_paused, "the closed conversation is unchanged");
        assert_eq!(events().await, updated, "no event");
    })
    .await
    .unwrap();
}

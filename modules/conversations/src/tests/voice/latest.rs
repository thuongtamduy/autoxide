//! Lệnh ghi và job của phần gọi điện quyết trên bản vừa commit, không trên bản sao đọc trễ (`freeze_reads`): mỗi test
//! đóng băng bản đọc rồi đổi dữ liệu, lệnh sau phải thấy thay đổi đó.

use super::*;

/// Nhân viên độ sâu `own` ở nút gốc, mọi permission thoại.
const MINE: u128 = 0xa9;

fn own_staff(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder.member(
        "mine",
        MINE,
        root_of(DEFAULT_TENANT),
        &[
            ("conversations.read", Scope::Own),
            ("conversations.call", Scope::Own),
            ("conversations.recordings.read", Scope::Own),
            ("conversations.voice.manage", Scope::Own),
        ],
    )
}

/// Ghi thẳng một cột của dòng yêu cầu gọi lại `id` (mô phỏng lần giao / bỏ giao).
async fn assign_callback(app: &TestApp, id: Uuid, user: Option<Uuid>) {
    let transaction = app.default_tenant().db().begin_write().await.unwrap();
    transaction
        .update::<callback::Model>()
        .set(callback::Model::ASSIGNED_USER_ID, user)
        .filter(callback::Model::ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn set_agent(app: &TestApp, call_id: Uuid, agent: Option<Uuid>) {
    let transaction = app.default_tenant().db().begin_write().await.unwrap();
    transaction
        .update::<call_entity::Model>()
        .set(call_entity::Model::AGENT_USER_ID, agent)
        .filter(call_entity::Model::ID.eq(call_id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Yêu cầu vừa bỏ giao khỏi `mine` mà bản sao còn ghi `mine`: `mine` không đóng được nữa.
#[tokio::test]
async fn yeu_cau_vua_bo_giao_khong_con_cua_nguoi_cu() {
    TestDatabase::run(async |test| {
        let v = voice_with(test, true, false, own_staff).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let cb: Uuid = made["data"]["id"].as_str().unwrap().parse().unwrap();
        assign_callback(&v.h.app, cb, Some(Uuid::from_u128(MINE))).await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        assign_callback(&v.h.app, cb, None).await;

        let (status, body) =
            call(&v.h.app, "POST", &format!("/callbacks/{cb}/close"), "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    })
    .await
    .unwrap();
}

/// Cuộc gọi vừa thôi là của `mine` mà bản sao còn ghi `mine`: `mine` không nghe được bản ghi nữa.
#[tokio::test]
async fn cuoc_goi_vua_doi_nhan_vien_khong_con_cua_nguoi_cu() {
    TestDatabase::run(async |test| {
        let v = voice_with(test, true, true, own_staff).await;
        let (_, call_id) = recorded_call(&v).await;
        set_agent(&v.h.app, call_id, Some(Uuid::from_u128(MINE))).await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        set_agent(&v.h.app, call_id, None).await;

        let (status, body) =
            call(&v.h.app, "GET", &format!("/calls/{call_id}/recording"), "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    })
    .await
    .unwrap();
}

/// Cuộc vừa đóng mà bản sao còn thấy mở: không nhận yêu cầu gọi lại, không gọi từ trình duyệt.
#[tokio::test]
async fn cuoc_vua_dong_khong_nhan_yeu_cau_goi() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, false).await;
        let id = start(&v.h.app, "buyer", "Gọi mình").await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let (status, body) =
            call(&v.h.app, "POST", &format!("/me/threads/{id}/close"), "buyer", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(body["code"], "conversations.thread_closed", "{status} {body}");
        let call_now = json!({"recording_ack": false});
        let (status, body) =
            call(&v.h.app, "POST", &format!("/me/threads/{id}/calls"), "buyer", Some(call_now))
                .await;
        assert_eq!(body["code"], "conversations.thread_closed", "{status} {body}");
        assert!(v.fake.calls().is_empty());
    })
    .await
    .unwrap();
}

/// Yêu cầu vừa tạo (bản sao chưa có): gửi lại cùng `client_id` trả đúng yêu cầu đó và không trừ thêm lượt gọi; người
/// mua huỷ được ngay.
#[tokio::test]
async fn yeu_cau_vua_tao_gui_lai_va_huy_duoc_ngay() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, false).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let (status, first) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        for _ in 0..3 {
            let (status, again) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
            assert_eq!(status, StatusCode::OK, "{again}");
            assert_eq!(again["data"]["id"], first["data"]["id"]);
        }
        // Gửi lại không tốn lượt: còn 4 / 5 lượt hôm nay (lượt đầu đã dùng).
        let tenant = v.h.app.default_tenant();
        let service = super::super::service_of();
        for _ in 0..4 {
            service.count_call(&tenant, Uuid::from_u128(BUYER)).await.unwrap();
        }
        assert!(service.count_call(&tenant, Uuid::from_u128(BUYER)).await.is_err());

        let cb = first["data"]["id"].as_str().unwrap();
        let (status, body) =
            call(&v.h.app, "DELETE", &format!("/me/threads/{id}/callbacks/{cb}"), "buyer", None)
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["status"], "cancelled", "{body}");
    })
    .await
    .unwrap();
}

/// Webhook ghi mã bản ghi sau khi bản đọc đóng băng: job tải bản ghi vẫn thấy và tải về (không quyết "hết việc" trên
/// bản sao chưa có mã).
#[tokio::test]
async fn job_tai_ban_ghi_thay_ma_vua_ghi() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, true).await;
        let id = start(&v.h.app, "buyer", "Gọi mình").await;
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", true).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let cb = made["data"]["id"].as_str().unwrap().to_owned();
        let (_, placed) = call_back(&v.h.app, "agent", &cb, "k-1").await;
        let call_id: Uuid = placed["data"]["id"].as_str().unwrap().parse().unwrap();
        test.freeze_reads(v.h.app.database()).await.unwrap();
        post_webhook(&v, v.fake.emit(call_id, CallStatus::Completed, Some(40), true)).await;
        run_jobs(&v.h.app).await;
        run_jobs(&v.h.app).await;

        assert_eq!(recordings(&v).await.len(), 1, "the recording was fetched");
        assert!(!v.fake.has_recording(&format!("rec-{call_id}")), "deleted at the provider");
    })
    .await
    .unwrap();
}

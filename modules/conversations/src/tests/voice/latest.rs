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

/// Yêu cầu vừa tạo (bản sao chưa có): nhân viên gọi lại được và nhận cuộc gọi vừa đặt (trước đây 404 sau khi nhà
/// cung cấp đã đặt cuộc gọi).
#[tokio::test]
async fn goi_lai_yeu_cau_vua_tao_tra_cuoc_goi() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, false).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let cb = made["data"]["id"].as_str().unwrap().to_owned();
        let (status, placed) = call_back(&v.h.app, "agent", &cb, "k-1").await;
        assert!(status.is_success(), "{status} {placed}");
        assert_eq!(v.fake.calls().len(), 1);
        assert_eq!(placed["data"]["id"].as_str().map(str::len), Some(36), "{placed}");
    })
    .await
    .unwrap();
}

/// Hai lần gửi cùng lúc cùng `client_id`: một yêu cầu, cùng một id, chỉ tốn một lượt gọi.
#[tokio::test]
async fn hai_yeu_cau_cung_luc_chi_ton_mot_luot() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, false).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        let (first, second) = tokio::join!(
            request(&v.h.app, "buyer", &id, "cb-1", false),
            request(&v.h.app, "buyer", &id, "cb-1", false),
        );
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CREATED], "{first:?} {second:?}");
        assert_eq!(first.1["data"]["id"], second.1["data"]["id"]);
        let tenant = v.h.app.default_tenant();
        let service = super::super::service_of();
        for _ in 0..4 {
            service.count_call(&tenant, Uuid::from_u128(BUYER)).await.unwrap();
        }
        assert!(service.count_call(&tenant, Uuid::from_u128(BUYER)).await.is_err());
    })
    .await
    .unwrap();
}

/// Cuộc trò chuyện, cuộc gọi và bản ghi đều có sau khi bản đọc đóng băng, rồi tài khoản bị xoá: bản ghi vẫn bị xoá
/// khỏi nơi lưu. Cuộc gọi lại do nhân viên gọi không mang người mua (`caller_user_id`): chỉ tìm thấy qua cuộc trò chuyện.
#[tokio::test]
async fn xoa_tai_khoan_xoa_ban_ghi_vua_luu() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, true).await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let id = start(&v.h.app, "buyer", "Gọi mình").await;
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", true).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let cb = made["data"]["id"].as_str().unwrap().to_owned();
        let (_, placed) = call_back(&v.h.app, "agent", &cb, "k-1").await;
        let call_id: Uuid = placed["data"]["id"].as_str().unwrap().parse().unwrap();
        post_webhook(&v, v.fake.emit(call_id, CallStatus::Completed, Some(40), true)).await;
        run_jobs(&v.h.app).await;
        run_jobs(&v.h.app).await;
        assert_eq!(recordings(&v).await.len(), 1);

        let event = Delivered::new(
            v.h.app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED,
            json!({"before": {"id": Uuid::from_u128(BUYER)}}),
        );
        with_storage(&v).handle(&event).await.unwrap();
        assert!(recordings(&v).await.is_empty(), "the recording of a deleted account is gone");
    })
    .await
    .unwrap();
}

/// Mã bản ghi ở nhà cung cấp ghi sau khi bản đọc đóng băng: trước khi xoá khách, bản ghi đó vẫn bị xoá ở nhà cung cấp.
#[tokio::test]
async fn xoa_khach_xoa_ban_ghi_vua_co_o_nha_cung_cap() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, true).await;
        let (_, call_id) = recorded_call(&v).await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let tenant = v.h.app.default_tenant();
        let id = copy_call(&v.h.app, &tenant, call_id, |row| {
            row.recording_ref = None;
            row.provider_recording_id = Some(format!("rec-{}", row.id));
        })
        .await;
        v.fake.emit(id, CallStatus::Completed, Some(1), true);
        assert!(v.fake.has_recording(&format!("rec-{id}")));
        let provider: Arc<dyn VoiceProvider> = v.fake.clone();
        let erased = crate::voice::recordings::erase_provider_copies(&[provider], &tenant).await;
        assert_eq!(erased.unwrap(), 1);
        assert!(!v.fake.has_recording(&format!("rec-{id}")));
    })
    .await
    .unwrap();
}

fn line_input(recording: bool, rotate: bool) -> Value {
    json!({
        "provider": "fake",
        "hotline": "028 3822 1234",
        "recording_enabled": recording,
        "rotate_token": rotate,
        "callback_hours": (1..=7).map(|day| json!({"day": day, "from": "00:00", "to": "23:59"})).collect::<Vec<_>>(),
    })
}

/// Đường dây đổi sau khi bản đọc đóng băng: token vừa xoay thì token cũ bị từ chối; vừa tắt ghi âm thì yêu cầu gọi lại
/// không còn phải xác nhận ghi âm.
#[tokio::test]
async fn duong_day_vua_doi_co_hieu_luc_ngay() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, true).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let (status, set) = call(
            &v.h.app,
            "PUT",
            &format!("/voice/lines/{root}"),
            "agent",
            Some(line_input(false, true)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{set}");
        assert_ne!(set["data"]["webhook_path"].as_str(), Some(v.webhook.as_str()));
        // Token cũ: từ chối.
        let status =
            post_webhook(&v, v.fake.emit(Uuid::now_v7(), CallStatus::Completed, None, false)).await;
        assert!(!status.is_success(), "{status}");
        // Ghi âm đã tắt: không cần `recording_ack`.
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
    })
    .await
    .unwrap();
}

/// Đặt đường dây hai lần liền nhau khi bản sao chưa có dòng: lần hai cập nhật dòng vừa tạo (trước đây chèn trùng).
#[tokio::test]
async fn dat_duong_day_hai_lan_lien_nhau() {
    TestDatabase::run(async |test| {
        // Nhà cung cấp không phát thông báo ghi âm: `voice` không đặt được đường dây có ghi âm, nên chưa có dòng nào.
        let v = voice(test, false, true).await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let uri = format!("/voice/lines/{root}");
        let (status, first) =
            call(&v.h.app, "PUT", &uri, "agent", Some(line_input(false, false))).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let (status, second) =
            call(&v.h.app, "PUT", &uri, "agent", Some(line_input(false, false))).await;
        assert_eq!(status, StatusCode::OK, "{second}");
        assert_eq!(second["data"]["webhook_path"], Value::Null, "the token is not issued twice");
    })
    .await
    .unwrap();
}

/// Yêu cầu tạo và quá hạn sau khi bản đọc đóng băng: job hết hạn vẫn thấy và đóng nó.
#[tokio::test]
async fn het_han_yeu_cau_vua_tao() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, false).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        test.freeze_reads(v.h.app.database()).await.unwrap();
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let cb: Uuid = made["data"]["id"].as_str().unwrap().parse().unwrap();
        let tenant = v.h.app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<callback::Model>()
            .set(callback::Model::WINDOW_END, Timestamp::now() - Duration::from_hours(5))
            .filter(callback::Model::ID.eq(cb))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(super::super::service_of().expire_callbacks(&tenant).await.unwrap(), 1);
    })
    .await
    .unwrap();
}

/// Chép cuộc gọi `from` thành một cuộc gọi chờ tải bản ghi (mã bản ghi có ở nhà cung cấp giả, chưa có bản sao).
async fn waiting_recording(v: &Voice, from: Uuid) -> Uuid {
    let tenant = v.h.app.default_tenant();
    let id = copy_call(&v.h.app, &tenant, from, |row| {
        row.recording_ref = None;
        row.recording_expires_at = None;
        row.provider_recording_id = Some(format!("rec-{}", row.id));
    })
    .await;
    v.fake.emit(id, CallStatus::Completed, Some(1), true);
    assert!(v.fake.has_recording(&format!("rec-{id}")));
    id
}

fn account_deleted(v: &Voice) -> Delivered {
    Delivered::new(
        v.h.app.default_tenant(),
        "auth",
        autoxide_kernel::privacy::USER_DELETED,
        json!({"before": {"id": Uuid::from_u128(BUYER)}}),
    )
}

/// Tài khoản bị xoá giữa lúc job tải bản ghi về nơi lưu và lúc ghi vào dòng: bản vừa tải không nằm lại trong nơi lưu.
#[tokio::test]
async fn xoa_tai_khoan_giua_luc_tai_ban_ghi() {
    use crate::pause::PAUSE;
    TestDatabase::run(async |test| {
        let v = voice(test, true, true).await;
        let (_, from) = recorded_call(&v).await;
        let service = with_storage(&v);
        // Bản ghi của cuộc gọi đầu đã lưu; xoá nó để chỉ còn bản sắp tải.
        let tenant = v.h.app.default_tenant();
        let (status, _) =
            call(&v.h.app, "DELETE", &format!("/calls/{from}/recording"), "agent", None).await;
        assert_eq!(status, StatusCode::OK);
        let id = waiting_recording(&v, from).await;

        let pause = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        let fetch = PAUSE.scope(pause.clone(), service.fetch_recording(&tenant, id));
        let delete = async {
            // Bản ghi đã nằm trong nơi lưu, dòng chưa ghi: tài khoản bị xoá đúng lúc này.
            pause.0.notified().await;
            assert_eq!(recordings(&v).await.len(), 1);
            service.handle(&account_deleted(&v)).await.unwrap();
            pause.1.notify_one();
        };
        let (fetched, ()) = tokio::join!(fetch, delete);
        fetched.unwrap();
        assert!(recordings(&v).await.is_empty(), "the copy just fetched is gone");
        assert!(!v.fake.has_recording(&format!("rec-{id}")));
        let row = call_row(&tenant, id).await;
        assert_eq!((row.recording_ref, row.provider_recording_id), (None, None));
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá khi cuộc gọi còn đang diễn ra; bản ghi tới sau: job không tải nó về, xoá nó ở nhà cung cấp.
#[tokio::test]
async fn ban_ghi_toi_sau_khi_xoa_tai_khoan_khong_tai_ve() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, true).await;
        let (_, from) = recorded_call(&v).await;
        let service = with_storage(&v);
        let tenant = v.h.app.default_tenant();
        let (status, _) =
            call(&v.h.app, "DELETE", &format!("/calls/{from}/recording"), "agent", None).await;
        assert_eq!(status, StatusCode::OK);
        // Cuộc gọi chưa có bản ghi lúc tài khoản bị xoá.
        let id = copy_call(&v.h.app, &tenant, from, |row| {
            row.recording_ref = None;
            row.recording_expires_at = None;
            row.provider_recording_id = None;
        })
        .await;
        service.handle(&account_deleted(&v)).await.unwrap();
        // Webhook kết thúc tới sau: nhà cung cấp có bản ghi, dòng có mã của nó.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<call_entity::Model>()
            .set(call_entity::Model::PROVIDER_RECORDING_ID, Some(format!("rec-{id}")))
            .filter(call_entity::Model::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        v.fake.emit(id, CallStatus::Completed, Some(1), true);

        service.fetch_recording(&tenant, id).await.unwrap();
        assert!(recordings(&v).await.is_empty(), "nothing fetched");
        assert!(!v.fake.has_recording(&format!("rec-{id}")), "deleted at the provider");
        let row = call_row(&tenant, id).await;
        assert_eq!(row.provider_recording_id, None);
    })
    .await
    .unwrap();
}

/// Lỗi giữa chừng sau khi đã đếm lượt gọi (ở đây: không mã hoá được số vì thiếu khoá bí mật): không tạo gì nên lượt
/// được trả lại.
#[tokio::test]
async fn loi_giua_chung_tra_lai_luot_goi() {
    TestDatabase::run(async |test| {
        let v = voice(test, true, false).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        let mut service = Arc::try_unwrap(with_storage(&v)).ok().unwrap();
        service.parts.accounts = Some(Arc::new(Accounts));
        assert!(service.parts.secret.is_none());
        let tenant = v.h.app.default_tenant();
        let buyer = Uuid::from_u128(BUYER);
        let tomorrow = Timestamp::now().date_utc().succ().unwrap().start_of_day_utc()
            + Duration::from_hours(10);
        let new = crate::voice::callbacks::NewCallback {
            client_id: "cb-fail".to_owned(),
            window_start: tomorrow,
            window_end: tomorrow + Duration::from_hours(1),
            phone_source: "account".to_owned(),
            recording_ack: false,
        };
        let failed =
            service.request_callback(&tenant, buyer, id.parse().unwrap(), new).await.unwrap_err();
        assert_eq!(failed.code(), "internal_error");
        // Còn đủ 5 / 5 lượt hôm nay.
        for _ in 0..5 {
            service.count_call(&tenant, buyer).await.unwrap();
        }
        assert!(service.count_call(&tenant, buyer).await.is_err());
    })
    .await
    .unwrap();
}

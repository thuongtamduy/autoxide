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

/// Tin vừa gửi (bản sao chưa có): gửi lại cùng `client_id` trả đúng tin đó (trước đây 500), thu hồi được ngay, báo vi
/// phạm được ngay, nhân viên đánh dấu đọc tới đúng tin đó được.
#[tokio::test]
async fn tin_vua_gui_gui_lai_thu_hoi_bao_va_danh_dau_doc() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let uri = format!("/me/threads/{id}/messages");
        let input = json!({"body": "Còn hàng không?", "client_id": "m-1"});
        let (status, first) = call(&h.app, "POST", &uri, "buyer", Some(input.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let (status, again) = call(&h.app, "POST", &uri, "buyer", Some(input)).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["data"]["id"], first["data"]["id"]);
        let message = first["data"]["id"].as_str().unwrap().to_owned();

        let read = json!({"message_id": message});
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/read"), "agent", Some(read)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let report = json!({"reason": "Spam", "message_id": message});
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/reports"), "agent", Some(report)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = call(
            &h.app,
            "POST",
            &format!("/me/threads/{id}/messages/{message}/recall"),
            "buyer",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

/// Cuộc vừa mở / vừa đóng mà bản sao chưa thấy: viết lần hai vào cuộc vừa mở (trước đây 404); viết sau khi người
/// mua vừa đóng thì mở cuộc mới (trước đây 409).
#[tokio::test]
async fn cuoc_vua_mo_va_vua_dong_khi_viet_tiep() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let input = |client: &str| json!({"body": "Hỏi", "client_id": client, "locale": "vi"});
        let (status, first) =
            call(&h.app, "POST", "/me/threads", "buyer", Some(input("c-1"))).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let (status, second) =
            call(&h.app, "POST", "/me/threads", "buyer", Some(input("c-2"))).await;
        assert_eq!(status, StatusCode::OK, "{second}");
        let opened = first["data"]["thread"]["id"].as_str().unwrap().to_owned();
        assert_eq!(second["data"]["thread"]["id"], opened.as_str());

        let (status, body) =
            call(&h.app, "POST", &format!("/me/threads/{opened}/close"), "buyer", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, third) =
            call(&h.app, "POST", "/me/threads", "buyer", Some(input("c-3"))).await;
        assert_eq!(status, StatusCode::CREATED, "{third}");
        assert_ne!(third["data"]["thread"]["id"], opened.as_str());
    })
    .await
    .unwrap();
}

/// Người mua vừa bị chặn (bản sao chưa thấy): không gửi thêm được tin nào.
#[tokio::test]
async fn nguoi_mua_vua_bi_chan_khong_gui_duoc() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let block = json!({"reason": "Quấy rối"});
        let (status, body) =
            call(&h.app, "PUT", &format!("/threads/{id}/block"), "agent", Some(block)).await;
        assert!(status.is_success(), "{status} {body}");
        let input = json!({"body": "Alo", "client_id": "m-blocked"});
        let (status, body) =
            call(&h.app, "POST", &format!("/me/threads/{id}/messages"), "buyer", Some(input)).await;
        assert_eq!(body["code"], "conversations.blocked", "{status} {body}");
    })
    .await
    .unwrap();
}

/// Báo cáo vừa được xử lý (bản sao còn thấy chưa xử lý): xử lý lần hai không ghi đè, không ghi event lần hai.
#[tokio::test]
async fn bao_cao_vua_xu_ly_khong_xu_ly_lan_hai() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let report = json!({"reason": "Spam"});
        let (status, made) =
            call(&h.app, "POST", &format!("/threads/{id}/reports"), "agent", Some(report)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let report_id = made["data"]["id"].as_str().unwrap().to_owned();
        test.freeze_reads(h.app.database()).await.unwrap();
        let uri = format!("/reports/{report_id}/resolve");
        let (status, first) = call(&h.app, "POST", &uri, "agent", None).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let (status, second) = call(&h.app, "POST", &uri, "agent2", None).await;
        assert_eq!(status, StatusCode::OK, "{second}");
        assert_eq!(second["data"]["resolved_by"], first["data"]["resolved_by"], "{second}");
        let resolved = autoxide_testkit::all_tenants(h.app.database())
            .read_latest()
            .sql("SELECT name FROM conversations_events WHERE name = :name")
            .bind("name", "conversations.report_resolved".to_owned())
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(resolved.len(), 1, "one event");
    })
    .await
    .unwrap();
}

/// Câu hỏi vừa gửi (bản sao chưa có): job trả lời tự động vẫn trả lời — trước đây nó tưởng hết việc.
#[tokio::test]
async fn tra_loi_tu_dong_thay_cau_hoi_vua_gui() {
    TestDatabase::run(async |test| {
        let h = harness_with(test, true, |builder| builder).await;
        let decision = autoxide_support::api::ReplyDecision::Send {
            text: "Shop mở cửa 8:00.".to_owned(),
            source: autoxide_support::api::AutoSource::Macro(Uuid::now_v7()),
        };
        *h.responder.decision.lock().unwrap() = Some(decision);
        test.freeze_reads(h.app.database()).await.unwrap();
        let id = start(&h.app, "buyer", "Mấy giờ mở cửa?").await;
        run_jobs(&h.app).await;
        run_jobs(&h.app).await;
        // GET đọc bản sao (chưa có cuộc): xem thẳng bản vừa commit.
        let rows = h
            .app
            .default_tenant()
            .db()
            .read_latest()
            .find::<crate::entity::message::Model>()
            .filter(crate::entity::message::Model::THREAD_ID.eq(id.parse::<Uuid>().unwrap()))
            .all()
            .await
            .unwrap();
        assert!(rows.iter().any(|row| row.auto_reply), "{rows:?}");
    })
    .await
    .unwrap();
}

/// Nhân viên trả lời đúng lúc bộ trả lời đang quyết: job không chen tin tự động vào sau tin của nhân viên.
#[tokio::test]
async fn tra_loi_tu_dong_khong_chen_sau_nhan_vien() {
    TestDatabase::run(async |test| {
        let h = harness_with(test, true, |builder| builder).await;
        let decision = autoxide_support::api::ReplyDecision::Send {
            text: "Shop mở cửa 8:00.".to_owned(),
            source: autoxide_support::api::AutoSource::Macro(Uuid::now_v7()),
        };
        *h.responder.decision.lock().unwrap() = Some(decision);
        let tenant = h.app.default_tenant();
        // Cuộc chưa có: đặt móc theo cuộc đầu tiên người mua mở.
        let id = start(&h.app, "buyer", "Chào").await;
        run_jobs(&h.app).await;
        *h.responder.agent_reply_during.lock().unwrap() = Some(id.parse().unwrap());
        let input = json!({"body": "Mấy giờ mở cửa?", "client_id": "q-2"});
        call(&h.app, "POST", &format!("/me/threads/{id}/messages"), "buyer", Some(input)).await;
        run_jobs(&h.app).await;
        run_jobs(&h.app).await;
        let rows = tenant
            .db()
            .read_latest()
            .find::<crate::entity::message::Model>()
            .filter(crate::entity::message::Model::THREAD_ID.eq(id.parse::<Uuid>().unwrap()))
            .order_asc(crate::entity::message::Model::ID)
            .all()
            .await
            .unwrap();
        let kinds: Vec<&str> = rows.iter().map(|row| row.author_kind.as_str()).collect();
        assert_eq!(kinds.last(), Some(&"agent"), "{kinds:?}");
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá ngay sau khi mở cuộc trò chuyện (bản sao chưa có cuộc): cuộc vẫn được ẩn danh hoá.
#[tokio::test]
async fn xoa_tai_khoan_ngay_sau_khi_mo_cuoc() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let id = start(&h.app, "buyer", "Xin chào").await;
        let event = Delivered::new(
            h.app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED,
            json!({"before": {"id": Uuid::from_u128(BUYER)}}),
        );
        service_of().handle(&event).await.unwrap();
        let row = h
            .app
            .default_tenant()
            .db()
            .read_latest()
            .find::<crate::entity::thread::Model>()
            .filter(crate::entity::thread::Model::ID.eq(id.parse::<Uuid>().unwrap()))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.customer_user_id, None);
    })
    .await
    .unwrap();
}

/// Nhân viên trả lời sau khi bản đọc đóng băng: job báo người mua vẫn thấy tin chưa đọc và báo.
#[tokio::test]
async fn bao_tin_chua_doc_thay_tin_vua_gui() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Hỏi").await;
        test.freeze_reads(h.app.database()).await.unwrap();
        reply(&h.app, "agent", &id, "Trả lời").await;
        due_now(&h.app).await;
        run_jobs(&h.app).await;
        run_jobs(&h.app).await;
        let to_buyer = h
            .notifier
            .sent()
            .iter()
            .filter(|sent| sent.kind == "conversations.shop_replied")
            .count();
        assert_eq!(to_buyer, 1);
    })
    .await
    .unwrap();
}

/// Báo cáo được người khác xử lý giữa lúc đọc (chưa xử lý) và lúc ghi: không ghi đè người xử lý, không ghi event lần
/// hai, trả bản của người kia.
#[tokio::test]
async fn xu_ly_bao_cao_dua_voi_nguoi_khac() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let report = json!({"reason": "Spam"});
        let (status, made) =
            call(&h.app, "POST", &format!("/threads/{id}/reports"), "agent", Some(report)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let report_id: Uuid = made["data"]["id"].as_str().unwrap().parse().unwrap();
        let tenant = h.app.default_tenant();
        // Bản lệnh xử lý vừa đọc: chưa xử lý.
        let before = tenant
            .db()
            .read_latest()
            .find::<crate::entity::report::Model>()
            .filter(crate::entity::report::Model::ID.eq(report_id))
            .one()
            .await
            .unwrap()
            .unwrap();
        let (status, first) =
            call(&h.app, "POST", &format!("/reports/{report_id}/resolve"), "agent", None).await;
        assert_eq!(status, StatusCode::OK, "{first}");

        let other = Principal::new(Uuid::from_u128(AGENT2), ["conversations.manage".to_owned()]);
        let after = service_of().mark_resolved(&tenant, &other, &before).await.unwrap();
        assert_eq!(after.resolved_by, Some(Uuid::from_u128(AGENT)));
        let resolved = autoxide_testkit::all_tenants(h.app.database())
            .read_latest()
            .sql("SELECT name FROM conversations_events WHERE name = :name")
            .bind("name", "conversations.report_resolved".to_owned())
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(resolved.len(), 1, "one event");
    })
    .await
    .unwrap();
}

/// Cuộc vừa mở (bản sao chưa có): nhân viên nhận được ngay, không 404.
#[tokio::test]
async fn nhan_cuoc_vua_mo() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let id = start(&h.app, "buyer", "Xin chào").await;
        let me = json!({"assignee_user_id": Uuid::from_u128(AGENT)});
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/assign"), "agent", Some(me)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

/// Câu hỏi vừa gửi (bản sao chưa có): bản nháp AI dựa trên nó.
#[tokio::test]
async fn ban_nhap_ai_thay_cau_hoi_vua_gui() {
    use autoxide_kernel::unstable::ai::TextModel;
    TestDatabase::run(async |test| {
        let seen = Arc::new(Mutex::new(String::new()));
        let record = seen.clone();
        let model = Arc::new(autoxide_testkit::ai::FakeTextModel::new(move |prompt| {
            *record.lock().unwrap() = format!("{:?}", prompt.input);
            Ok(json!({"reply": "Shop kiểm tra ngay."}))
        }));
        let h =
            harness_with(test, false, move |builder| builder.provide::<dyn TextModel>(model)).await;
        test.freeze_reads(h.app.database()).await.unwrap();
        let id = start(&h.app, "buyer", "Áo size M còn không?").await;
        let (status, drafted) =
            call(&h.app, "POST", &format!("/threads/{id}/suggest-reply"), "agent", None).await;
        assert_eq!(status, StatusCode::OK, "{drafted}");
        assert!(seen.lock().unwrap().contains("Áo size M còn không?"), "{}", seen.lock().unwrap());
    })
    .await
    .unwrap();
}

/// Nhân viên trả lời, và job trả lời tự động chạy đúng lúc tin của nhân viên đã chèn mà chưa commit: job phải chờ
/// (dòng cuộc trò chuyện đã khoá trước khi chèn) rồi thấy tin của nhân viên, không chen tin tự động vào sau. Kịch bản
/// chỉ tách bạch trên Postgres; trên SQLite hai lệnh ghi luôn nối tiếp nhau.
#[tokio::test]
async fn tra_loi_tu_dong_cho_tin_nhan_vien_chua_commit() {
    use crate::messages::NewMessage;
    use crate::pause::PAUSE;
    TestDatabase::run(async |test| {
        let h = harness_with(test, true, |builder| builder).await;
        let decision = autoxide_support::api::ReplyDecision::Send {
            text: "Shop mở cửa 8:00.".to_owned(),
            source: autoxide_support::api::AutoSource::Macro(Uuid::now_v7()),
        };
        *h.responder.decision.lock().unwrap() = Some(decision);
        let id = start(&h.app, "buyer", "Mấy giờ mở cửa?").await;
        let thread_id: Uuid = id.parse().unwrap();
        let tenant = h.app.default_tenant();
        let agent = Principal::new(
            Uuid::from_u128(AGENT),
            ["conversations.read".to_owned(), "conversations.reply".to_owned()],
        )
        .in_tenant(tenant.id());
        let pause = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        let service = service_of();
        let reply = NewMessage {
            body: "Mình trả lời đây".to_owned(),
            client_id: "agent-1".to_owned(),
            media_ids: Vec::new(),
        };
        let send = PAUSE.scope(
            pause.clone(),
            service.send(&tenant, crate::service::Viewer::Staff(&agent), thread_id, reply),
        );
        let race = async {
            // Tin của nhân viên đã chèn, transaction còn mở: chạy job trả lời tự động, cho nó thời gian chen vào.
            pause.0.notified().await;
            let worker = run_jobs(&h.app);
            tokio::pin!(worker);
            let raced =
                tokio::time::timeout(std::time::Duration::from_millis(500), &mut worker).await;
            pause.1.notify_one();
            if raced.is_err() {
                worker.await;
            }
        };
        let (sent, ()) = tokio::join!(send, race);
        sent.unwrap();
        run_jobs(&h.app).await;
        let rows = tenant
            .db()
            .read_latest()
            .find::<crate::entity::message::Model>()
            .filter(crate::entity::message::Model::THREAD_ID.eq(thread_id))
            .order_asc(crate::entity::message::Model::ID)
            .all()
            .await
            .unwrap();
        let kinds: Vec<&str> = rows.iter().map(|row| row.author_kind.as_str()).collect();
        assert_eq!(kinds, ["customer", "agent"], "no automatic reply after the agent's");
    })
    .await
    .unwrap();
}

//! Yêu cầu của chủ thể dữ liệu: hạn luật định, gia hạn, đóng, xuất dữ liệu, xoá tài khoản, nhắc hạn.

use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, BOB, app, events, purpose, rest};
use crate::api::Consents;

fn at(value: &Value) -> Timestamp {
    Timestamp::parse_rfc3339(value.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn chinh_chu_gui_nhan_su_xu_ly_gia_han_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "access", "details": "Please send me my data."});
        let (status, created) = rest(&app, "POST", "/me/requests", "ada", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let request = created["data"].clone();
        let id = request["id"].as_str().unwrap().to_owned();
        assert_eq!(
            (request["status"].as_str(), request["channel"].as_str()),
            (Some("received"), Some("self"))
        );
        // Nghị định 356/2025 Điều 5 khoản 3: thực hiện trong 10 ngày; phản hồi trong 2 ngày làm việc.
        let received = at(&request["received_at"]);
        assert_eq!(at(&request["due_at"]), received + Duration::from_days(10));
        let respond = at(&request["respond_by"]);
        assert!(
            respond >= received + Duration::from_days(2)
                && respond <= received + Duration::from_days(4)
        );
        assert_eq!(request["rule_version"], "2026-11-15");

        // Loại sai: 422 nêu các loại hợp lệ.
        let (status, problem) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "forget"}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"][0]["field"], "kind");

        let (_, mine) = rest(&app, "GET", "/me/requests", "ada", None).await;
        assert_eq!(mine["data"][0]["id"], id.as_str());
        let (status, _) = rest(&app, "GET", &format!("/me/requests/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::OK);
        // Người khác không thấy, kể cả qua đường của nhân sự khi không có quyền.
        let (status, problem) = rest(&app, "GET", &format!("/me/requests/{id}"), "bob", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.request_not_found"))
        );
        let (_, theirs) = rest(&app, "GET", "/me/requests", "bob", None).await;
        assert_eq!(theirs["data"], json!([]));
        for (who, code) in [("bob", "permission_denied"), ("branch", "org_out_of_scope")] {
            let (status, problem) = rest(&app, "GET", "/requests", who, None).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::FORBIDDEN, Some(code)),
                "{who}"
            );
            let (status, _) = rest(&app, "GET", &format!("/requests/{id}"), who, None).await;
            assert!(
                status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND,
                "{who}: {status}"
            );
            let (status, _) =
                rest(&app, "POST", &format!("/requests/{id}/export"), who, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}");
        }

        let (_, listed) = rest(&app, "GET", "/requests?status=received", "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        let (_, listed) = rest(&app, "GET", "/requests?status=completed", "dpo", None).await;
        assert_eq!(listed["data"], json!([]));
        let (status, _) = rest(&app, "GET", "/requests?status=bogus", "dpo", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, got) = rest(&app, "GET", &format!("/requests/{id}"), "dpo", None).await;
        assert_eq!(
            (status, got["data"]["details"].as_str()),
            (StatusCode::OK, Some("Please send me my data."))
        );

        let dpo = Uuid::from_u128(super::DPO);
        let change = json!({"assignee_id": dpo, "responded": true, "third_parties": true});
        let (status, updated) =
            rest(&app, "PATCH", &format!("/requests/{id}"), "dpo", Some(change)).await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["data"]["status"], "in_progress");
        assert!(updated["data"]["responded_at"].is_string());

        // Gia hạn: tối đa 10 ngày cho yêu cầu xem, một lần.
        let too_long = json!({"days": 11, "reason": "Large archive"});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{id}/extend"), "dpo", Some(too_long)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let extend = json!({"days": 5, "reason": "Large archive"});
        let (status, extended) =
            rest(&app, "POST", &format!("/requests/{id}/extend"), "dpo", Some(extend.clone()))
                .await;
        assert_eq!(status, StatusCode::OK, "{extended}");
        assert_eq!(at(&extended["data"]["due_at"]), received + Duration::from_days(15));
        let (status, problem) =
            rest(&app, "POST", &format!("/requests/{id}/extend"), "dpo", Some(extend)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.request_already_extended"))
        );

        // Xuất toàn bộ dữ liệu đòi permission riêng `privacy.requests.export` ở nút gốc.
        for (who, code) in [("clerk", "permission_denied"), ("half", "org_out_of_scope")] {
            let (status, problem) =
                rest(&app, "POST", &format!("/requests/{id}/export"), who, None).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::FORBIDDEN, Some(code)),
                "{who}"
            );
        }
        // Xuất dữ liệu của chủ thể: đúng bản xuất chung, có phần của module này.
        let (status, exported) =
            rest(&app, "POST", &format!("/requests/{id}/export"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK, "{exported}");
        assert_eq!(exported["data"]["modules"]["privacy"]["requests"][0]["kind"], "access");

        let close = json!({"outcome": "completed", "resolution": "Sent by email."});
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close.clone())).await;
        assert_eq!(
            (status, closed["data"]["status"].as_str()),
            (StatusCode::OK, Some("completed"))
        );
        let (status, problem) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.request_closed"))
        );
        let (status, problem) =
            rest(&app, "POST", &format!("/requests/{id}/export"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.request_closed"))
        );

        assert_eq!(
            events(app.database())
                .await
                .into_iter()
                .filter(|name| name != "privacy.request_deadline")
                .collect::<Vec<_>>(),
            [
                "privacy.request_submitted",
                "privacy.request_updated",
                "privacy.request_assigned",
                "privacy.request_updated",
                "privacy.request_outcome",
                "privacy.request_data_exported",
                "privacy.request_updated",
                "privacy.request_outcome",
            ]
        );
    })
    .await
    .unwrap();
}

/// Đóng yêu cầu rút đồng ý ghi luôn việc rút vào sổ; yêu cầu xoá có hạn 20 ngày (30 khi có bên thứ ba).
#[tokio::test]
async fn rut_dong_y_qua_yeu_cau_va_han_yeu_cau_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose_id = purpose(&app, "marketing.sms").await["id"].as_str().unwrap().to_owned();
        let grant = json!({"granted": true, "notice_version": 1});
        rest(&app, "PUT", &format!("/me/consents/{purpose_id}"), "ada", Some(grant)).await;

        let ada = Uuid::from_u128(ADA);
        // Nhân sự ghi yêu cầu nhận bằng thư hôm qua: hạn tính từ lúc nhận.
        let yesterday = Timestamp::now() - Duration::from_days(1);
        let body = json!({
            "user_id": ada, "kind": "withdraw_consent", "purpose_id": purpose_id,
            "channel": "paper", "received_at": yesterday,
        });
        let (status, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(at(&created["data"]["due_at"]), at(&created["data"]["received_at"]) + Duration::from_days(15));
        // Thời điểm ở tương lai: 422.
        let future = json!({"user_id": ada, "kind": "object", "channel": "email", "received_at": Timestamp::now() + Duration::from_days(2)});
        let (status, _) = rest(&app, "POST", "/requests", "dpo", Some(future)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let close = json!({"outcome": "completed", "resolution": "Withdrawn."});
        let (status, _) = rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK);
        let consents = app.api::<dyn Consents>().unwrap();
        assert!(!consents.has_consent(&app.default_tenant(), ada, "marketing.sms").await.unwrap());
        let (_, history) = rest(&app, "GET", "/me/consents/history", "ada", None).await;
        assert_eq!(history["data"][0]["channel"], "request");

        let (_, deletion) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "delete"}))).await;
        let deletion = deletion["data"].clone();
        let received = at(&deletion["received_at"]);
        assert_eq!(at(&deletion["due_at"]), received + Duration::from_days(20));
        let uri = format!("/requests/{}", deletion["id"].as_str().unwrap());
        let (_, updated) = rest(&app, "PATCH", &uri, "dpo", Some(json!({"third_parties": true}))).await;
        assert_eq!(at(&updated["data"]["due_at"]), received + Duration::from_days(30));
        let (status, problem) = rest(&app, "POST", &format!("{uri}/export"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.request_kind_mismatch"))
        );
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá (qua đúng đường xoá tài khoản): nội dung tự do bị xoá ngay, yêu cầu xoá đóng lại khi mọi module dọn xong,
/// trạng thái đồng ý bỏ đi; sổ đồng ý giữ. Nhận lại event cũng không sao. Người khác không bị đụng.
#[tokio::test]
async fn xoa_tai_khoan_dong_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose_id = purpose(&app, "profiling").await["id"].as_str().unwrap().to_owned();
        for who in ["ada", "bob"] {
            let grant = json!({"granted": true, "notice_version": 1});
            rest(&app, "PUT", &format!("/me/consents/{purpose_id}"), who, Some(grant)).await;
            let body = json!({"kind": "delete", "details": format!("delete {who}")});
            rest(&app, "POST", "/me/requests", who, Some(body)).await;
        }
        let service = crate::service::PrivacyService::new(
            Outbox::standalone("privacy", crate::events::all()),
            crate::rules::Rules::vietnam().unwrap(),
            crate::service::KernelParts {
                accounts: None,
                export: app.modules().personal_data(),
                processors: Default::default(),
                retention: Default::default(),
                secrets: app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
                jobs: autoxide_kernel::job::JobQueue::new("privacy"),
                links: Default::default(),
            },
        );
        let deleted = Delivered::new(
            app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        service.handle(&deleted).await.unwrap();
        service.handle(&deleted).await.unwrap();

        let ada = Uuid::from_u128(ADA);
        let (_, requests) =
            rest(&app, "GET", &format!("/requests?user_id={ada}"), "dpo", None).await;
        let request = &requests["data"][0];
        assert_eq!(
            (request["status"].as_str(), request["details"].as_str()),
            (Some("received"), Some("")),
            "các module khác chưa chắc đã dọn"
        );
        while app.run_jobs().await.unwrap() > 0 {}
        let (_, requests) =
            rest(&app, "GET", &format!("/requests?user_id={ada}"), "dpo", None).await;
        assert_eq!(requests["data"][0]["status"], "completed", "{requests}");
        assert!(requests["data"][0]["closed_at"].is_string());
        let (_, states) = rest(&app, "GET", &format!("/users/{ada}/consents"), "dpo", None).await;
        assert_eq!(states["data"], json!([]));
        let (_, history) =
            rest(&app, "GET", &format!("/users/{ada}/consents/history"), "dpo", None).await;
        assert_eq!(history["data"].as_array().unwrap().len(), 1);

        let bob = Uuid::from_u128(BOB);
        let (_, requests) =
            rest(&app, "GET", &format!("/requests?user_id={bob}"), "dpo", None).await;
        assert_eq!(requests["data"][0]["status"], "received");
        assert_eq!(requests["data"][0]["details"], "delete bob");
        let consents = app.api::<dyn Consents>().unwrap();
        assert!(consents.has_consent(&app.default_tenant(), bob, "profiling").await.unwrap());
    })
    .await
    .unwrap();
}

/// Yêu cầu ghi trễ đã quá cả hạn phản hồi và hạn thực hiện: job nhắc ghi event `privacy.request_deadline` cho mỗi hạn, một lần.
#[tokio::test]
async fn nhac_han_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let late = Timestamp::now() - Duration::from_days(12);
        let body = json!({"user_id": Uuid::from_u128(ADA), "kind": "rectify", "channel": "email", "received_at": late});
        let (status, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        while app.run_jobs().await.unwrap() > 0 {}
        let reminders = |names: Vec<String>| names.iter().filter(|name| *name == "privacy.request_deadline").count();
        assert_eq!(reminders(events(app.database()).await), 2);
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(reminders(events(app.database()).await), 2);
    })
    .await
    .unwrap();
}

/// Dù nhận vào lúc nào trong tuần: không nhắc lúc vừa nhận; nhắc một lần trước hạn phản hồi, khi còn không quá nửa thời hạn, rồi một lần lúc
/// quá hạn.
#[tokio::test]
async fn nhac_truoc_han_phan_hoi_khong_ngay_luc_nhan() {
    TestDatabase::run_at(autoxide_testkit::edge_instants(), async |test| {
        let app = app(test).await;
        let start = Timestamp::now();
        let body = json!({"kind": "access", "details": "Please."});
        let (status, created) = rest(&app, "POST", "/me/requests", "ada", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let due =
            Timestamp::parse_rfc3339(created["data"]["respond_by"].as_str().unwrap()).unwrap();
        let reminders = async || {
            while app.run_jobs().await.unwrap() > 0 {}
            events(app.database())
                .await
                .iter()
                .filter(|name| *name == "privacy.request_deadline")
                .count()
        };
        assert_eq!(reminders().await, 0, "vừa nhận");
        let half = Duration::from_secs((due.as_unix_seconds() - start.as_unix_seconds()) / 2);
        app.clock().advance(half - Duration::from_hours(2));
        assert_eq!(reminders().await, 0, "chưa tới nửa thời hạn");
        // Còn 47 giờ, hay còn chưa tới nửa thời hạn (hạn hai ngày): đã nhắc.
        let near = half.min(Duration::from_hours(47)) - Duration::from_hours(1);
        let left = (due - near).as_unix_seconds() - Timestamp::now().as_unix_seconds();
        app.clock().advance(Duration::from_secs(left));
        assert_eq!(reminders().await, 1, "sắp tới hạn");
        app.clock().advance(near - Duration::from_hours(3));
        assert_eq!(reminders().await, 1, "chỉ một lần");
        app.clock().advance(Duration::from_hours(5));
        assert_eq!(reminders().await, 2, "quá hạn");
    })
    .await
    .unwrap();
}

/// Thôi có bên thứ ba làm hạn thực hiện lùi về trước, có khi đã qua: vẫn được nhắc.
#[tokio::test]
async fn han_bi_rut_ngan_ve_qua_khu_van_duoc_nhac() {
    for responded in [true, false] {
        shortened_deadline_is_announced(responded).await;
    }
}

async fn shortened_deadline_is_announced(responded: bool) {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"user_id": Uuid::from_u128(ADA), "kind": "delete", "channel": "paper", "details": "Please."});
        let (_, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        let path = format!("/requests/{}", created["data"]["id"].as_str().unwrap());
        let mut change = json!({"third_parties": true});
        if responded {
            change["responded"] = json!(true);
        }
        let (status, body) = rest(&app, "PATCH", &path, "dpo", Some(change)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Hạn được nhắc, theo thứ tự.
        let announced = async || {
            while app.run_jobs().await.unwrap() > 0 {}
            let read = autoxide_testkit::all_tenants(app.database());
            let sql = "SELECT payload FROM privacy_events WHERE name = 'privacy.request_deadline' ORDER BY id";
            let rows: Vec<(String,)> = read.read_latest().sql(sql).all().await.unwrap();
            let due = |text: &str| {
                let payload: Value = serde_json::from_str(text).unwrap();
                Timestamp::parse_rfc3339(payload["due_at"].as_str().unwrap()).unwrap()
            };
            rows.iter().map(|(payload,)| due(payload)).collect::<Vec<_>>()
        };
        // Hạn 30 ngày; ngày 25 thành 20 ngày.
        for _ in 0..25 {
            app.clock().advance(Duration::from_days(1));
            announced().await;
        }
        let before = announced().await;
        // Chưa phản hồi: đã nhắc hạn phản hồi hai lần (sắp tới, quá hạn).
        assert_eq!(before.len(), if responded { 0 } else { 2 });
        let (status, body) =
            rest(&app, "PATCH", &path, "dpo", Some(json!({"third_parties": false}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let due = Timestamp::parse_rfc3339(body["data"]["due_at"].as_str().unwrap()).unwrap();
        assert!(due < Timestamp::now());
        app.clock().advance(Duration::from_hours(2));
        assert_eq!(announced().await[before.len()..], [due], "nêu đúng hạn thực hiện");
        app.clock().advance(Duration::from_days(2));
        assert_eq!(announced().await.len(), before.len() + 1, "một lần");
    })
    .await
    .unwrap();
}

/// Tool MCP của yêu cầu gọi cùng service; người thường không thấy tool của nhân sự.
#[tokio::test]
async fn tool_mcp_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let names: Vec<String> =
            ada.list_all_tools().await.unwrap().iter().map(|tool| tool.name.to_string()).collect();
        assert!(names.contains(&"privacy.submit_my_request".to_owned()));
        assert!(!names.contains(&"privacy.list_requests".to_owned()), "{names:?}");
        let made = ada.call_tool(tool("privacy.submit_my_request", json!({"kind": "object"}))).await.unwrap();
        let id = made.structured_content.unwrap()["data"]["id"].as_str().unwrap().to_owned();
        let mine = ada.call_tool(tool("privacy.list_my_requests", json!({}))).await.unwrap();
        assert_eq!(mine.structured_content.unwrap()["data"][0]["id"], id.as_str());
        ada.cancel().await.unwrap();

        let dpo = app.mcp("dpo").await.unwrap();
        let listed = dpo.call_tool(tool("privacy.list_requests", json!({"status": "received"}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"][0]["id"], id.as_str());
        let close = json!({"id": id, "outcome": "rejected", "resolution": "Processing is required by law.", "refusal_basis": "legal_obligation"});
        let closed = dpo.call_tool(tool("privacy.close_request", close)).await.unwrap();
        assert_eq!(closed.structured_content.unwrap()["data"]["status"], "rejected");
        dpo.cancel().await.unwrap();

        // Có tool nhưng permission chỉ ở một nhánh: service vẫn từ chối như REST.
        let branch = app.mcp("branch").await.unwrap();
        let refused = branch.call_tool(tool("privacy.list_requests", json!({}))).await.unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "org_out_of_scope");
        branch.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Nhiều lệnh gia hạn cùng lúc: đúng một lệnh thành công (dòng bị khoá trong transaction ghi) — trên cả hai database.
#[tokio::test]
async fn gia_han_dong_thoi_chi_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "delete"}))).await;
        let uri = format!("/requests/{}/extend", created["data"]["id"].as_str().unwrap());
        let calls = (0..6).map(|_| {
            let body = json!({"days": 3, "reason": "Several systems"});
            rest(&app, "POST", &uri, "dpo", Some(body))
        });
        let answers = futures_join(calls).await;
        let ok = answers.iter().filter(|(status, _)| *status == StatusCode::OK).count();
        assert_eq!(ok, 1, "{answers:?}");
        assert!(answers.iter().all(|(status, problem)| *status == StatusCode::OK
            || problem["code"] == "privacy.request_already_extended"));
    })
    .await
    .unwrap();
}

/// Chờ mọi future cùng lúc (không thêm thư viện: `tokio::spawn` không dùng được vì future mượn `app`).
pub(super) async fn futures_join<F: std::future::Future>(
    futures: impl IntoIterator<Item = F>,
) -> Vec<F::Output> {
    let mut pinned: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut results: Vec<Option<F::Output>> = pinned.iter().map(|_| None).collect();
    std::future::poll_fn(|context| {
        let mut pending = false;
        for (future, result) in pinned.iter_mut().zip(results.iter_mut()) {
            if result.is_none() {
                match future.as_mut().poll(context) {
                    std::task::Poll::Ready(value) => *result = Some(value),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
    })
    .await;
    results.into_iter().flatten().collect()
}

/// Không lùi hạn của yêu cầu đã quá hạn (gia hạn, bật bên thứ ba); sửa yêu cầu không làm mất lời nhắc đang chờ.
#[tokio::test]
async fn khong_lui_han_khi_da_qua_han_va_giu_loi_nhac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let late = Timestamp::now() - Duration::from_days(16);
        let body = json!({"user_id": Uuid::from_u128(ADA), "kind": "object", "channel": "email", "received_at": late});
        let (_, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let extend = json!({"days": 5, "reason": "late"});
        let (status, problem) = rest(&app, "POST", &format!("/requests/{id}/extend"), "dpo", Some(extend)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.request_overdue")));
        let flag = json!({"third_parties": true});
        let (status, problem) = rest(&app, "PATCH", &format!("/requests/{id}"), "dpo", Some(flag)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.request_overdue")));
        // Giao người xử lý trước khi job chạy: lời nhắc quá hạn vẫn đi.
        let assign = json!({"assignee_id": Uuid::from_u128(super::DPO)});
        let (status, _) = rest(&app, "PATCH", &format!("/requests/{id}"), "dpo", Some(assign)).await;
        assert_eq!(status, StatusCode::OK);
        while app.run_jobs().await.unwrap() > 0 {}
        let reminders = events(app.database()).await.into_iter().filter(|name| name == "privacy.request_deadline").count();
        assert_eq!(reminders, 2, "hạn phản hồi và hạn thực hiện");
    })
    .await
    .unwrap();
}

/// Xoá tài khoản: yêu cầu khác loại `delete` còn mở bị huỷ (`cancelled`), không ghi là đã làm.
#[tokio::test]
async fn xoa_tai_khoan_huy_yeu_cau_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        rest(
            &app,
            "POST",
            "/me/requests",
            "ada",
            Some(json!({"kind": "rectify", "details": "My name"})),
        )
        .await;
        let service = crate::service::PrivacyService::new(
            Outbox::standalone("privacy", crate::events::all()),
            crate::rules::Rules::vietnam().unwrap(),
            crate::service::KernelParts {
                accounts: None,
                export: app.modules().personal_data(),
                processors: Default::default(),
                retention: Default::default(),
                secrets: app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
                jobs: autoxide_kernel::job::JobQueue::new("privacy"),
                links: Default::default(),
            },
        );
        service
            .forget_user(&app.default_tenant(), Uuid::from_u128(ADA), Uuid::now_v7())
            .await
            .unwrap();
        let (_, listed) = rest(&app, "GET", "/requests?status=cancelled", "dpo", None).await;
        assert_eq!(listed["data"][0]["kind"], "rectify");
        assert_eq!(listed["data"][0]["details"], "");
    })
    .await
    .unwrap();
}

/// Bản cho chủ thể (đường `/me/…`, và đường nhân sự khi người gọi chỉ giữ quyền đọc ở một nhánh) không nêu nhân sự nào.
#[tokio::test]
async fn chu_the_khong_thay_id_nhan_su() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "delete", "details": "Delete part of it."});
        let (_, made) = rest(&app, "POST", "/me/requests", "branch", Some(body)).await;
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        let dpo = Uuid::from_u128(super::DPO).to_string();
        let assign = json!({"assignee_id": dpo});
        rest(&app, "PATCH", &format!("/requests/{id}"), "dpo", Some(assign)).await;
        let close = json!({"outcome": "completed", "resolution": "Done."});
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        assert_eq!(closed["data"]["evidence"]["confirmed"]["by"], dpo, "{closed}");
        for uri in [format!("/me/requests/{id}"), format!("/requests/{id}")] {
            let (status, own) = rest(&app, "GET", &uri, "branch", None).await;
            assert_eq!(status, StatusCode::OK, "{own}");
            assert!(own["data"]["evidence"]["confirmed"]["checked_at"].is_string(), "{own}");
            assert!(!own.to_string().contains(&dpo), "{uri}: {own}");
        }
        let (_, staff) = rest(&app, "GET", &format!("/requests/{id}"), "dpo", None).await;
        assert_eq!(staff["data"]["assignee_id"], dpo, "{staff}");
    })
    .await
    .unwrap();
}

//! Khoá chống trùng không làm lộ ai là quản trị viên, hay ai đã nhận tin với một khoá: kết quả của một yêu cầu chỉ
//! phụ thuộc vào tin trước đó của CHÍNH cách chọn người nhận đó (cùng loại, cùng người nhận, cùng khoá). Trước khi sửa,
//! `tenant_admins` với khoá `K` ghi cho mỗi quản trị viên khoá `K:<id>` — người gọi gửi `user_id = X` với khoá `K:X`
//! nhận lại tin cũ (không gửi) đúng khi X là quản trị viên; và gửi `user_id = X` với khoá `K:X` trước thì quản trị viên
//! X bị bỏ khỏi lần gửi `tenant_admins` sau. Cả SQLite và Postgres.

use super::*;

const ADMIN: Uuid = Uuid::from_u128(1);
const ALICE: Uuid = Uuid::from_u128(2);

fn body(recipient: Value, key: &str) -> Value {
    json!({"kind": SHIPPED.key(), "recipient": recipient, "params": {"code": "DH001"}, "dedupe_key": key})
}

/// ID các tin của một lần gửi. Gửi `tenant_admins` trả kết quả rỗng (không lộ số quản trị viên), nên tin của nó tìm
/// qua nhật ký gửi (`notifications.messages.read`) theo loại và khoá `~admins:<khoá>`.
async fn send(fx: &Fixture, recipient: Value, key: &str) -> Vec<Uuid> {
    let admins = recipient == json!({"tenant_admins": true});
    let (status, answer) =
        call(&fx.app, "POST", "/messages", "admin", Some(body(recipient, key))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut ids: Vec<Uuid> = if admins {
        assert_eq!(answer["data"], json!({"message_ids": [], "skipped": []}), "{answer}");
        logged(fx, &format!("~admins:{key}")).await.into_iter().map(|row| row.0).collect()
    } else {
        serde_json::from_value(answer["data"]["message_ids"].clone()).unwrap()
    };
    ids.sort();
    ids
}

/// (ID, trạng thái, lý do bỏ) của các tin mang khoá `dedupe_key`, tìm qua `GET /messages?kind=…` như người có
/// `notifications.messages.read`.
async fn logged(fx: &Fixture, dedupe_key: &str) -> Vec<(Uuid, String, String)> {
    let uri = format!("/messages?kind={}&limit=200", SHIPPED.key());
    let (status, page) = call(&fx.app, "GET", &uri, "admin", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["dedupe_key"] == dedupe_key)
        .map(|row| {
            (
                serde_json::from_value(row["id"].clone()).unwrap(),
                row["status"].as_str().unwrap().to_owned(),
                row["skip_reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// Gửi cho quản trị viên rồi dò `user_id` với khoá `K:<id>`: quản trị viên và người thường cùng nhận tin mới.
#[tokio::test]
async fn khoa_cua_tenant_admins_khong_do_duoc_bang_user_id() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let admins = send(&fx, json!({"tenant_admins": true}), "k").await;
        assert_eq!(admins.len(), 2, "email + hộp thư của quản trị viên");
        let probe_admin = send(&fx, json!({"user_id": ADMIN}), &format!("k:{ADMIN}")).await;
        let probe_alice = send(&fx, json!({"user_id": ALICE}), &format!("k:{ALICE}")).await;
        assert_eq!(probe_admin.len(), 2, "{probe_admin:?}");
        assert_eq!(probe_alice.len(), 2, "{probe_alice:?}");
        assert!(
            probe_admin.iter().all(|id| !admins.contains(id)),
            "dò được quản trị viên: trả lại tin cũ"
        );
        run_jobs(&fx.app).await;
        let to_admin =
            fx.mails.sent().into_iter().filter(|mail| mail.to_user == Some(ADMIN)).count();
        assert_eq!(to_admin, 2, "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

/// Chiều ngược lại: tin `user_id` gửi trước không làm quản trị viên lỡ lần gửi `tenant_admins` (kết quả của lần gửi đó
/// không lộ ai đã nhận khoá nào).
#[tokio::test]
async fn tin_user_id_truoc_khong_chan_tenant_admins() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let first = send(&fx, json!({"user_id": ADMIN}), &format!("k:{ADMIN}")).await;
        let admins = send(&fx, json!({"tenant_admins": true}), "k").await;
        assert_eq!(admins.len(), 2, "{admins:?}");
        assert!(admins.iter().all(|id| !first.contains(id)), "quản trị viên bị coi là đã nhận");
        // Cùng khoá, cùng cách chọn: gọi lại không gửi trùng.
        assert_eq!(send(&fx, json!({"tenant_admins": true}), "k").await, admins);
        assert_eq!(send(&fx, json!({"user_id": ADMIN}), &format!("k:{ADMIN}")).await, first);
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 2, "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

/// Cùng khoá, người nhận khác (người dùng, email, quản trị viên): mỗi người một tin, không ai nhận lại tin của người
/// khác; gọi lại từng yêu cầu trả đúng tin của nó.
#[tokio::test]
async fn cung_khoa_nguoi_nhan_khac_doc_lap() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let alice = send(&fx, json!({"user_id": ALICE}), "same").await;
        let raw = send(&fx, json!({"email": "client@example.com"}), "same").await;
        let admin = send(&fx, json!({"user_id": ADMIN}), "same").await;
        let admins = send(&fx, json!({"tenant_admins": true}), "same").await;
        let all = [&alice, &raw, &admin, &admins];
        for (i, one) in all.iter().enumerate() {
            assert!(!one.is_empty());
            for other in &all[i + 1..] {
                assert!(one.iter().all(|id| !other.contains(id)), "{all:?}");
            }
        }
        // Email viết hoa khác vẫn là cùng người nhận.
        assert_eq!(send(&fx, json!({"email": " Client@Example.com"}), "same").await, raw);
        assert_eq!(send(&fx, json!({"user_id": ALICE}), "same").await, alice);
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 4, "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

/// Email gửi tay (`POST /messages/email`) và MCP đi cùng không gian khoá: không dò được quản trị viên.
#[tokio::test]
async fn email_gui_tay_va_mcp_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let admins = send(&fx, json!({"tenant_admins": true}), "m").await;
        let manual = json!({"kind": SHIPPED.key(), "recipient": {"user_id": ADMIN}, "params": {"code": "A"}, "dedupe_key": format!("m:{ADMIN}")});
        let (status, answer) = call(&fx.app, "POST", "/messages/email", "admin", Some(manual)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let ids: Vec<Uuid> = serde_json::from_value(answer["data"]["message_ids"].clone()).unwrap();
        assert_eq!(ids.len(), 1, "{answer}");
        assert!(!admins.contains(&ids[0]), "{answer}");
        let client = fx.app.mcp("admin").await.unwrap();
        for (tool, key) in [("notifications.send_notification", "m2"), ("notifications.send_notification_email", "m3")] {
            let _ = send(&fx, json!({"tenant_admins": true}), key).await;
            let input = json!({"kind": SHIPPED.key(), "user_id": ADMIN, "dedupe_key": format!("{key}:{ADMIN}")});
            let answer = client.call_tool(autoxide_testkit::tool(tool, input)).await.unwrap();
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
        }
        run_jobs(&fx.app).await;
        // m (2 lần: tenant_admins + gửi tay), m2 (2), m3 (2).
        let to_admin = fx.mails.sent().into_iter().filter(|mail| mail.to_user == Some(ADMIN)).count();
        assert_eq!(to_admin, 6, "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

/// Đồng thời: nhiều lần gửi cùng khoá tới nhiều cách chọn người nhận cùng lúc — mỗi cách chọn đúng một bộ tin, mọi lần
/// gọi của nó trả cùng bộ, mỗi người đúng một mail cho mỗi cách chọn.
#[tokio::test]
async fn dong_thoi_cung_khoa_nhieu_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let recipients = [
            json!({"user_id": ALICE}),
            json!({"user_id": ADMIN}),
            json!({"tenant_admins": true}),
            json!({"email": "client@example.com"}),
        ];
        let calls = (0..6).flat_map(|_| recipients.iter().cloned()).map(|recipient| {
            let fx = &fx;
            async move { (recipient.clone(), send(fx, recipient, "race").await) }
        });
        let results = futures_util::future::join_all(calls).await;
        let mut seen: Vec<Vec<Uuid>> = Vec::new();
        for recipient in &recipients {
            let sets: Vec<&Vec<Uuid>> =
                results.iter().filter(|(r, _)| r == recipient).map(|(_, ids)| ids).collect();
            assert_eq!(sets.len(), 6);
            assert!(sets.iter().all(|ids| *ids == sets[0]), "{recipient}: {sets:?}");
            assert!(!sets[0].is_empty());
            assert!(seen.iter().all(|other| sets[0].iter().all(|id| !other.contains(id))));
            seen.push(sets[0].clone());
        }
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 4, "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

/// Người chỉ có `notifications.send` không gửi lại được tin (kết quả là cả dòng nhật ký: người nhận, địa chỉ): gửi
/// `tenant_admins` rồi gửi lại từng tin không lộ ai là quản trị viên. REST và MCP.
#[tokio::test]
async fn gui_lai_can_quyen_doc_nhat_ky() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let (status, answer) = call(
            &fx.app,
            "POST",
            "/messages",
            "sender",
            Some(body(json!({"tenant_admins": true}), "r")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["data"]["message_ids"], json!([]), "{answer}");
        let id = logged(&fx, "~admins:r").await[0].0;
        let (status, problem) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "sender", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "permission_denied", "{problem}");
        assert!(!problem.to_string().contains("admin@example.com"), "{problem}");
        let client = fx.app.mcp("sender").await.unwrap();
        // Tool khai `also_requires(messages.read)`: người chỉ có `send` không thấy nó trong `tools/list`; người có đủ thấy,
        // và mô tả nêu permission cần thêm.
        let listed = |tools: Vec<autoxide_testkit::mcp::Tool>| {
            tools.into_iter().find(|tool| tool.name == "notifications.retry_message")
        };
        assert!(listed(client.list_all_tools().await.unwrap()).is_none());
        let admin = fx.app.mcp("admin").await.unwrap();
        let shown = listed(admin.list_all_tools().await.unwrap()).unwrap();
        let description = shown.description.unwrap_or_default();
        assert!(
            description.contains("Also requires `notifications.messages.read`."),
            "{description}"
        );
        let answer = client
            .call_tool(autoxide_testkit::tool("notifications.retry_message", json!({"id": id})))
            .await;
        assert!(
            answer.as_ref().is_err() || answer.as_ref().unwrap().is_error == Some(true),
            "{answer:?}"
        );
        assert!(!format!("{answer:?}").contains("admin@example.com"), "{answer:?}");
        let (status, _) =
            call(&fx.app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Giới hạn mỗi giờ không dò được: lần gửi `tenant_admins` đếm ở ngăn riêng, nên gửi cho quản trị viên tới trần rồi gửi
/// `user_id = X` không làm X bị `throttled` (và ngược lại).
#[tokio::test]
async fn gioi_han_moi_gio_khong_do_duoc_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let fx = fixture_with(test, "2").await;
        let skipped = |answer: &Value| answer["data"]["skipped"].to_string();
        let throttled = async |key: &str| {
            logged(&fx, &format!("~admins:{key}")).await.iter().any(|row| row.2 == "throttled")
        };
        for key in ["t1", "t2"] {
            let _ = send(&fx, json!({"tenant_admins": true}), key).await;
            assert!(!throttled(key).await, "{key}");
        }
        let (_, admin) = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(body(json!({"user_id": ADMIN}), "u1")),
        )
        .await;
        let (_, alice) = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(body(json!({"user_id": ALICE}), "u1")),
        )
        .await;
        assert_eq!(skipped(&admin), skipped(&alice), "{admin} / {alice}");
        assert!(!skipped(&admin).contains("throttled"), "{admin}");
        // Ngược lại: X tới trần bằng tin gửi thẳng, lần gửi cho quản trị viên không lộ ai đã tới trần.
        let _ = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(body(json!({"user_id": ADMIN}), "u2")),
        )
        .await;
        let (_, over) = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(body(json!({"user_id": ADMIN}), "u3")),
        )
        .await;
        assert!(skipped(&over).contains("throttled"), "trần vẫn áp cho gửi thẳng: {over}");
        let _ = send(&fx, json!({"tenant_admins": true}), "t3").await;
        assert!(throttled("t3").await, "ngăn riêng của tenant_admins cũng có trần");
    })
    .await
    .unwrap();
}

/// Số điện thoại viết khác nhau là cùng người nhận; khoá `~admins:…` người gọi không đặt được; cột `recipient_key`
/// không giữ địa chỉ (không bị dọn theo hạn lưu như `address`).
#[tokio::test]
async fn khoa_nguoi_nhan_chuan_hoa_va_khong_giu_dia_chi() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let _ = send(&fx, json!({"phone": "0084912345678"}), "ph").await;
        let _ = send(&fx, json!({"phone": "+84 912 345 678"}), "ph").await;
        let _ = send(&fx, json!({"email": "Client@Example.com"}), "ph").await;
        let rows = all_tenants(fx.app.database())
            .read_latest()
            .find::<crate::entity::Message>()
            .filter(crate::entity::Message::DEDUPE_KEY.eq("ph".to_owned()))
            .all()
            .await
            .unwrap();
        let phones = rows.iter().filter(|row| row.recipient_key.starts_with("phone:")).count();
        assert_eq!(phones, SHIPPED.channels.len(), "{rows:?}");
        assert!(
            rows.iter()
                // Cả chuỗi số (khoá là hex: một mẩu ngắn như "912" có thể trùng tình cờ).
                .all(|row| !row.recipient_key.contains("example")
                    && !row.recipient_key.contains("912345678")),
            "{rows:?}"
        );
        // Số viết dạng trong nước: máy chủ không đặt mã nước (`AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE`) thì không đoán.
        let (status, problem) = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(body(json!({"phone": "0912345678"}), "national")),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert!(problem.to_string().contains("recipient.phone"), "{problem}");
        let (status, problem) = call(
            &fx.app,
            "POST",
            "/messages",
            "admin",
            Some(body(json!({"user_id": ADMIN}), "~admins:k")),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert!(problem.to_string().contains("reserved"), "{problem}");
    })
    .await
    .unwrap();
}

/// Gửi `tenant_admins` không lộ số quản trị viên hay ID tin của họ: REST và tool MCP trả kết quả rỗng cho người chỉ có
/// `notifications.send`, kể cả khi gọi lại cùng khoá; tin vẫn được ghi, người có `notifications.messages.read` tìm thấy
/// qua nhật ký gửi.
#[tokio::test]
async fn gui_tenant_admins_khong_lo_so_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let empty = json!({"message_ids": [], "skipped": []});
        for _ in 0..2 {
            let (status, answer) = call(
                &fx.app,
                "POST",
                "/messages",
                "sender",
                Some(body(json!({"tenant_admins": true}), "hidden")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(answer["data"], empty, "{answer}");
        }
        let client = fx.app.mcp("sender").await.unwrap();
        let input =
            json!({"kind": SHIPPED.key(), "tenant_admins": true, "dedupe_key": "hidden-mcp"});
        let answer = client
            .call_tool(autoxide_testkit::tool("notifications.send_notification", input))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(answer.structured_content, Some(json!({"data": empty})), "{answer:?}");
        // Tin vẫn được ghi (một bộ cho mỗi lần gửi, không trùng khi gọi lại) và gửi tới quản trị viên.
        let rest = logged(&fx, "~admins:hidden").await;
        let mcp = logged(&fx, "~admins:hidden-mcp").await;
        assert_eq!(rest.len(), SHIPPED.channels.len(), "{rest:?}");
        assert_eq!(mcp.len(), SHIPPED.channels.len(), "{mcp:?}");
        run_jobs(&fx.app).await;
        let to_admin =
            fx.mails.sent().into_iter().filter(|mail| mail.to_user == Some(ADMIN)).count();
        assert_eq!(to_admin, 2, "{:?}", fx.mails.sent());
    })
    .await
    .unwrap();
}

/// Số dạng trong nước chỉ đọc được khi máy chủ đặt mã nước; số quốc tế luôn đọc được, cùng một dạng E.164.
#[test]
fn so_trong_nuoc_can_ma_nuoc_cau_hinh() {
    use crate::recipients::parse_phone;
    assert_eq!(parse_phone("0912 345 678", None), None);
    assert_eq!(parse_phone("912345678901", None), None);
    for raw in ["+84 912 345 678", "0084912345678"] {
        assert_eq!(parse_phone(raw, None).unwrap().as_str(), "+84912345678", "{raw}");
    }
    assert_eq!(parse_phone("0912 345 678", Some("84")).unwrap().as_str(), "+84912345678");
    assert_eq!(parse_phone("020 7946 0958", Some("44")).unwrap().as_str(), "+442079460958");
}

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

async fn send(fx: &Fixture, recipient: Value, key: &str) -> Vec<Uuid> {
    let (status, answer) =
        call(&fx.app, "POST", "/messages", "admin", Some(body(recipient, key))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let mut ids: Vec<Uuid> = serde_json::from_value(answer["data"]["message_ids"].clone()).unwrap();
    ids.sort();
    ids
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

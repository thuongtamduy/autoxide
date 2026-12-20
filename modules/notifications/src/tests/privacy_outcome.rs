//! Tin của `privacy.request_outcome` (gia hạn / đóng yêu cầu của chủ thể: báo chính người đó, không lộ chữ tự do, không
//! gửi trùng, không sang khách khác, người không tài khoản thì bỏ) và `privacy.dossier_deadline` (nhắc người giữ
//! `privacy.dossiers.manage` ở gốc, rơi về quản trị viên). `privacy` giả chỉ khai event. Chạy trên SQLite và Postgres.

use super::*;

use autoxide_kernel::event::Delivered;
use autoxide_kernel::unstable::access::PermissionHolders;
use autoxide_testkit::FakeHolders;

use crate::listeners;
use crate::service::NotificationsService;

use super::listeners::{
    DOSSIERS_MANAGE, Raw, Setup, deliver, hold_at_root, inbox, mails_to, record, setup, setup_with,
    twice,
};

fn outcome(request: Uuid, user: Option<u128>, outcome: &str, guardian: Option<&str>) -> Value {
    json!({
        "request_id": request,
        "subject_id": Uuid::from_u128(user.unwrap_or(99)),
        "user_id": user.map(Uuid::from_u128),
        "kind": "erase",
        "outcome": outcome,
        "due_at": "2026-12-30T08:30:00Z",
        "closed_at": if outcome == "extended" { Value::Null } else { json!("2026-12-20T09:15:00Z") },
        "guardian_relation": guardian,
    })
}

/// Gia hạn, làm xong, từ chối: mỗi kết quả một tin tới đúng chủ thể (trong ứng dụng và email), có ID yêu cầu và mốc
/// thời gian, không có chữ tự do; người khác và khách khác không nhận; giao lại không gửi hai lần.
#[tokio::test]
async fn ket_qua_yeu_cau_bao_dung_chu_the() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        for name in ["extended", "completed", "rejected"] {
            record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), name, None)))
                .await;
        }
        deliver(&app).await;

        let rows = inbox(&app, "alice").await;
        assert_eq!(rows.len(), 3, "{rows:?}");
        let titles: Vec<&str> = rows.iter().filter_map(|row| row["title"].as_str()).collect();
        assert!(titles.contains(&"More time is needed for a data request"), "{titles:?}");
        assert!(titles.contains(&"A data request was carried out"), "{titles:?}");
        assert!(titles.contains(&"A data request was refused"), "{titles:?}");
        for row in &rows {
            assert_eq!(row["category"], "security", "{row}");
            assert!(row["body"].as_str().unwrap().contains(&request.to_string()), "{row}");
        }
        let extended = rows.iter().find(|row| row["title"].as_str().unwrap().contains("More time"));
        assert!(extended.unwrap()["body"].as_str().unwrap().contains("2026-12-30 08:30"));
        let done = rows.iter().find(|row| row["title"].as_str().unwrap().contains("carried out"));
        assert!(done.unwrap()["body"].as_str().unwrap().contains("2026-12-20 09:15"));
        assert_eq!(mails_to(&mails, "alice@example.com").len(), 3);
        // Quản trị viên, người khác, khách khác: không nhận.
        assert!(inbox(&app, "admin").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());
        assert!(mails_to(&mails, "admin@example.com").is_empty());

        // Cùng kết quả giao lại (event mới hay cùng event): không thêm tin.
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), "extended", None)))
            .await;
        let event = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.request_outcome",
            outcome(request, Some(2), "completed", Some("parent")),
        );
        deliver(&app).await;
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "alice").await.len(), 3);
        assert_eq!(mails_to(&mails, "alice@example.com").len(), 3);
    })
    .await
    .unwrap();
}

/// Chủ thể không tài khoản (`user_id` null), tài khoản đã xoá, hay `user_id` của khách khác: không có ai để gửi, listener
/// trả `Ok` (không để event thử lại mãi), không tin nào (kể cả cho quản trị viên: tin này chỉ dành cho chủ thể).
/// Kết quả lạ bị bỏ. Trường lạ trong payload (chữ tự do) không lọt vào tin.
#[tokio::test]
async fn ket_qua_yeu_cau_nguoi_khong_tai_khoan_thi_bo() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, None, "rejected", None))).await;
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), "weird", None))).await;
        // Tài khoản không còn trong danh bạ (đã xoá).
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(77), "completed", None)))
            .await;
        // `user_id` 12 chỉ có ở khách `other`: event của khách mặc định không được báo người đó.
        record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(12), "completed", None)))
            .await;
        deliver(&app).await;
        for who in ["admin", "alice", "dpo", "dpo-other", "admin-other"] {
            assert!(inbox(&app, who).await.is_empty(), "{who}");
        }
        assert!(mails.sent().is_empty());

        // Gọi thẳng listener: mọi ca trên trả `Ok`.
        use autoxide_kernel::event::EventHandler;
        let handler = listeners::PrivacyOutcomeListener {
            service: app.api::<NotificationsService>().unwrap(),
            recipients: autoxide_kernel::module::Later::ready(None),
        };
        for (user, name) in [(None, "rejected"), (Some(77), "completed"), (Some(12), "completed")] {
            let event = Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_outcome",
                outcome(request, user, name, None),
            );
            handler.handle(&event).await.unwrap();
        }

        // Chữ tự do thêm vào payload (không có trong hợp đồng) không lọt vào tin.
        let mut extra = outcome(request, Some(2), "rejected", Some("parent"));
        extra["resolution"] = json!("SECRET-GROUNDS");
        record(&tenant, "privacy", None, &Raw::<5>(extra)).await;
        deliver(&app).await;
        let rows = inbox(&app, "alice").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].to_string().contains("SECRET-GROUNDS"), "{}", rows[0]);
        assert!(!mails.sent().iter().any(|mail| mail.text.contains("SECRET-GROUNDS")));
    })
    .await
    .unwrap();
}

/// Hạn cập nhật hồ sơ: người giữ `privacy.dossiers.manage` ở gốc nhận (không phải quản trị viên); không ai giữ thì
/// quản trị viên nhận; giao lại không gửi trùng.
#[tokio::test]
async fn han_ho_so_toi_nguoi_giu_permission_hay_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let Setup { app, mails, .. } =
            setup_with(test, Some(holders.clone() as Arc<dyn PermissionHolders>), None).await;
        let tenant = app.default_tenant();
        let dossier = Uuid::now_v7();
        let payload = json!({"id": dossier, "due_at": "2026-12-25T08:30:00Z", "overdue": false});

        // Không ai giữ: quản trị viên nhận.
        record(&tenant, "privacy", None, &Raw::<4>(payload.clone())).await;
        deliver(&app).await;
        let rows = inbox(&app, "admin").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "A data protection dossier must be updated soon");
        assert!(rows[0]["body"].as_str().unwrap().contains(&dossier.to_string()));
        assert!(rows[0]["body"].as_str().unwrap().contains("2026-12-25 08:30"));
        assert!(inbox(&app, "dpo").await.is_empty());

        // Có người giữ: chỉ người đó nhận, kể cả bản quá hạn.
        hold_at_root(&holders, tenant.id(), &DOSSIERS_MANAGE, 3);
        let overdue = json!({"id": dossier, "due_at": "2026-12-25T08:30:00Z", "overdue": true});
        record(&tenant, "privacy", None, &Raw::<4>(overdue)).await;
        deliver(&app).await;
        let rows = inbox(&app, "dpo").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "A data protection dossier update is overdue");
        assert_eq!(inbox(&app, "admin").await.len(), 1, "admin gets nothing more");
        assert_eq!(mails_to(&mails, "dpo@example.com").len(), 1);
        assert!(inbox(&app, "alice").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());

        let event = Delivered::new(tenant.clone(), "privacy", "privacy.dossier_deadline", payload);
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "dpo").await.len(), 2, "one new notice for the new event id");
    })
    .await
    .unwrap();
}

/// `privacy` giả: địa chỉ nhận tin theo ID yêu cầu (`None`: đã hết hạn giữ).
struct FakeRecipients(HashMap<Uuid, autoxide_privacy::api::OutcomeRecipient>);

#[autoxide_kernel::async_trait]
impl autoxide_privacy::api::OutcomeRecipients for FakeRecipients {
    async fn outcome_recipient(
        &self,
        _tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<autoxide_privacy::api::OutcomeRecipient>, Error> {
        Ok(self.0.get(&request_id).cloned())
    }
}

/// Người không tài khoản và người giám hộ: thư tới đúng địa chỉ họ để lại (đúng ngôn ngữ, một lần dù giao lại), không
/// ai khác nhận; hết hạn giữ thì thôi; trẻ có tài khoản và người giám hộ thì cả hai được báo; `privacy` không có thì
/// chỉ còn đường tài khoản. Địa chỉ không nằm trong event.
#[tokio::test]
async fn ket_qua_yeu_cau_bao_dia_chi_nguoi_khong_tai_khoan_va_nguoi_giam_ho() {
    use autoxide_kernel::event::EventHandler;
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let (walk_in, guardian, expired, child) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let fake: Arc<dyn autoxide_privacy::api::OutcomeRecipients> =
            Arc::new(FakeRecipients(HashMap::from([
                (
                    walk_in,
                    autoxide_privacy::api::OutcomeRecipient::new(
                        "walkin@example.com",
                        Some("vi".to_owned()),
                    ),
                ),
                (
                    guardian,
                    autoxide_privacy::api::OutcomeRecipient::new("parent@example.com", None),
                ),
                (child, autoxide_privacy::api::OutcomeRecipient::new("mum@example.com", None)),
            ])));
        let handler = |recipients| listeners::PrivacyOutcomeListener {
            service: app.api::<NotificationsService>().unwrap(),
            recipients: autoxide_kernel::module::Later::ready(recipients),
        };
        let with = handler(Some(fake));
        let event = |request: Uuid, user: Option<u128>, name: &str, relation: Option<&str>| {
            Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_outcome",
                outcome(request, user, name, relation),
            )
        };

        // Không tài khoản, tiếng Việt, giao hai lần: một thư.
        let first = event(walk_in, None, "extended", None);
        with.handle(&first).await.unwrap();
        with.handle(&first).await.unwrap();
        // Người giám hộ của trẻ không tài khoản.
        with.handle(&event(guardian, None, "completed", Some("parent"))).await.unwrap();
        // Hết hạn giữ (`privacy` trả `None`): không lỗi, không thư.
        with.handle(&event(expired, None, "rejected", None)).await.unwrap();
        // Trẻ có tài khoản (alice) và người giám hộ: cả hai.
        with.handle(&event(child, Some(2), "completed", Some("parent"))).await.unwrap();
        // `privacy` không chạy: chỉ đường tài khoản.
        let without = handler(None);
        without.handle(&event(Uuid::now_v7(), Some(2), "rejected", None)).await.unwrap();
        without.handle(&event(Uuid::now_v7(), None, "rejected", None)).await.unwrap();
        deliver(&app).await;

        let walk = mails_to(&mails, "walkin@example.com");
        assert_eq!(walk.len(), 1, "{walk:?}");
        assert!(
            walk[0].subject.contains("Cần thêm thời gian cho một yêu cầu"),
            "{}",
            walk[0].subject
        );
        assert!(walk[0].text.contains(&walk_in.to_string()), "{}", walk[0].text);
        // Thư tiếng Việt mang `lang="vi"`; thư không nêu ngôn ngữ thì `lang="en"`.
        let html = walk[0].html.as_deref().unwrap();
        assert!(html.contains(r#"<html lang="vi""#), "{html}");
        let parent_html = mails_to(&mails, "parent@example.com")[0].html.clone().unwrap();
        assert!(parent_html.contains(r#"<html lang="en""#), "{parent_html}");
        assert_eq!(mails_to(&mails, "parent@example.com").len(), 1);
        assert_eq!(mails_to(&mails, "mum@example.com").len(), 1);
        // Alice: một tin của trẻ có tài khoản + một của kết quả `rejected` không có người giám hộ.
        assert_eq!(mails_to(&mails, "alice@example.com").len(), 2);
        assert_eq!(
            mails.sent().len(),
            5,
            "{:?}",
            mails.sent().iter().map(|m| &m.to).collect::<Vec<_>>()
        );
        for who in ["admin", "dpo"] {
            assert!(inbox(&app, who).await.is_empty(), "{who}");
        }

        // Người đọc nhật ký gửi (`notifications.messages.read`), qua REST và MCP, ngay sau khi gửi: tin tới người không
        // tài khoản / người giám hộ không có dòng nào (đi thẳng sang `mail` dạng riêng tư) — không địa chỉ, không ID
        // yêu cầu; chỉ hai tin tới tài khoản của Alice.
        let leaked = ["walkin@example.com", "parent@example.com", "mum@example.com"];
        let (status, page) =
            call(&app, "GET", "/messages?channel=email&limit=50", "auditor", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let mcp = app.mcp("auditor").await.unwrap();
        let answer = mcp
            .call_tool(autoxide_testkit::tool(
                "notifications.list_messages",
                json!({"channel": "email", "limit": 50}),
            ))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let tool = answer.structured_content.clone().unwrap();
        for listed in [&page, &tool] {
            let rows = listed["data"].as_array().unwrap();
            assert_eq!(rows.len(), 2, "{listed}");
            let text = listed.to_string();
            for address in leaked {
                assert!(!text.contains(address), "{address}: {text}");
            }
            assert!(!text.contains(&walk_in.to_string()), "{text}");
            assert!(!text.contains(&guardian.to_string()), "{text}");
            assert!(rows.iter().all(|row| !row["user_id"].is_null()), "{listed}");
            let alice_rows: Vec<_> =
                rows.iter().filter(|row| row["address"] == "alice@example.com").collect();
            assert_eq!(alice_rows.len(), 2, "{listed}");
        }
    })
    .await
    .unwrap();
}

/// `privacy` giả: thư xác nhận địa chỉ theo ID yêu cầu (`None`: không còn gì để gửi).
struct FakeConfirmations(HashMap<Uuid, autoxide_privacy::api::ContactConfirmationMail>);

#[autoxide_kernel::async_trait]
impl autoxide_privacy::api::ContactConfirmations for FakeConfirmations {
    async fn contact_confirmation(
        &self,
        _tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<autoxide_privacy::api::ContactConfirmationMail>, Error> {
        Ok(self.0.get(&request_id).cloned())
    }
}

/// Địa chỉ chưa xác nhận: thư xin xác nhận tới đúng địa chỉ (đúng ngôn ngữ, link hay mã, có ID yêu cầu), một lần dù
/// giao lại; `privacy` trả `None` hay không chạy thì thôi; người đọc nhật ký gửi không thấy địa chỉ.
#[tokio::test]
async fn thu_xac_nhan_dia_chi_cua_yeu_cau() {
    use autoxide_kernel::event::EventHandler;
    use autoxide_privacy::api::ContactConfirmationMail;
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let (linked, coded, gone) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let expires = Timestamp::from_unix_seconds(1_798_000_000).unwrap();
        let fake: Arc<dyn autoxide_privacy::api::ContactConfirmations> =
            Arc::new(FakeConfirmations(HashMap::from([
                (
                    linked,
                    ContactConfirmationMail::new(
                        "parent@example.com",
                        Some("vi".to_owned()),
                        linked,
                        "c1.secret-token",
                        expires,
                        Some("https://app.example/confirm?token=c1.secret-token".to_owned()),
                    ),
                ),
                (
                    coded,
                    ContactConfirmationMail::new(
                        "carer@example.com",
                        None,
                        coded,
                        "c1.other-token",
                        expires,
                        None,
                    ),
                ),
            ])));
        let handler = |confirmations| listeners::PrivacyContactListener {
            service: app.api::<NotificationsService>().unwrap(),
            confirmations: autoxide_kernel::module::Later::ready(confirmations),
        };
        let event = |request: Uuid| {
            Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_contact_added",
                json!({"request_id": request}),
            )
        };
        let with = handler(Some(fake));
        with.handle(&event(linked)).await.unwrap();
        with.handle(&event(linked)).await.unwrap();
        with.handle(&event(coded)).await.unwrap();
        with.handle(&event(gone)).await.unwrap();
        handler(None).handle(&event(Uuid::now_v7())).await.unwrap();
        deliver(&app).await;

        let parent = mails_to(&mails, "parent@example.com");
        assert_eq!(parent.len(), 1, "{parent:?}");
        assert!(parent[0].subject.contains("Xác nhận địa chỉ"), "{}", parent[0].subject);
        assert!(parent[0].text.contains("https://app.example/confirm?token=c1.secret-token"));
        assert!(parent[0].text.contains(&linked.to_string()), "{}", parent[0].text);
        let carer = mails_to(&mails, "carer@example.com");
        assert_eq!(carer.len(), 1);
        assert!(carer[0].text.contains("c1.other-token"), "{}", carer[0].text);
        assert!(carer[0].subject.contains("Confirm your address"), "{}", carer[0].subject);
        assert_eq!(mails.sent().len(), 2);

        // Không dòng nhật ký gửi nào cho thư xác nhận địa chỉ (đi thẳng sang `mail` dạng riêng tư).
        let (status, page) = call(&app, "GET", "/messages?limit=50", "auditor", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let text = page.to_string();
        assert_eq!(page["data"].as_array().unwrap().len(), 0, "{page}");
        assert!(!text.contains(&linked.to_string()), "{text}");
        for hidden in ["parent@example.com", "carer@example.com", "secret-token", "other-token"] {
            assert!(!text.contains(hidden), "{hidden}: {text}");
        }
    })
    .await
    .unwrap();
}

/// `m0007_drop_private_address_messages`: dòng nhật ký gửi cũ của loại riêng tư tới địa chỉ thô (không `user_id`) bị
/// xoá lúc nâng cấp; dòng cùng loại gửi tới tài khoản, và dòng loại khác tới địa chỉ thô, giữ nguyên.
#[tokio::test]
async fn migration_xoa_dong_rieng_tu_cu() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        for name in ["extended", "completed"] {
            record(&tenant, "privacy", None, &Raw::<5>(outcome(request, Some(2), name, None)))
                .await;
        }
        deliver(&app).await;
        let ids = || async {
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT id FROM notifications_messages ORDER BY id")
                .all::<(Uuid,)>()
                .await
                .unwrap()
                .into_iter()
                .map(|(id,)| id)
                .collect::<Vec<_>>()
        };
        let before = ids().await;
        assert!(before.len() >= 2, "{before:?}");
        // Dòng cũ: như tin ghi trước khi loại riêng tư thôi ghi nhật ký (địa chỉ thô, không tài khoản).
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE notifications_messages SET user_id = NULL, address = 'guardian@example.com' WHERE id = :id")
            .bind("id", before[0])
            .execute()
            .await
            .unwrap();
        // Dòng loại KHÁC tới địa chỉ thô (không tài khoản): không thuộc loại riêng tư, phải được giữ.
        write
            .sql("UPDATE notifications_messages SET kind = 'shop.invoice', user_id = NULL, address = 'client@example.com' WHERE id = :id")
            .bind("id", before[1])
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new(
                "notifications",
                crate::migration::all(),
            ),
        ])
        .unwrap();
        // Lùi m0008 và m0007 rồi chạy lại cả hai.
        migrator.down(app.database(), "notifications", 2).await.unwrap();
        migrator.up(app.database()).await.unwrap();
        assert_eq!(ids().await, before[1..]);
    })
    .await
    .unwrap();
}

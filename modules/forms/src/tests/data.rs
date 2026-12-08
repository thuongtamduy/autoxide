//! Dữ liệu đã gửi: CSV (qua bản xuất bằng job), xuất / xoá theo email, dọn theo thời hạn, tài khoản bị xoá.

use super::*;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;

#[tokio::test]
async fn xuat_csv_chan_injection_va_tim_theo_chu() {
    TestDatabase::run(async |test| {
        let (service, _, database, _) = crate::testing::service_with_storage(
            test,
            FormsConfig::default(),
            AntispamConfig::default().min_fill(std::time::Duration::ZERO),
        )
        .await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let form = service.create_form(&tenant, &admin(), contact("contact")).await.unwrap();
        let mut evil = answers("=HYPERLINK(\"http://evil\",\"x\")", "eve@example.com");
        evil.insert("message".to_owned(), json!("+1, \"quoted\"\n@second line"));
        send(&tenant, &service, "contact", &visitor("203.0.113.9"), evil).await.unwrap();
        send(
            &tenant,
            &service,
            "contact",
            &visitor("203.0.113.9"),
            answers("Đặng Thu Hà", "ha@example.com"),
        )
        .await
        .unwrap();

        let exporter = user(&["export", "read_personal"]);
        assert_eq!(
            service
                .request_export(&tenant, &user(&["read"]), form.row.id, None, &[])
                .await
                .unwrap_err()
                .code(),
            "permission_denied"
        );
        let view =
            service.request_export(&tenant, &exporter, form.row.id, None, &[]).await.unwrap();
        FormsService::run_export(&service, &tenant, view.row.id, &[]).await.unwrap();
        let ready = service.get_export(&tenant, &exporter, view.row.id).await.unwrap();
        let (url, _) = ready.download.unwrap();
        let (expires, signature) = super::exports::link_parts(&url);
        let (name, file) =
            service.download_export(&tenant, view.row.id, expires, &signature).await.unwrap();
        assert_eq!(name, "contact-submissions.csv");
        let bytes = super::exports::bytes_of(file).await;
        let text = String::from_utf8(bytes).unwrap();
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert!(lines[0].starts_with("\u{feff}\"id\",\"created_at\",\"status\""), "{}", lines[0]);
        assert!(lines[0].ends_with("\"name\",\"email\",\"message\",\"agree\""), "{}", lines[0]);
        assert!(text.contains("\"'=HYPERLINK(\"\"http://evil\"\",\"\"x\"\")\""), "{text}");
        assert!(text.contains("\"'+1, \"\"quoted\"\"\n@second line\""), "{text}");
        assert!(text.contains("Đặng Thu Hà"));

        let search = InboxFilter { status: None, search: Some("dang thu".to_owned()) };
        let found = service
            .list_submissions(&tenant, &admin(), form.row.id, &search, &page())
            .await
            .unwrap();
        assert_eq!(found.data.len(), 1);
        assert_eq!(found.data[0].data["name"], "Đặng Thu Hà");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_va_xoa_theo_email() {
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        service.create_form(&tenant, &admin(), contact("contact")).await.unwrap();
        service.create_form(&tenant, &admin(), contact("support")).await.unwrap();
        let client = visitor("203.0.113.9");
        send(&tenant, &service, "contact", &client, answers("Ada", "Ada@Example.com"))
            .await
            .unwrap();
        send(&tenant, &service, "support", &client, answers("Ada", "ada@example.com"))
            .await
            .unwrap();
        send(&tenant, &service, "support", &client, answers("Bob", "bob@example.com"))
            .await
            .unwrap();

        let exporter = user(&["export", "read_personal"]);
        assert_eq!(
            service.submissions_of_email(&tenant, &admin(), "nope").await.unwrap_err().code(),
            "validation_failed"
        );
        assert_eq!(
            service
                .submissions_of_email(&tenant, &user(&["read"]), "ada@example.com")
                .await
                .unwrap_err()
                .code(),
            "permission_denied"
        );
        let found =
            service.submissions_of_email(&tenant, &exporter, " ADA@example.com ").await.unwrap();
        let keys: Vec<&str> = found.iter().map(|s| s.form_key.as_str()).collect();
        assert_eq!(keys, ["contact", "support"]);

        assert_eq!(service.erase_email(&tenant, &exporter, "ada@example.com").await.unwrap(), 2);
        assert_eq!(service.erase_email(&tenant, &exporter, "ada@example.com").await.unwrap(), 0);
        assert_eq!(count(&database).await, 1);
        let (_, payload) = events(&database)
            .await
            .into_iter()
            .find(|(name, _)| name == "forms.submissions_erased")
            .unwrap();
        assert!(!payload.contains("ada@"), "{payload}");
        assert!(payload.contains("\"count\":2"), "{payload}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_theo_thoi_han_chay_lai_khong_loi() {
    TestDatabase::run(async |test| {
        let config = FormsConfig {
            retention_days: 0,
            spam_retention_days: 30,
            ip_retention_days: 90,
            ..FormsConfig::default()
        };
        let (service, _, database) = service(test, config).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let kept = service.create_form(&tenant, &admin(), contact("kept")).await.unwrap();
        let mut short = contact("short");
        short.retention_days = Some(Some(60));
        service.create_form(&tenant, &admin(), short).await.unwrap();
        let client = visitor("203.0.113.9");
        let held =
            send(&tenant, &service, "kept", &client, answers("A", "a@example.com")).await.unwrap();
        send(&tenant, &service, "kept", &client, answers("B", "b@example.com")).await.unwrap();
        send(&tenant, &service, "short", &client, answers("C", "c@example.com")).await.unwrap();
        let current = service.get_submission(&tenant, &admin(), held.id).await.unwrap();
        service
            .set_submission_status(
                &tenant,
                &admin(),
                held.id,
                SubmissionStatus::Spam,
                Some(current.row.updated_at),
            )
            .await
            .unwrap();

        let now = Timestamp::now();
        assert_eq!(
            service
                .cleanup(
                    &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                    autoxide_testkit::all_tenants(&database),
                    now
                )
                .await
                .unwrap(),
            crate::retention::Cleaned::default()
        );
        let later = service
            .cleanup(
                &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                autoxide_testkit::all_tenants(&database),
                now + Duration::from_hours(24 * 31),
            )
            .await
            .unwrap();
        assert_eq!((later.spam, later.expired, later.fingerprints), (1, 0, 0));
        let much_later = service
            .cleanup(
                &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                autoxide_testkit::all_tenants(&database),
                now + Duration::from_hours(24 * 91),
            )
            .await
            .unwrap();
        assert_eq!((much_later.spam, much_later.expired, much_later.fingerprints), (0, 1, 1));
        assert_eq!(
            service
                .cleanup(
                    &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                    autoxide_testkit::all_tenants(&database),
                    now + Duration::from_hours(24 * 91)
                )
                .await
                .unwrap(),
            crate::retention::Cleaned::default()
        );
        let left = service
            .list_submissions(&tenant, &admin(), kept.row.id, &InboxFilter::default(), &page())
            .await
            .unwrap();
        assert_eq!(left.data.len(), 1, "kept forever by default");
        assert_eq!(left.data[0].row.ip_fingerprint, None);
        // Hạn lưu IP áp cả cho bằng chứng đồng ý: không còn bản sao dấu vết IP nào trong dòng đã lưu.
        let stored = left.data[0].row.consent.as_deref().unwrap();
        assert!(!stored.contains("ip_fingerprint\":\""), "{stored}");
        assert!(left.data[0].consent.as_ref().unwrap()["ip_fingerprint"].is_null());
        assert_eq!(count(&database).await, 1);
        let expired = events(&database)
            .await
            .into_iter()
            .filter(|(name, _)| name == "forms.submissions_expired")
            .count();
        assert_eq!(expired, 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_bi_xoa_va_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let owner = admin();
        let form: Form = service.create_form(&tenant, &owner, contact("contact")).await.unwrap();
        let exported = service.export(&tenant, owner.user_id()).await.unwrap();
        assert_eq!(exported["forms"][0]["key"], "contact");

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            USER_DELETED.to_owned(),
            json!({"before": {"id": owner.user_id()}}),
        );
        service.handle(&deleted).await.unwrap();
        service.handle(&deleted).await.unwrap();
        assert_eq!(
            service.get_form(&tenant, &owner, form.row.id).await.unwrap().row.created_by,
            None
        );
        assert_eq!(service.export(&tenant, owner.user_id()).await.unwrap()["forms"], json!([]));
    })
    .await
    .unwrap();
}

/// Xoá / xuất theo email gặp cả bài mà địa chỉ nằm ở một câu trả lời khác (trường email thứ
/// hai), không chỉ email người gửi; câu trả lời chỉ CHỨA địa chỉ thì không tính.
#[tokio::test]
async fn xoa_theo_email_gap_ca_cau_tra_loi_khac() {
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let input = FormInput {
            key: Some("refer".to_owned()),
            name: Some("Refer a friend".to_owned()),
            fields: Some(fields(json!([
                {"key": "email", "type": "email", "label": {"en": "Your email"}, "required": true},
                {"key": "friend", "type": "email", "label": {"en": "Friend's email"}},
                {"key": "note", "type": "text", "label": {"en": "Note"}}
            ]))),
            reply_to_field: Some(Some("email".to_owned())),
            ..FormInput::default()
        };
        service.create_form(&tenant, &admin(), input).await.unwrap();
        let client = visitor("203.0.113.9");
        let submit = |email: &str, friend: &str, note: &str| {
            let data = json!({"email": email, "friend": friend, "note": note});
            let service = service.clone();
            let client = client.clone();
            let tenant = tenant.clone();
            async move {
                let input = PublicSubmission {
                    data: data.as_object().unwrap().clone(),
                    form_token: Some(token(&tenant, &service, "refer").await),
                    ..PublicSubmission::default()
                };
                service.submit(&tenant, "refer", None, &client, input).await.unwrap()
            }
        };
        submit("bob@example.com", "Ada@Example.com", "hi").await;
        submit("ada@example.com", "carl@example.com", "me").await;
        submit("dan@example.com", "erin@example.com", "write to ada@example.com.org").await;

        let exporter = user(&["export", "read_personal"]);
        assert_eq!(
            service
                .submissions_of_email(&tenant, &exporter, "ada@example.com")
                .await
                .unwrap()
                .len(),
            2
        );
        assert_eq!(service.erase_email(&tenant, &exporter, "ADA@example.com").await.unwrap(), 2);
        assert_eq!(count(&database).await, 1);
    })
    .await
    .unwrap();
}

/// Bài mà form không còn (không có foreign key) bị job dọn dẹp xoá; chạy lại không còn gì.
#[tokio::test]
async fn don_dep_xoa_bai_mo_coi() {
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let gone = service.create_form(&tenant, &admin(), contact("gone")).await.unwrap();
        service.create_form(&tenant, &admin(), contact("kept")).await.unwrap();
        let client = visitor("203.0.113.9");
        send(&tenant, &service, "gone", &client, answers("A", "a@example.com")).await.unwrap();
        send(&tenant, &service, "kept", &client, answers("B", "b@example.com")).await.unwrap();
        // Xoá dòng form mà không qua service (như form bị xoá giữa hai pha của bài gửi).
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .delete::<crate::entity::form::Model>()
            .filter(crate::entity::form::Model::ID.eq(gone.row.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let now = Timestamp::now();
        assert_eq!(
            service
                .cleanup(
                    &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                    autoxide_testkit::all_tenants(&database),
                    now
                )
                .await
                .unwrap()
                .orphans,
            1
        );
        assert_eq!(
            service
                .cleanup(
                    &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                    autoxide_testkit::all_tenants(&database),
                    now
                )
                .await
                .unwrap(),
            crate::retention::Cleaned::default()
        );
        assert_eq!(count(&database).await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn migration_go_ban_sao_dau_vet_ip_khoi_bang_chung_dong_y() {
    // Bài cũ chép dấu vết IP vào JSON bằng chứng đồng ý: bước dữ liệu gỡ bản sao đó (hạn lưu IP chỉ xoá cột).
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        service.create_form(&tenant, &admin(), contact("old")).await.unwrap();
        let sent = send(&tenant, &service, "old", &visitor("203.0.113.9"), answers("A", "a@example.com"))
            .await
            .unwrap();
        let legacy = json!({"text": "You may contact me.", "version": "1", "field": "agree", "ip_fingerprint": "abc"});
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<crate::entity::submission::Model>()
            .set(crate::entity::submission::Model::CONSENT, Some(legacy.to_string()))
            .filter(crate::entity::submission::Model::ID.eq(sent.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let migrator =
            Migrator::new(vec![ModuleMigrations::new("forms", crate::migration::all())]).unwrap();
        migrator.down(&database, "forms", 1).await.unwrap();
        migrator.up(&database).await.unwrap();
        let row = service.get_submission(&tenant, &admin(), sent.id).await.unwrap().row;
        let stored: Value = serde_json::from_str(row.consent.as_deref().unwrap()).unwrap();
        assert_eq!(stored, json!({"text": "You may contact me.", "version": "1", "field": "agree"}));
    })
    .await
    .unwrap();
}

/// Thời hạn giữ của form quyết bài nào bị xoá: job dọn đọc bản vừa commit, không xoá theo thời hạn cũ ngắn hơn mà bản
/// sao trễ còn thấy.
#[tokio::test]
async fn don_theo_thoi_han_doc_ban_moi_nhat() {
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let mut short = contact("short");
        short.retention_days = Some(Some(10));
        let form = service.create_form(&tenant, &admin(), short).await.unwrap();
        let client = visitor("203.0.113.9");
        send(&tenant, &service, "short", &client, answers("A", "a@example.com")).await.unwrap();
        // Bản sao dừng ở thời hạn 10 ngày; rồi người quản lý kéo dài lên 365 ngày.
        test.freeze_reads(&database).await.unwrap();
        let longer = FormInput { retention_days: Some(Some(365)), ..FormInput::default() };
        service.update_form(&tenant, &admin(), form.row.id, longer, None).await.unwrap();
        let later = Timestamp::now() + Duration::from_hours(24 * 30);
        let cleaned = service
            .cleanup(
                &autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
                autoxide_testkit::all_tenants(&database),
                later,
            )
            .await
            .unwrap();
        assert_eq!(cleaned.expired, 0, "{cleaned:?}");
        let all = autoxide_testkit::all_tenants(&database);
        assert_eq!(all.read_latest().find::<submission::Model>().count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

//! Hợp đồng `AccountPresence`: ai đã xoá tài khoản (lần xoá nào tính cho khách nào: `deleted_accounts_tests.rs`), và ai đang thuộc về một khách — tài khoản ở chính nó,
//! lần cấp hỗ trợ của nền tảng. Đọc bản vừa commit. Cả SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api_key::entity::KeyRow;
use crate::oauth::entity::GrantRow;
use crate::testing::{installation, person};

fn presence(app: &TestApp) -> std::sync::Arc<dyn AccountPresence> {
    app.api::<dyn AccountPresence>().unwrap()
}

/// Người chỉ thuộc về khách giữ tài khoản của họ; nhân sự nền tảng xoá tài khoản thì khách họ từng vào làm được báo, bằng đúng event của lần
/// xoá đó.
#[tokio::test]
async fn ai_thuoc_ve_khach_va_bao_khi_ho_roi_di() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = presence(&site.app);
        let (platform, shop) = (&site.platform, &site.shop);
        let agent = person(&services, platform, "second@platform.example").await;
        let local = person(&services, shop, "local@shop.example").await;
        let stranger = site.app.tenant("stranger").await.unwrap();
        let far = person(&services, &stranger, "far@stranger.example").await;
        let nobody = Uuid::now_v7();

        // Còn tài khoản ở bất kỳ khách nào là còn; ID không ai biết gì thì không phải đã xoá.
        let all = [agent, local, far, nobody];
        for tenant in [platform, shop, &stranger] {
            assert!(presence.gone(tenant, &all).await.unwrap().is_empty());
        }
        assert!(presence.gone(shop, &[]).await.unwrap().is_empty());

        // Quyết định đọc bản vừa commit.
        test.freeze_reads(site.app.database()).await.unwrap();
        assert!(presence.belongs(shop, local).await.unwrap());
        for id in [agent, far, nobody] {
            assert!(!presence.belongs(shop, id).await.unwrap());
        }
        for id in [local, far] {
            assert!(!presence.belongs(platform, id).await.unwrap());
        }

        let system = autoxide_kernel::event::Actor::system();
        services.users.delete(platform, system, agent).await.unwrap();
        assert_eq!(presence.gone(shop, &[agent]).await.unwrap(), [agent]);

        // Báo cho mọi module của khách `shop` xoá: chỉ người không còn ở đâu, ghi ở khách `shop`.
        assert_eq!(presence.forget_gone(shop, &[agent, local, far]).await.unwrap(), [agent]);
        assert!(presence.forget_gone(shop, &[local]).await.unwrap().is_empty());
        let told = async |tenant: &autoxide_kernel::tenancy::TenantContext| {
            let sql = "SELECT subject, payload FROM auth_events \
                       WHERE tenant_id = :tenant AND name = 'auth.user_deleted'";
            let rows: Vec<(String, String)> =
                tenant.db().read_latest().sql(sql).all().await.unwrap();
            rows
        };
        let sent = told(shop).await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].0, format!("auth.user:{agent}"));
        let payload: serde_json::Value = serde_json::from_str(&sent[0].1).unwrap();
        assert_eq!(payload["before"]["id"], agent.to_string());
        assert_eq!(told(platform).await.len(), 1, "lần xoá gốc ở khách nền tảng");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_su_nen_tang_vao_bang_cap_ho_tro() {
    TestDatabase::run(async |test| {
        use crate::support_tests::{call, set_mode, setup};
        let (setup, _) = setup(test).await;
        let presence = presence(&setup.app);
        let (shop, agent) = (&setup.shop, setup.agent_id);
        assert!(presence.gone(shop, &[agent]).await.unwrap().is_empty());
        assert!(!presence.belongs(shop, agent).await.unwrap());
        let body = json!({
            "tenant_id": shop.id().as_uuid(), "staff_user_id": agent, "role_id": setup.role_id,
            "reason": "Support ticket 12", "basis": "support", "hours": 1, "scope": "read",
        });
        let (status, body) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert!(presence.belongs(shop, agent).await.unwrap());
        // Khách tắt vào hỗ trợ: lần cấp không còn mở gì.
        set_mode(&setup, "disabled").await;
        assert!(!presence.belongs(shop, agent).await.unwrap());
    })
    .await
    .unwrap();
}

/// Cửa vào của người gọi còn mở không, đọc trong transaction ghi: phiên, API key, grant OAuth; người của khách khác thì không xét.
#[tokio::test]
async fn cua_vao_da_bi_cat() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::access::Principal;
        let (site, services) = installation(test).await;
        let presence = presence(&site.app);
        let tenant = &site.platform;
        let ada = person(&services, tenant, "ada@platform.example").await;
        let base = || Principal::new(ada, []).in_tenant(tenant.id());
        let ask = async |principal: &Principal| {
            let transaction = tenant.db().begin_write().await.unwrap();
            let answer = presence.still_signed_in(&transaction, tenant, principal).await;
            transaction.rollback().await.unwrap();
            answer.map_err(|error| error.code().to_owned())
        };
        let ended = Err("auth.session_ended".to_owned());
        let (session, key, grant) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let by_session = base().with_session(session);
        let by_key = base().via_api_key(key);
        let by_grant = base()
            .with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(grant, "client", ""));
        for principal in [&by_session, &by_key, &by_grant] {
            assert_eq!(ask(principal).await, ended, "không có cửa vào nào như vậy");
        }
        // Dòng thật của key và grant: còn thì mở, thu hồi (xoá dòng key, ghi `revoked_at` cho grant) thì đóng.
        let (now, owner) = (Timestamp::now(), TenantKey::new(tenant.id()));
        let write = tenant.db().begin_write().await.unwrap();
        let row = KeyRow {
            id: key,
            tenant_id: owner,
            user_id: ada,
            name: "k".to_owned(),
            prefix: "p".to_owned(),
            key_hash: "h".to_owned(),
            expires_at: None,
            allowed_ips: None,
            rotated_from: None,
            org_id: None,
            last_used_at: None,
            created_at: now,
            kind: "human".to_owned(),
            status: "active".to_owned(),
            approved_by: None,
            approved_at: None,
            records_only: false,
            expiry_noticed_at: None,
        };
        write.insert(row).exec().await.unwrap();
        let row = GrantRow {
            tenant_id: owner,
            id: grant,
            user_id: ada,
            client_id: "client".to_owned(),
            client_name: "Client".to_owned(),
            registration: "manual".to_owned(),
            redirect_uri: "https://client.example/".to_owned(),
            resource: "https://api.example/mcp".to_owned(),
            code_challenge: "c".to_owned(),
            scope: String::new(),
            created_at: now,
            expires_at: now,
            last_used_at: None,
            revoked_at: None,
            parent_grant_id: None,
            actor_name: None,
        };
        write.insert(row).exec().await.unwrap();
        write.commit().await.unwrap();
        for principal in [&by_key, &by_grant] {
            assert_eq!(ask(principal).await, Ok(()));
        }
        let write = tenant.db().begin_write().await.unwrap();
        write.delete::<KeyRow>().filter(KeyRow::ID.eq(key)).exec().await.unwrap();
        let revoke = write.update::<GrantRow>().set(GrantRow::REVOKED_AT, Some(now));
        revoke.filter(GrantRow::ID.eq(grant)).exec().await.unwrap();
        write.commit().await.unwrap();
        for principal in [&by_key, &by_grant] {
            assert_eq!(ask(principal).await, ended);
        }
        assert_eq!(ask(&base()).await, Ok(()), "quyền dựng trong tiến trình");
        let visitor = by_session.clone().operating(site.shop.id());
        assert_eq!(ask(&visitor).await, Ok(()), "phiên ở khách khác");
    })
    .await
    .unwrap();
}

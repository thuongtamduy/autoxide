//! Hợp đồng `AccountPresence`: tài khoản còn ở khách nào không, và ai đang thuộc về một khách — tài khoản ở chính nó, uỷ quyền của khách cha,
//! lần cấp hỗ trợ của nền tảng, nhân sự khách gốc vào sandbox. Đọc bản vừa commit. Cả SQLite và Postgres.

use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

fn presence(app: &TestApp) -> std::sync::Arc<dyn AccountPresence> {
    app.api::<dyn AccountPresence>().unwrap()
}

#[tokio::test]
async fn nguoi_cua_khach_cha_vao_bang_uy_quyen() {
    TestDatabase::run(async |test| {
        use crate::delegation_tests::{call, chain, person};
        let (chain, services) = chain(test).await;
        let presence = presence(&chain.app);
        let (parent, child) = (&chain.parent, &chain.child);
        let agent = person(&services, parent, "second@parent.example").await;
        let role: Uuid = chain.role_id.parse().unwrap();
        let system = autoxide_kernel::event::Actor::system();
        services.roles.set_user_roles(parent, system, agent, vec![role]).await.unwrap();
        let local = person(&services, child, "local@child.example").await;
        let stranger = chain.app.tenant("stranger").await.unwrap();
        let far = person(&services, &stranger, "far@stranger.example").await;
        let nobody = Uuid::now_v7();

        // Còn tài khoản ở bất kỳ khách nào cũng là còn, hỏi từ khách nào cũng vậy.
        let all = [agent, local, far, nobody];
        for tenant in [parent, child, &stranger] {
            assert_eq!(presence.gone(tenant, &all).await.unwrap(), [nobody]);
        }
        assert!(presence.gone(child, &[]).await.unwrap().is_empty());

        // Thuộc về khách con: có tài khoản ở đó, hay có uỷ quyền còn hiệu lực. Quyết định đọc bản vừa commit.
        test.freeze_reads(chain.app.database()).await.unwrap();
        assert!(presence.belongs(child, local).await.unwrap());
        assert!(!presence.belongs(child, agent).await.unwrap(), "chưa uỷ quyền");
        let body =
            json!({"child_tenant_id": child.id().as_uuid(), "role_id": role, "reason": "Care"});
        let (status, granted) =
            call(&chain, "POST", "/delegations", &chain.admin, None, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        assert!(presence.belongs(child, agent).await.unwrap());
        for id in [far, nobody] {
            assert!(!presence.belongs(child, id).await.unwrap());
        }
        assert!(!presence.belongs(parent, local).await.unwrap(), "con không vào cha");
        let path = format!("/delegations/{}", granted["data"]["id"].as_str().unwrap());
        let (status, _) = call(&chain, "DELETE", &path, &chain.admin, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!presence.belongs(child, agent).await.unwrap(), "uỷ quyền vừa thu");
        assert!(presence.gone(child, &[agent]).await.unwrap().is_empty());

        services
            .users
            .delete(parent, autoxide_kernel::event::Actor::system(), agent)
            .await
            .unwrap();
        assert_eq!(presence.gone(child, &[agent]).await.unwrap(), [agent]);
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

//! Người duyệt phải phủ phạm vi của agent (bước 54, kiểm độc lập G4), so cho đúng trên cây thật, cả SQLite và Postgres:
//! grant `own` là bản ghi của CHÍNH agent ở mọi đơn vị (không so theo đơn vị); `subtree` ở gốc khách = cả khách; nhiều
//! grant hẹp cùng phủ một grant rộng thì đủ — thiếu một nhánh thì không.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use super::approvals_work::{insert_request_for, insert_scoped_request};

// Permission module không khai trong app: kernel coi như có phạm vi (chặt hơn).
const PERMISSION: &str = "shop.things.delete";

fn org() -> OrgId {
    OrgId::from_uuid(Uuid::now_v7())
}

fn holder(user: u128, grants: &[Grant]) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(user),
        grants.iter().map(|grant| (PERMISSION.to_owned(), *grant)),
    )
}

fn agent(user: u128, grants: &[Grant]) -> Principal {
    holder(user, grants).via_api_key(Uuid::from_u128(user + 1000)).with_actor_kind(ActorKind::Agent)
}

#[tokio::test]
async fn nguoi_duyet_phu_pham_vi_theo_chu_ban_ghi_goc_va_hop_grant() {
    TestDatabase::run(async |test| {
        // Cây: gốc → a → (a1, a2); gốc → b.
        let root = root_of(DEFAULT_TENANT);
        let (a, a1, a2, b) = (org(), org(), org(), org());
        let unit = |org| Grant::new(org, Scope::Unit);
        let subtree = |org| Grant::new(org, Scope::Subtree);
        let own = |org| Grant::new(org, Scope::Own);
        let app = TestApp::builder(test)
            // Người khác chỉ có `own` / `unit` ở đúng đơn vị a của agent.
            .principal("own_a", holder(2, &[own(a)]))
            .principal("unit_a", holder(3, &[unit(a)]))
            .principal("subtree_a", holder(4, &[subtree(a)]))
            .principal("subtree_root", holder(5, &[subtree(root)]))
            // Hợp: a (một nút) + cả hai nhánh con = cả nhánh a; thiếu a2 thì không.
            .principal("pieces", holder(6, &[unit(a), subtree(a1), subtree(a2)]))
            .principal("missing", holder(7, &[unit(a), subtree(a1)]))
            .principal("all_pieces", holder(8, &[unit(root), subtree(a), subtree(b)]))
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a1, a, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a2, a, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let decide = async |who: &str, agent: &Principal| {
            let id = insert_scoped_request(&app, agent, PERMISSION).await;
            let answer = app
                .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token(who)
                .send()
                .await
                .unwrap();
            let code = answer.json()["code"].as_str().map(str::to_owned);
            (answer.status_code(), code)
        };
        let ok = (StatusCode::OK, None);
        let out = (StatusCode::FORBIDDEN, Some("kernel.approval_out_of_scope".to_owned()));

        // `own` của agent = bản ghi của chủ key ở MỌI đơn vị: người khác có `own` hay `unit` ở cùng đơn vị không phủ
        // (trước đây so theo đơn vị nên phủ); cả khách phủ.
        let own_agent = agent(1, &[own(a)]);
        assert_eq!(decide("own_a", &own_agent).await, out, "own của người khác");
        assert_eq!(decide("unit_a", &own_agent).await, out, "unit không phủ bản ghi ở đơn vị khác");
        assert_eq!(decide("subtree_a", &own_agent).await, out);
        assert_eq!(decide("subtree_root", &own_agent).await, ok, "subtree ở gốc = cả khách");

        // `subtree` ở gốc khách phủ agent có phạm vi cả khách (trước đây từ chối thừa).
        let wide_agent = agent(11, &[Grant::new(root, Scope::Tenant)]);
        assert_eq!(decide("subtree_root", &wide_agent).await, ok);
        assert_eq!(decide("subtree_a", &wide_agent).await, out);
        // Hợp nhiều grant hẹp phủ cả cây = cả khách.
        assert_eq!(decide("all_pieces", &wide_agent).await, ok);

        // Hợp nhiều grant hẹp phủ một grant rộng; thiếu một nhánh thì không — không nới sai.
        let branch_agent = agent(21, &[subtree(a)]);
        assert_eq!(decide("pieces", &branch_agent).await, ok);
        assert_eq!(decide("missing", &branch_agent).await, out);
        assert_eq!(decide("unit_a", &branch_agent).await, out);

        // Agent có hai grant: người duyệt phải phủ cả hai.
        let two = agent(31, &[subtree(a), unit(b)]);
        assert_eq!(decide("pieces", &two).await, out, "b không phủ");
        assert_eq!(decide("all_pieces", &two).await, ok);
    })
    .await
    .unwrap();
}

// Lệnh khai hai permission: agent chạy với cả hai, nên người duyệt phải phủ cả hai. Trước đây phủ một là đủ — quản lý
// nhánh có `b` ở nhánh của agent duyệt được lệnh mà agent chạy với `a` trên cả khách.
#[tokio::test]
async fn lenh_nhieu_permission_nguoi_duyet_phai_phu_het() {
    const A: &str = "shop.things.delete";
    const B: &str = "shop.things.archive";
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let branch = org();
        let wide = Grant::new(root, Scope::Tenant);
        let narrow = Grant::new(branch, Scope::Unit);
        let with = |user: u128, grants: &[(&str, Grant)]| {
            Principal::with_grants(
                Uuid::from_u128(user),
                grants.iter().map(|(name, grant)| ((*name).to_owned(), *grant)),
            )
        };
        let app = TestApp::builder(test)
            .principal("only_b", with(2, &[(B, wide)]))
            .principal("both", with(3, &[(A, wide), (B, wide)]))
            .principal("a_narrow", with(4, &[(A, narrow), (B, wide)]))
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let robot = with(1, &[(A, wide), (B, narrow)])
            .via_api_key(Uuid::from_u128(1001))
            .with_actor_kind(ActorKind::Agent);
        let decide = async |who: &str| {
            let id = insert_request_for(&app, &robot, &[A, B]).await;
            let answer = app
                .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token(who)
                .send()
                .await
                .unwrap();
            let code = answer.json()["code"].as_str().map(str::to_owned);
            (answer.status_code(), code)
        };
        let out = (StatusCode::FORBIDDEN, Some("kernel.approval_out_of_scope".to_owned()));
        assert_eq!(decide("only_b").await, out, "thiếu `a` mà agent giữ cả khách");
        assert_eq!(decide("a_narrow").await, out, "`a` hẹp hơn agent");
        assert_eq!(decide("both").await, (StatusCode::OK, None));
        // Agent không giữ `b`: chỉ cần phủ `a`.
        let only_a = with(5, &[(A, wide)]);
        let id = insert_request_for(
            &app,
            &only_a.via_api_key(Uuid::from_u128(1005)).with_actor_kind(ActorKind::Agent),
            &[A, B],
        )
        .await;
        let answer = app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("both")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    })
    .await
    .unwrap();
}

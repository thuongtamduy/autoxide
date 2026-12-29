//! Nhóm con của `approvals_work`: xem `super`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

// Bản đã duyệt chỉ dùng được bằng đúng credential đã xin: key agent khác của cùng người nhận
// `kernel.approval_invalid`.
#[tokio::test]
async fn ban_da_duyet_chi_dung_bang_credential_da_xin() {
    TestDatabase::run(async |test| {
        let agent = |key: u128| {
            Principal::new(Uuid::from_u128(1), ["kernel.domains.manage".to_owned()])
                .via_api_key(Uuid::from_u128(key))
                .with_actor_kind(ActorKind::Agent)
        };
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", agent(10))
            .principal("other_key", agent(11))
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let asked = app.delete(&path).token("robot").send().await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED);
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("owner")
            .send()
            .await
            .unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK);
        let stolen = app
            .delete(&path)
            .token("other_key")
            .header("Autoxide-Approval", &id)
            .send()
            .await
            .unwrap();
        assert_eq!(stolen.status_code(), StatusCode::CONFLICT);
        assert_eq!(stolen.json()["code"], "kernel.approval_invalid");
        let own =
            app.delete(&path).token("robot").header("Autoxide-Approval", &id).send().await.unwrap();
        assert!(
            ![StatusCode::ACCEPTED, StatusCode::CONFLICT].contains(&own.status_code()),
            "{}",
            own.status_code()
        );
    })
    .await
    .unwrap();
}

/// Ghi thẳng một yêu cầu duyệt cần `permission`, kèm phạm vi của agent lúc xin (`requester`).
pub(crate) async fn insert_scoped_request(
    app: &TestApp,
    agent: &Principal,
    permission: &str,
) -> String {
    insert_request_for(app, agent, &[permission]).await
}

/// Như [`insert_scoped_request`], cho lệnh khai nhiều permission.
pub(crate) async fn insert_request_for(
    app: &TestApp,
    agent: &Principal,
    permissions: &[&str],
) -> String {
    use sea_orm::ConnectionTrait;
    use sea_orm::sea_query::{Alias, Query};
    let id = Uuid::now_v7();
    let tenant =
        autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(app.database().clone())
            .default_tenant()
            .id()
            .as_uuid();
    let now = Timestamp::now();
    let requester =
        serde_json::to_string(&agent.clone().only(permissions.iter().copied()).snapshot()).unwrap();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_approval_requests"))
        .columns(
            [
                "id",
                "tenant_id",
                "requested_by",
                "summary",
                "body_hash",
                "permissions",
                "requester",
                "status",
                "expires_at",
                "created_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            tenant.into(),
            agent.user_id().into(),
            "DELETE /api/v1/shop/things/1".into(),
            // Mỗi dòng một hash: hai dòng chờ không credential cùng hash là cùng một lệnh (chỉ mục duy nhất chặn).
            id.to_string().into(),
            serde_json::to_string(permissions).unwrap().into(),
            requester.into(),
            "pending".into(),
            (now + SignedDuration::from_hours(1)).into(),
            now.into(),
        ])
        .to_owned();
    app.database().write().execute(&insert).await.unwrap();
    id.to_string()
}

// Người duyệt phải giữ permission ít nhất rộng bằng agent lúc xin: quản lý một đơn vị không duyệt lệnh của agent có
// phạm vi cả khách (403 `kernel.approval_out_of_scope`, yêu cầu vẫn chờ); người có phạm vi cả khách thì duyệt được;
// agent chỉ ở đơn vị đó thì quản lý đơn vị đó duyệt được.
#[tokio::test]
async fn nguoi_duyet_phai_phu_pham_vi_cua_agent() {
    use autoxide_kernel::access::{Grant, Scope};
    use autoxide_kernel::tenancy::OrgId;
    TestDatabase::run(async |test| {
        // Permission module không khai trong app: kernel coi như có phạm vi (chặt hơn).
        const PERMISSION: &str = "shop.things.delete";
        let branch = OrgId::from_uuid(Uuid::from_u128(77));
        let wide_agent = Principal::new(Uuid::from_u128(9), [PERMISSION.to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(ActorKind::Agent);
        let branch_agent = Principal::with_grants(
            Uuid::from_u128(8),
            [(PERMISSION.to_owned(), Grant::new(branch, Scope::Unit))],
        )
        .via_api_key(Uuid::from_u128(11))
        .with_actor_kind(ActorKind::Agent);
        let manager = Principal::with_grants(
            Uuid::from_u128(2),
            [(PERMISSION.to_owned(), Grant::new(branch, Scope::Unit))],
        );
        let branch_head = Principal::with_grants(
            Uuid::from_u128(3),
            [(PERMISSION.to_owned(), Grant::new(branch, Scope::Subtree))],
        );
        let app = TestApp::builder(test)
            .user("boss", 1, &[PERMISSION])
            .principal("manager", manager)
            .principal("branch_head", branch_head)
            .build()
            .await
            .unwrap();
        let approve = |who: &'static str, id: String| {
            let app = &app;
            async move {
                app.post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                    .token(who)
                    .send()
                    .await
                    .unwrap()
            }
        };

        let wide = insert_scoped_request(&app, &wide_agent, PERMISSION).await;
        let refused = approve("manager", wide.clone()).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        assert_eq!(refused.json()["code"], "kernel.approval_out_of_scope");
        let still = app
            .get(&format!("/api/v1/kernel/approvals/{wide}"))
            .token("boss")
            .send()
            .await
            .unwrap();
        assert_eq!(still.json()["data"]["status"], "pending");
        let approved = approve("boss", wide).await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());

        let narrow = insert_scoped_request(&app, &branch_agent, PERMISSION).await;
        let approved = approve("manager", narrow).await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
        assert_eq!(approved.json()["data"]["status"], "approved");

        // Từ chối cũng kiểm phạm vi.
        let wide = insert_scoped_request(&app, &wide_agent, PERMISSION).await;
        let reject = app
            .post(&format!("/api/v1/kernel/approvals/{wide}/reject"))
            .token("manager")
            .json(json!({"reason": "no"}))
            .send()
            .await
            .unwrap();
        assert_eq!(reject.status_code(), StatusCode::FORBIDDEN, "{}", reject.json());
        assert_eq!(reject.json()["code"], "kernel.approval_out_of_scope");
        // Lý do trống: kiểm quyền vẫn đi trước (403, không phải 422).
        let blank = app
            .post(&format!("/api/v1/kernel/approvals/{wide}/reject"))
            .token("manager")
            .json(json!({"reason": "  "}))
            .send()
            .await
            .unwrap();
        assert_eq!(blank.json()["code"], "kernel.approval_out_of_scope", "{}", blank.json());

        // Key agent gắn nhánh (fence): dù chủ key có permission cả khách, agent chỉ với tới nhánh — quản lý cả nhánh
        // duyệt được; quản lý chỉ một đơn vị (không cả nhánh) thì không.
        let fenced = wide_agent.clone().with_fence(branch);
        let fenced_request = insert_scoped_request(&app, &fenced, PERMISSION).await;
        let refused = approve("manager", fenced_request.clone()).await;
        assert_eq!(refused.json()["code"], "kernel.approval_out_of_scope", "{}", refused.json());
        let approved = approve("branch_head", fenced_request).await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
    })
    .await
    .unwrap();
}

/// Duyệt lệnh của agent là cho lệnh chạy: người duyệt phải vừa xác nhận lại (step-up) — mọi lệnh, rủi ro cao hay
/// không; REST và tool MCP `decide_approval` như nhau. Luật tự động không bao giờ quyết.
#[tokio::test]
async fn duyet_lenh_rui_ro_cao_doi_xac_nhan_lai() {
    use autoxide_kernel::access::AccessPath;
    use autoxide_kernel::unstable::access::StepUp;
    TestDatabase::run(async |test| {
        const MOVE: &str = "kernel.tenants.move";
        let window = SignedDuration::from_mins(15);
        let person = |at: Timestamp| {
            Principal::new(Uuid::from_u128(1), [MOVE.to_owned()])
                .with_step_up(StepUp::new(Some(at), window))
        };
        let rule = Principal::new(Uuid::from_u128(1), [MOVE.to_owned()])
            .with_access(AccessPath::Automation(Uuid::now_v7()));
        const SHARE: &str = "kernel.jobs.manage";
        let old = StepUp::new(Some(Timestamp::now() - SignedDuration::from_mins(20)), window);
        let sharer = |step_up: StepUp| {
            Principal::new(Uuid::from_u128(2), [SHARE.to_owned()]).with_step_up(step_up)
        };
        let app = TestApp::builder(test)
            .principal("stale", person(Timestamp::now() - SignedDuration::from_mins(20)))
            .principal("fresh", person(Timestamp::now()))
            .principal("rule", rule)
            .principal("sharer", sharer(old.clone()))
            .principal("marked", sharer(old.with_marked([SHARE.to_owned()])))
            .principal("fresh_sharer", sharer(StepUp::new(Some(Timestamp::now()), window)))
            .build()
            .await
            .unwrap();
        let id = insert_request(&app, 9, MOVE, "pending").await;
        let approve = |who: &'static str| {
            let (app, id) = (&app, id.clone());
            async move {
                app.post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                    .token(who)
                    .send()
                    .await
                    .unwrap()
            }
        };
        let refused = approve("stale").await;
        assert_eq!(refused.status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(refused.json()["code"], "step_up_required");
        let refused = approve("rule").await;
        assert_eq!(refused.json()["code"], "kernel.approval_session_required");
        let stale = app.mcp("stale").await.unwrap();
        let refused = stale
            .call_tool(tool("kernel.decide_approval", json!({"id": id, "decision": "approve"})))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "step_up_required");
        stale.cancel().await.unwrap();
        let fresh = app.mcp("fresh").await.unwrap();
        let approved = fresh
            .call_tool(tool("kernel.decide_approval", json!({"id": id, "decision": "approve"})))
            .await
            .unwrap();
        assert_eq!(approved.structured_content.unwrap()["data"]["status"], "approved");
        fresh.cancel().await.unwrap();

        // Lệnh rủi ro thấp cũng vậy: chương trình không bao giờ bị hỏi, lần duyệt là chỗ duy nhất một người xác nhận —
        // kernel không biết lệnh nào trao quyền (vd `PUT /users/{id}/roles` với role `admin` chỉ mang permission thường).
        let decide = |who: &'static str, id: String| {
            let app = &app;
            async move {
                app.post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                    .token(who)
                    .send()
                    .await
                    .unwrap()
            }
        };
        let low = insert_request(&app, 9, SHARE, "pending").await;
        let refused = decide("marked", low.clone()).await;
        assert_eq!(refused.status_code(), StatusCode::UNAUTHORIZED, "{}", refused.json());
        assert_eq!(refused.json()["code"], "step_up_required");
        let refused = decide("sharer", low.clone()).await;
        assert_eq!(refused.json()["code"], "step_up_required");
        // Từ chối không cho gì chạy: phiên cũ cũng từ chối được, chỉ cần lý do từ 1 tới 500 ký tự.
        let unwanted = insert_request(&app, 9, SHARE, "pending").await;
        let reject = async |reason: String| {
            let path = format!("/api/v1/kernel/approvals/{unwanted}/reject");
            let body = json!({"reason": reason});
            app.post(&path).token("sharer").json(body).send().await.unwrap()
        };
        for reason in ["  ".to_owned(), "x".repeat(501)] {
            let answer = reject(reason).await;
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.json());
            assert_eq!(answer.json()["errors"][0]["field"], "reason");
        }
        let rejected = reject("é".repeat(500)).await;
        assert_eq!(rejected.json()["data"]["status"], "rejected", "{}", rejected.json());
        let approved = decide("fresh_sharer", low).await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
    })
    .await
    .unwrap();
}

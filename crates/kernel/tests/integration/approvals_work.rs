//! Yêu cầu duyệt của agent: yêu cầu chờ vào hộp việc của người quyết được, không vào
//! hộp của người khác; tool MCP liệt kê và quyết như REST.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use jiff::SignedDuration;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn yeu_cau_duyet_vao_hop_viec_va_tool_mcp() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(9), ["kernel.jobs.manage".to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("boss", 1, &["kernel.jobs.manage"])
            .user("other", 2, &[])
            .principal("robot", robot)
            .build()
            .await
            .unwrap();
        // Ghi thẳng một yêu cầu đang chờ (lệnh nào của module nào không quan trọng ở đây).
        use sea_orm::ConnectionTrait;
        let id = Uuid::now_v7();
        let database = app.database().write();
        let backend = database.get_database_backend();
        let tenant =
            autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(app.database().clone())
                .default_tenant()
                .id()
                .as_uuid();
        let insert = sea_orm::sea_query::Query::insert()
            .into_table(sea_orm::sea_query::Alias::new("kernel_approval_requests"))
            .columns(
                [
                    "id",
                    "tenant_id",
                    "requested_by",
                    "api_key_id",
                    "summary",
                    "body_hash",
                    "permissions",
                    "status",
                    "expires_at",
                    "created_at",
                ]
                .map(sea_orm::sea_query::Alias::new),
            )
            .values_panic([
                id.into(),
                tenant.into(),
                Uuid::from_u128(9).into(),
                Uuid::from_u128(10).into(),
                "DELETE /api/v1/shop/things/1".into(),
                "h".into(),
                "[\"kernel.jobs.manage\"]".into(),
                "pending".into(),
                (Timestamp::now() + SignedDuration::from_hours(1)).into(),
                Timestamp::now().into(),
            ])
            .to_owned();
        database.execute_raw(backend.build(&insert)).await.unwrap();

        let work = |who: &'static str| {
            let app = &app;
            async move { app.get("/api/v1/kernel/work").token(who).send().await.unwrap().json() }
        };
        let boss = work("boss").await;
        let keys: Vec<&str> = boss["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["key"].as_str().unwrap())
            .collect();
        assert!(keys.contains(&format!("kernel.approvals:{id}").as_str()), "{boss}");
        let other = work("other").await;
        assert!(
            other["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["source"] != "kernel.approvals"),
            "người không quyết được không thấy: {other}"
        );

        let agent = app.mcp("robot").await.unwrap();
        let listed = agent
            .call_tool(tool("kernel.list_approvals", json!({"status": "pending"})))
            .await
            .unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"][0]["id"], id.to_string());
        let refused = agent
            .call_tool(tool("kernel.decide_approval", json!({"id": id, "decision": "approve"})))
            .await
            .unwrap();
        assert_eq!(refused.structured_content.unwrap()["code"], "kernel.approval_session_required");
        agent.cancel().await.unwrap();

        let person = app.mcp("boss").await.unwrap();
        let rejected = person
            .call_tool(tool(
                "kernel.decide_approval",
                json!({"id": id, "decision": "reject", "reason": "Không"}),
            ))
            .await
            .unwrap();
        assert_eq!(rejected.structured_content.unwrap()["data"]["status"], "rejected");
        person.cancel().await.unwrap();
        let after = work("boss").await;
        assert!(
            after["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["source"] != "kernel.approvals")
        );
        assert_eq!(
            app.get("/api/v1/kernel/approvals?status=rejected")
                .token("robot")
                .send()
                .await
                .unwrap()
                .status_code(),
            StatusCode::OK
        );
    })
    .await
    .unwrap();
}

/// Ghi thẳng một yêu cầu duyệt của `requested_by` cần `permission` (rỗng: lệnh không đòi permission nào), trạng
/// thái `status`.
async fn insert_request(
    app: &TestApp,
    requested_by: u128,
    permission: &str,
    status: &str,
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
                "status",
                "expires_at",
                "created_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            tenant.into(),
            Uuid::from_u128(requested_by).into(),
            "DELETE /api/v1/shop/things/1".into(),
            // Mỗi dòng một hash: hai dòng chờ không credential cùng hash là cùng một lệnh (chỉ mục duy nhất chặn).
            id.to_string().into(),
            if permission.is_empty() { "[]".to_owned() } else { format!("[\"{permission}\"]") }
                .into(),
            status.into(),
            (now + SignedDuration::from_hours(1)).into(),
            now.into(),
        ])
        .to_owned();
    app.database().write().execute(&insert).await.unwrap();
    id.to_string()
}

// Danh sách yêu cầu duyệt phân trang trong database: người duyệt chỉ thấy yêu cầu cần permission mình có (lọc
// trong SQL, không thấy của người khác), theo `next_cursor` tới hết không trùng / sót; trạng thái sai và tham số
// trang sai báo chung một lỗi 422.
#[tokio::test]
async fn yeu_cau_duyet_phan_trang_chi_cai_duoc_xem() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("boss", 1, &["kernel.jobs.manage"])
            .user("other", 2, &[])
            .build()
            .await
            .unwrap();
        let mut visible = Vec::new();
        for index in 0..7 {
            // Xen kẽ: yêu cầu cần permission `boss` có, và yêu cầu cần permission khác (của người khác).
            visible.push(insert_request(&app, 9, "kernel.jobs.manage", "pending").await);
            insert_request(
                &app,
                8,
                "shop_x.delete",
                if index % 2 == 0 { "pending" } else { "rejected" },
            )
            .await;
        }
        insert_request(&app, 9, "kernel.jobs.manage", "rejected").await;
        let walk = async |token: &str, query: &str| -> Vec<String> {
            let mut seen = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut path = format!("/api/v1/kernel/approvals?limit=3&{query}");
                if let Some(cursor) = &cursor {
                    path.push_str(&format!("&cursor={cursor}"));
                }
                let page = app.get(&path).token(token).send().await.unwrap().json();
                seen.extend(
                    page["data"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|a| a["id"].as_str().unwrap().to_owned()),
                );
                match page["pagination"]["next_cursor"].as_str() {
                    Some(next) => cursor = Some(next.to_owned()),
                    None => return seen,
                }
            }
        };
        let mut newest_first = visible.clone();
        newest_first.reverse();
        assert_eq!(walk("boss", "status=pending").await, newest_first);
        assert_eq!(walk("boss", "status=pending&order=asc").await, visible);
        assert_eq!(walk("boss", "").await.len(), 8, "kể cả yêu cầu đã từ chối");
        assert!(
            walk("other", "").await.is_empty(),
            "không quyết được, không phải của mình: không thấy"
        );
        let counted = app
            .get("/api/v1/kernel/approvals?status=pending&count=true")
            .token("boss")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(counted["pagination"]["total"], 7);

        let wrong = app
            .get("/api/v1/kernel/approvals?status=done&limit=0")
            .token("boss")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<String> = wrong.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(fields, ["status", "limit"]);
    })
    .await
    .unwrap();
}

// Tên permission có `_` (ký tự đại diện của `LIKE`): bộ lọc SQL thoát nó, người duyệt vẫn thấy yêu cầu của mình;
// tên chỉ khác ở chỗ `_` không lọt vào.
#[tokio::test]
async fn nguoi_duyet_co_permission_chua_gach_duoi_thay_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("fields", 1, &["kernel.user_flags.manage"])
            .build()
            .await
            .unwrap();
        let mut visible = Vec::new();
        for _ in 0..3 {
            visible.push(insert_request(&app, 9, "kernel.user_flags.manage", "pending").await);
        }
        insert_request(&app, 9, "kernel.userXflags.manage", "pending").await;
        visible.reverse();
        let page = app
            .get("/api/v1/kernel/approvals?status=pending&count=true")
            .token("fields")
            .send()
            .await
            .unwrap()
            .json();
        let ids: Vec<String> = page["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|approval| approval["id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, visible, "{page}");
        assert_eq!(page["pagination"]["total"], 3);
    })
    .await
    .unwrap();
}

// Lệnh không đòi permission (việc của chính người gọi, vd huỷ đơn của mình): chính chủ của agent duyệt trong phiên
// đăng nhập của họ; người khác — kể cả có mọi quyền — không duyệt thay, agent không tự duyệt.
#[tokio::test]
async fn lenh_khong_permission_do_chinh_chu_duyet() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(1), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("owner", 1, &[])
            .user("other", 2, &["kernel.jobs.manage"])
            .principal("robot", robot)
            .build()
            .await
            .unwrap();
        let first = insert_request(&app, 1, "", "pending").await;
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
        let other = decide("other", first.clone()).await;
        assert_ne!(other.status_code(), StatusCode::OK, "người khác không duyệt thay chính chủ");
        let robot = decide("robot", first.clone()).await;
        assert_ne!(robot.status_code(), StatusCode::OK, "agent không tự duyệt");
        let owner = decide("owner", first.clone()).await;
        assert_eq!(owner.status_code(), StatusCode::OK);
        assert_eq!(owner.json()["data"]["status"], "approved");
    })
    .await
    .unwrap();
}

// Lệnh xoá của kernel mang `x-approval`: agent gọi thì chưa có gì chạy, nhận 202
// và yêu cầu duyệt; người gọi cùng lệnh thì chạy thẳng tới handler.
#[tokio::test]
async fn agent_xoa_ten_mien_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(1), ["kernel.domains.manage".to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", robot)
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let agent = app.delete(&path).token("robot").send().await.unwrap();
        assert_eq!(agent.status_code(), StatusCode::ACCEPTED);
        let body = agent.json();
        assert_eq!(body["data"]["status"], "pending", "{body}");
        assert_eq!(body["data"]["permissions"], json!(["kernel.domains.manage"]));
        let person = app.delete(&path).token("owner").send().await.unwrap();
        assert_ne!(person.status_code(), StatusCode::ACCEPTED);
        // Yêu cầu giữ phạm vi của agent lúc xin (để kiểm người duyệt).
        use sea_orm::ConnectionTrait;
        use sea_orm::sea_query::ExprTrait;
        let id = Uuid::parse_str(body["data"]["id"].as_str().unwrap()).unwrap();
        let select = sea_orm::sea_query::Query::select()
            .column(sea_orm::sea_query::Alias::new("requester"))
            .from(sea_orm::sea_query::Alias::new("kernel_approval_requests"))
            .and_where(sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("id")).eq(id))
            .to_owned();
        let row = app.database().read().query_one(&select).await.unwrap().unwrap();
        let requester: Option<String> = row.try_get("", "requester").unwrap();
        let snapshot: serde_json::Value = serde_json::from_str(&requester.unwrap()).unwrap();
        assert!(snapshot.to_string().contains("kernel.domains.manage"), "{snapshot}");
    })
    .await
    .unwrap();
}

// Gửi lại đúng lệnh đang chờ duyệt (cùng `Idempotency-Key`, hay hai request song song) nhận lại CHÍNH yêu cầu đó, không
// tạo thêm; `summary` mang đường dẫn đầy đủ.
#[tokio::test]
async fn gui_lai_lenh_dang_cho_duyet_nhan_lai_yeu_cau_cu() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(1), ["kernel.domains.manage".to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", robot)
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let send = |key: &'static str| {
            let (app, path) = (&app, &path);
            async move {
                loop {
                    let response = app
                        .delete(path)
                        .token("robot")
                        .header("Idempotency-Key", key)
                        .send()
                        .await
                        .unwrap();
                    // Hai request song song cùng key: bên đến sau có thể nhận 409 "đang chạy", gửi lại là nhận kết quả.
                    if response.status_code() != StatusCode::CONFLICT {
                        return response;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        };
        let first = send("same-key").await;
        assert_eq!(first.status_code(), StatusCode::ACCEPTED);
        let first = first.json();
        let id = first["data"]["id"].clone();
        let summary = first["data"]["summary"].as_str().unwrap();
        assert_eq!(summary, format!("DELETE {path}"), "đường dẫn đầy đủ");

        let again = send("same-key").await;
        assert_eq!(again.status_code(), StatusCode::ACCEPTED);
        assert_eq!(again.json()["data"]["id"], id, "lần gửi lại nhận yêu cầu cũ");

        // Song song, cùng key hay khác key, trên một lệnh mới: vẫn một yêu cầu.
        let path2 = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let race = |key: &'static str, path: &String| {
            let app = &app;
            let path = path.clone();
            async move {
                loop {
                    let response = app
                        .delete(&path)
                        .token("robot")
                        .header("Idempotency-Key", key)
                        .send()
                        .await
                        .unwrap();
                    if response.status_code() != StatusCode::CONFLICT {
                        let body = response.json();
                        assert!(body["data"]["id"].is_string(), "{body}");
                        return body["data"]["id"].clone();
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        };
        let (a, b, c) = tokio::join!(race("k1", &path2), race("k1", &path2), race("k2", &path2));
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_ne!(a, id, "lệnh khác thì yêu cầu khác");
        use sea_orm::ConnectionTrait;
        use sea_orm::sea_query::ExprTrait;
        let count = sea_orm::sea_query::Query::select()
            .expr(sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("id")).count())
            .from(sea_orm::sea_query::Alias::new("kernel_approval_requests"))
            .and_where(
                sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("status"))
                    .eq("pending"),
            )
            .to_owned();
        let row = app.database().write().query_one(&count).await.unwrap().unwrap();
        let pending: i64 = row.try_get_by_index(0).unwrap();
        assert_eq!(pending, 2, "hai lệnh, mỗi lệnh một yêu cầu");
    })
    .await
    .unwrap();
}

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
        let approved = decide("fresh_sharer", low).await;
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
    })
    .await
    .unwrap();
}

/// Hộp việc của người duyệt lọc trong SQL: 510 yêu cầu mới hơn mà họ không quyết được (vd một agent lặp mãi một lệnh
/// cần permission khác) không che yêu cầu cũ hơn mà họ quyết được (trước đây đọc 500 dòng mới
/// nhất của khách rồi mới lọc trong bộ nhớ).
#[tokio::test]
async fn yeu_cau_moi_khong_quyet_duoc_khong_che_hop_viec() {
    TestDatabase::run(async |test| {
        let app =
            TestApp::builder(test).user("boss", 1, &["kernel.jobs.manage"]).build().await.unwrap();
        let mine = insert_request(&app, 9, "kernel.jobs.manage", "pending").await;
        for _ in 0..510 {
            insert_request(&app, 8, "kernel.user_flags.manage", "pending").await;
        }
        let work = app.get("/api/v1/kernel/work").token("boss").send().await.unwrap().json();
        let keys: Vec<&str> = work["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["key"].as_str())
            .collect();
        assert!(keys.contains(&format!("kernel.approvals:{mine}").as_str()), "{work}");
    })
    .await
    .unwrap();
}

// ---- Lệnh cùng đuôi đường dẫn ở hai module, và các trường hợp không được trả lại yêu cầu cũ ----

mod same_tail {
    use autoxide_kernel::access::Permission;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::http::endpoint;
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use autoxide_kernel::response::{Data, Problem};
    use autoxide_kernel::routes;

    pub const RVA: Permission = Permission::new("rva.run", "Run in A.");
    pub const RVB: Permission = Permission::new("rvb.run", "Run in B.");

    /// Run in module A; an agent's call waits for approval.
    #[endpoint(post, path = "/run", permission = "rva.run", approval = "agent",
        responses((status = 200, description = "Ran.", body = Data<String>), (status = 409, description = "No.", body = Problem)))]
    async fn run_a() -> Data<String> {
        Data { data: "a".to_owned() }
    }

    /// Run in module B; an agent's call waits for approval.
    #[endpoint(post, path = "/run", permission = "rvb.run", approval = "agent",
        responses((status = 200, description = "Ran.", body = Data<String>), (status = 409, description = "No.", body = Problem)))]
    async fn run_b() -> Data<String> {
        Data { data: "b".to_owned() }
    }

    pub struct A;
    pub struct B;

    impl Module for A {
        fn manifest(&self) -> Manifest {
            Manifest::new("rva", "").permissions([RVA])
        }
        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.routes(routes![run_a])
        }
    }

    impl Module for B {
        fn manifest(&self) -> Manifest {
            Manifest::new("rvb", "").permissions([RVB])
        }
        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.routes(routes![run_b])
        }
    }
}

fn agent_with(user: u128, key: u128, permissions: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(user), permissions.iter().map(|p| (*p).to_owned()))
        .via_api_key(Uuid::from_u128(key))
        .with_actor_kind(ActorKind::Agent)
}

#[tokio::test]
async fn hai_module_cung_duoi_duong_dan_khong_dung_chung_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("owner_a", 1, &["rva.run"])
            .principal("robot", agent_with(9, 10, &["rva.run", "rvb.run"]))
            .module(same_tail::A)
            .module(same_tail::B)
            .build()
            .await
            .unwrap();
        let ask = |path: &'static str| {
            let app = &app;
            async move { app.post(path).token("robot").json(json!({})).send().await.unwrap() }
        };
        let a = ask("/api/v1/rva/run").await;
        assert_eq!(a.status_code(), StatusCode::ACCEPTED);
        let a = a.json();
        let b = ask("/api/v1/rvb/run").await;
        assert_eq!(b.status_code(), StatusCode::ACCEPTED);
        let b = b.json();
        assert_ne!(a["data"]["id"], b["data"]["id"], "hai lệnh khác module là hai yêu cầu");
        assert_eq!(a["data"]["summary"], "POST /api/v1/rva/run");
        assert_eq!(b["data"]["summary"], "POST /api/v1/rvb/run");

        // Duyệt yêu cầu của A (người duyệt chỉ có quyền của A), rồi dùng nó cho lệnh của B: bị từ chối.
        let id_a = a["data"]["id"].as_str().unwrap();
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{id_a}/approve"))
            .token("owner_a")
            .send()
            .await
            .unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK);
        let stolen = app
            .post("/api/v1/rvb/run")
            .token("robot")
            .header("Autoxide-Approval", id_a)
            .json(json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(stolen.status_code(), StatusCode::CONFLICT);
        assert_eq!(stolen.json()["code"], "kernel.approval_invalid");
        let own = app
            .post("/api/v1/rva/run")
            .token("robot")
            .header("Autoxide-Approval", id_a)
            .json(json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(own.status_code(), StatusCode::OK, "{}", own.json());
    })
    .await
    .unwrap();
}

// Gửi lại KHÔNG có key (tuần tự và song song) nhận lại yêu cầu cũ; yêu cầu đã quyết / đã dùng / hết hạn không bị trả lại;
// credential, người, khách khác ra yêu cầu khác.
#[tokio::test]
async fn gui_lai_khong_key_va_cac_truong_hop_khong_tra_lai_yeu_cau_cu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", agent_with(1, 10, &["kernel.domains.manage"]))
            .principal("other_key", agent_with(1, 11, &["kernel.domains.manage"]))
            .principal("other_user", agent_with(2, 12, &["kernel.domains.manage"]))
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
        let ask = |who: &'static str| {
            let (app, path) = (&app, &path);
            async move {
                let response = app.delete(path).token(who).send().await.unwrap();
                assert_eq!(response.status_code(), StatusCode::ACCEPTED);
                response.json()["data"]["id"].as_str().unwrap().to_owned()
            }
        };
        let first = ask("robot").await;
        assert_eq!(ask("robot").await, first, "tuần tự, không key");
        let (a, b) = tokio::join!(ask("robot"), ask("robot"));
        assert_eq!((a, b), (first.clone(), first.clone()), "song song, không key");
        // Credential khác, người khác: yêu cầu khác.
        let other_key = ask("other_key").await;
        let other_user = ask("other_user").await;
        assert!(other_key != first && other_user != first && other_key != other_user);

        // Đã duyệt (chưa dùng): lệnh gửi lại KHÔNG kèm header không nhận lại yêu cầu đã duyệt, mà chờ yêu cầu mới.
        let decide = |id: String, verb: &'static str| {
            let app = &app;
            async move {
                app.post(&format!("/api/v1/kernel/approvals/{id}/{verb}"))
                    .token("owner")
                    .json(json!({"reason": "no"}))
                    .send()
                    .await
                    .unwrap()
                    .status_code()
            }
        };
        assert_eq!(decide(first.clone(), "approve").await, StatusCode::OK);
        let after_approve = ask("robot").await;
        assert_ne!(after_approve, first, "yêu cầu đã duyệt không được trả lại");
        // Bị từ chối: cũng không trả lại.
        assert_eq!(decide(after_approve.clone(), "reject").await, StatusCode::OK);
        assert_ne!(ask("robot").await, after_approve);
        // Đã dùng: duyệt rồi dùng với header, sau đó gửi lại không header ra yêu cầu mới.
        let pending = ask("robot").await;
        assert_eq!(decide(pending.clone(), "approve").await, StatusCode::OK);
        let used = app
            .delete(&path)
            .token("robot")
            .header("Autoxide-Approval", &pending)
            .send()
            .await
            .unwrap();
        assert_ne!(used.status_code(), StatusCode::ACCEPTED);
        assert_ne!(ask("robot").await, pending);
        // Hết hạn: đẩy `expires_at` về quá khứ, gửi lại ra yêu cầu mới (dòng cũ thành `expired`).
        use sea_orm::ConnectionTrait;
        use sea_orm::sea_query::{Alias, ExprTrait, Query};
        let current = ask("robot").await;
        let expire = Query::update()
            .table(Alias::new("kernel_approval_requests"))
            .value(Alias::new("expires_at"), Timestamp::now() - SignedDuration::from_hours(1))
            .and_where(
                sea_orm::sea_query::Expr::col(Alias::new("id"))
                    .eq(Uuid::parse_str(&current).unwrap()),
            )
            .to_owned();
        let write = app.database().write();
        write.execute_raw(write.get_database_backend().build(&expire)).await.unwrap();
        let fresh = ask("robot").await;
        assert_ne!(fresh, current, "yêu cầu hết hạn không được trả lại");
    })
    .await
    .unwrap();
}

// Con trỏ gắn với `order`: REST và MCP cùng trả 422 `validation_failed` / `order_mismatch` khi đổi `order` giữa chừng.
#[tokio::test]
async fn doi_order_giua_chung_la_422_o_ca_rest_lan_mcp() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", agent_with(1, 10, &["kernel.domains.manage"]))
            .build()
            .await
            .unwrap();
        for _ in 0..2 {
            let path = format!("/api/v1/kernel/domains/{}", Uuid::now_v7());
            let asked = app.delete(&path).token("robot").send().await.unwrap();
            assert_eq!(asked.status_code(), StatusCode::ACCEPTED);
        }
        let first =
            app.get("/api/v1/kernel/approvals?limit=1").token("owner").send().await.unwrap();
        let cursor = first.json()["pagination"]["next_cursor"].as_str().unwrap().to_owned();

        let flipped = app
            .get(&format!("/api/v1/kernel/approvals?limit=1&order=asc&cursor={cursor}"))
            .token("owner")
            .send()
            .await
            .unwrap();
        assert_eq!(flipped.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = flipped.json();
        assert_eq!(body["code"], "validation_failed", "{body}");
        assert_eq!(body["errors"][0]["field"], "cursor");
        assert_eq!(body["errors"][0]["code"], "order_mismatch");
        let kept = app
            .get(&format!("/api/v1/kernel/approvals?limit=1&order=desc&cursor={cursor}"))
            .token("owner")
            .send()
            .await
            .unwrap();
        assert_eq!(kept.status_code(), StatusCode::OK);

        let client = app.mcp("owner").await.unwrap();
        let refused = client
            .call_tool(tool(
                "kernel.list_approvals",
                json!({"limit": 1, "order": "asc", "cursor": cursor}),
            ))
            .await
            .unwrap();
        let result = refused.structured_content.unwrap();
        assert_eq!(result["code"], "validation_failed", "{result}");
        assert_eq!(result["errors"][0]["code"], "order_mismatch", "{result}");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

// Đường dẫn dài hơn cột `summary` (600 ký tự): yêu cầu vẫn ghi được trên cả hai database, summary bị cắt.
#[tokio::test]
async fn duong_dan_dai_hon_cot_summary_van_ghi_duoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("owner", 1, &["kernel.domains.manage"])
            .principal("robot", agent_with(1, 10, &["kernel.domains.manage"]))
            .build()
            .await
            .unwrap();
        let path = format!("/api/v1/kernel/domains/{}", "a".repeat(900));
        let asked = app.delete(&path).token("robot").send().await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.json());
        let summary = asked.json()["data"]["summary"].as_str().unwrap().to_owned();
        assert_eq!(summary.chars().count(), 600);
        assert!(summary.starts_with("DELETE /api/v1/kernel/domains/aaa"));
        let again = app.delete(&path).token("robot").send().await.unwrap();
        assert_eq!(again.json()["data"]["id"], asked.json()["data"]["id"]);
    })
    .await
    .unwrap();
}

//! Nhóm con của `approvals_work`: xem `super`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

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
        assert!(
            summary.starts_with("DELETE /api/v1/kernel/domains/aaa") && summary.ends_with("a…")
        );
        // Người duyệt vẫn thấy đủ đường dẫn.
        let shown = asked.json()["data"]["details"]["fields"][0].clone();
        assert_eq!(shown["name"], "@path");
        assert_eq!(shown["value"], json!(path).to_string());
        let again = app.delete(&path).token("robot").send().await.unwrap();
        assert_eq!(again.json()["data"]["id"], asked.json()["data"]["id"]);
    })
    .await
    .unwrap();
}

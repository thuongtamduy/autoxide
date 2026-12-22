//! Tên miền riêng gắn với nút của cây tổ chức (`PATCH /domains/{id}`) và hai khách xác minh đồng thời. Dùng chung
//! dựng sẵn của `super`.

use super::*;

/// Cây tổ chức giả: mỗi khách (theo slug) có đúng một nút.
struct Orgs(Vec<(&'static str, Uuid)>);

#[async_trait::async_trait]
impl OrgNodes for Orgs {
    async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
        Ok(self.0.iter().any(|(slug, id)| *slug == tenant.slug() && *id == org.as_uuid()))
    }
}

/// Module thử công bố cây tổ chức giả, như module `organizations` làm.
pub(super) struct OrgsModule(pub(super) Vec<(&'static str, Uuid)>);

impl Module for OrgsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("orgs", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn OrgNodes>(Arc::new(Orgs(self.0.clone())))
    }
}

/// Payload các event `kernel.domain_updated` của khách `tenant`, theo thứ tự ghi.
async fn updates(tenant: &TenantContext) -> Vec<Value> {
    use sea_orm::sea_query::ExprTrait as _;
    let select = Query::select()
        .column(Alias::new("payload"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq("kernel.domain_updated"))
        .order_by(Alias::new("id"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await.unwrap();
    rows.iter()
        .map(|row| serde_json::from_str(&row.try_get::<String>("", "payload").unwrap()).unwrap())
        .collect()
}

pub(super) async fn attach(
    app: &TestApp,
    token: &str,
    id: &str,
    body: Value,
) -> (StatusCode, Value) {
    let answer = app
        .patch(&format!("/api/v1/kernel/domains/{id}"))
        .token(token)
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn gan_ten_mien_voi_nut_cua_khach() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "admin-a", 1, &[MANAGE])
            .user_in("b", "admin-b", 2, &[MANAGE])
            .user_in("a", "reader-a", 3, &[])
            .module(OrgsModule(vec![("a", store_a), ("b", store_b)]))
            .build()
            .await
            .unwrap();
        let (_, added) = add(&app, "admin-a", "store-a.test").await;
        let id = added["data"]["id"].as_str().unwrap().to_owned();
        assert!(added["data"]["org_id"].is_null(), "{added}");

        // Gắn với nút của khách: trả `org_id`, không đổi trạng thái hay token.
        let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": store_a})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["org_id"], json!(store_a));
        assert_eq!(body["data"]["status"], "pending");
        assert_eq!(body["data"]["record"], added["data"]["record"]);
        assert_eq!(body["data"]["updated_at"], added["data"]["updated_at"]);
        let a = app.tenant("a").await.unwrap();
        assert_eq!(events(&a).await, ["kernel.domain_added", "kernel.domain_updated"]);
        // Gửi lại đúng giá trị: không đổi gì, không thêm event.
        let (status, _) = attach(&app, "admin-a", &id, json!({"org_id": store_a})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(events(&a).await.len(), 2);
        // Danh sách cũng mang `org_id`.
        let list = app.get("/api/v1/kernel/domains").token("admin-a").send().await.unwrap();
        assert_eq!(list.json()["data"][0]["org_id"], json!(store_a));

        // Nút của khách khác, nút không có: 422 ở ô `org_id`, không đổi gì.
        for other in [store_b, Uuid::now_v7()] {
            let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": other})).await;
            assert_eq!(
                (status, body["code"].as_str(), body["errors"][0]["field"].as_str()),
                (StatusCode::UNPROCESSABLE_ENTITY, Some("validation_failed"), Some("org_id")),
                "{body}"
            );
            assert_eq!(body["errors"][0]["code"], "not_found", "{body}");
        }
        // Thiếu `org_id` (phải gửi `null` rõ ràng), sai kiểu, thừa trường: 422.
        for bad in [json!({}), json!({"org_id": "store"}), json!({"org_id": null, "status": "x"})] {
            let (status, body) = attach(&app, "admin-a", &id, bad.clone()).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
        }
        // Khách khác không đụng được; thiếu permission: 403; không có: 404.
        let (status, body) = attach(&app, "admin-b", &id, json!({"org_id": store_b})).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("tenant_domain_not_found")),
            "{body}"
        );
        let (status, body) = attach(&app, "reader-a", &id, json!({"org_id": null})).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );
        let missing = Uuid::now_v7().to_string();
        let (status, _) = attach(&app, "admin-a", &missing, json!({"org_id": null})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let list = app.get("/api/v1/kernel/domains").token("admin-a").send().await.unwrap();
        assert_eq!(list.json()["data"][0]["org_id"], json!(store_a));

        // Xác minh xong vẫn giữ nút; gỡ bằng `null`.
        let record = &added["data"]["record"];
        app.dns().set_txt(record["name"].as_str().unwrap(), &[record["value"].as_str().unwrap()]);
        let (_, verified) = verify(&app, "admin-a", &id).await;
        assert_eq!(
            (&verified["data"]["status"], &verified["data"]["org_id"]),
            (&json!("verified"), &json!(store_a))
        );
        let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": null})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["data"]["org_id"].is_null());
        assert_eq!(body["data"]["status"], "verified");
        assert_eq!(
            events(&a).await,
            [
                "kernel.domain_added",
                "kernel.domain_updated",
                "kernel.domain_verified",
                "kernel.domain_updated"
            ]
        );
        // Event mang nút mới và nút cũ.
        let payloads = updates(&a).await;
        assert_eq!(
            (&payloads[0]["org_id"], &payloads[0]["previous_org_id"]),
            (&json!(store_a), &Value::Null)
        );
        assert_eq!(
            (&payloads[1]["org_id"], &payloads[1]["previous_org_id"]),
            (&Value::Null, &json!(store_a))
        );

        // Tool MCP dùng chung service.
        let client = app.mcp("admin-a").await.unwrap();
        let updated = client
            .call_tool(tool("kernel.update_domain", json!({"id": id, "org_id": store_a})))
            .await
            .unwrap();
        assert_eq!(updated.structured_content.unwrap()["data"]["org_id"], json!(store_a));
        let denied = client
            .call_tool(tool("kernel.update_domain", json!({"id": id, "org_id": store_b})))
            .await
            .unwrap();
        assert_eq!(denied.is_error, Some(true));
        client.cancel().await.unwrap();

        // Đã thu hồi: 409, kể cả khi gửi `null`. Thêm lại tên miền thì bắt đầu không gắn nút nào.
        let gone = app
            .delete(&format!("/api/v1/kernel/domains/{id}"))
            .token("admin-a")
            .send()
            .await
            .unwrap();
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT);
        for body in [json!({"org_id": null}), json!({"org_id": store_a})] {
            let (status, answer) = attach(&app, "admin-a", &id, body).await;
            assert_eq!(
                (status, answer["code"].as_str()),
                (StatusCode::CONFLICT, Some("tenant_domain_revoked")),
                "{answer}"
            );
        }
        let (_, again) = add(&app, "admin-a", "store-a.test").await;
        assert!(again["data"]["org_id"].is_null(), "{again}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chua_co_cay_to_chuc_thi_chi_nhan_null() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, added) = add(&app, "admin-a", "plain-a.test").await;
        let id = added["data"]["id"].as_str().unwrap().to_owned();
        let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": Uuid::now_v7()})).await;
        assert_eq!(
            (status, body["errors"][0]["field"].as_str(), body["errors"][0]["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("org_id"), Some("unsupported")),
            "{body}"
        );
        assert!(body["errors"][0]["detail"].as_str().unwrap().contains("send `null`"), "{body}");
        let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": null})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["data"]["org_id"].is_null());
        let a = app.tenant("a").await.unwrap();
        assert_eq!(events(&a).await, ["kernel.domain_added"], "nothing changed, no event");
    })
    .await
    .unwrap();
}

/// Hai khách cùng chờ một tên miền và cùng xác minh ĐỒNG THỜI (cả hai bản ghi TXT có
/// thật): đúng một bên `verified`, bên kia nhận kết quả thua (`failed`, lý do rõ), không lỗi 500. Khách thứ ba
/// không có bản ghi nào xác minh sau đó cũng thua ngay, không phải chờ thêm.
#[tokio::test]
async fn hai_khach_xac_minh_dong_thoi_chi_mot_ben_duoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .tenant("c")
            .user_in("a", "admin-a", 1, &[MANAGE])
            .user_in("b", "admin-b", 2, &[MANAGE])
            .user_in("c", "admin-c", 3, &[MANAGE])
            .build()
            .await
            .unwrap();
        let mut claims = Vec::new();
        for token in ["admin-a", "admin-b", "admin-c"] {
            let (status, body) = add(&app, token, "race.test").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            claims.push((
                token,
                body["data"]["id"].as_str().unwrap().to_owned(),
                body["data"]["record"].clone(),
            ));
        }
        let name = claims[0].2["name"].as_str().unwrap().to_owned();
        let values: Vec<String> = claims[..2]
            .iter()
            .map(|(_, _, record)| record["value"].as_str().unwrap().to_owned())
            .collect();
        app.dns().set_txt(&name, &values.iter().map(String::as_str).collect::<Vec<_>>());

        let (first, second) = tokio::join!(
            verify(&app, claims[0].0, &claims[0].1),
            verify(&app, claims[1].0, &claims[1].1)
        );
        let mut statuses = Vec::new();
        for (status, body) in [first, second] {
            assert_eq!(status, StatusCode::OK, "{body}");
            statuses.push(body["data"]["status"].as_str().unwrap().to_owned());
            if body["data"]["status"] == "failed" {
                assert!(
                    body["data"]["check_error"].as_str().unwrap().contains("Another tenant"),
                    "{body}"
                );
            }
        }
        statuses.sort();
        assert_eq!(statuses, ["failed", "verified"], "đúng một khách thắng");

        // Khách `c` không có bản ghi TXT: thua ngay (`failed` kèm lý do), không còn `pending` chờ vô ích.
        let (status, body) = verify(&app, claims[2].0, &claims[2].1).await;
        assert_eq!(
            (status, body["data"]["status"].as_str()),
            (StatusCode::OK, Some("failed")),
            "{body}"
        );
        assert!(body["data"]["check_error"].as_str().unwrap().contains("Another tenant"), "{body}");
    })
    .await
    .unwrap();
}

/// nhánh "trùng unique index" (`check_on` → `lost_race`) được đi qua chắc chắn, không nhờ hai lượt tình cờ xen
/// kẽ: lượt xác minh của `b` dừng giữa lúc tra DNS và lúc ghi, đúng lúc đó `a` thành `verified` (như lượt của `a` vừa
/// ghi xong) — lượt ghi của `b` vấp unique index một phần trên `verified` và thành `failed` kèm lý do, không lỗi 500.
#[tokio::test]
async fn thua_cuoc_dua_o_lan_ghi_thanh_failed() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut claims = Vec::new();
        for token in ["admin-a", "admin-b"] {
            let (status, body) = add(&app, token, "lost.test").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            claims.push(body["data"].clone());
        }
        let name = claims[0]["record"]["name"].as_str().unwrap().to_owned();
        let value = claims[1]["record"]["value"].as_str().unwrap().to_owned();
        app.dns().set_txt(&name, &[&value]);

        let hold = app.dns().hold();
        let b_id = claims[1]["id"].as_str().unwrap().to_owned();
        let a_id: Uuid = claims[0]["id"].as_str().unwrap().parse().unwrap();
        let a_wins = async {
            // `b` đã qua bước "khách khác đã xác minh chưa" và đang tra DNS: `a` thắng đúng lúc này.
            hold.started().await;
            use sea_orm::sea_query::ExprTrait as _;
            let win = Query::update()
                .table(Alias::new("kernel_tenant_domains"))
                .value(Alias::new("status"), "verified")
                .and_where(Expr::col(Alias::new("id")).eq(a_id))
                .to_owned();
            app.database().write().execute(&win).await.unwrap();
            hold.release();
        };
        let ((status, body), ()) = tokio::join!(verify(&app, "admin-b", &b_id), a_wins);
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["status"], "failed", "{body}");
        assert!(body["data"]["check_error"].as_str().unwrap().contains("Another tenant"), "{body}");
        assert_eq!(domain_of(&app, "lost.test").await["status"], "verified", "a keeps it");
    })
    .await
    .unwrap();
}

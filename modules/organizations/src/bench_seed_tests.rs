//! Test của `organizations.bench_seed` (file riêng: luật `raw-database` của `cargo xtask check` miễn file `*_tests.rs`).

use autoxide_testkit::bench_seed::CONFIRM;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::*;

const PERMISSIONS: [&str; 4] = [
    "organizations.units.read",
    "organizations.units.write",
    "organizations.units.manage",
    "organizations.groups.manage",
];

async fn call(app: &TestApp, method: Method, uri: &str, body: Option<Value>) -> Value {
    let mut request = app.request(method, &format!("/api/v1/organizations{uri}")).token("admin");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let body = answer.json();
    assert!(status == StatusCode::OK || status == StatusCode::CREATED, "{uri}: {body}");
    body
}

fn ids_of(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn chia_tang_theo_count_va_do_sau() {
    assert_eq!(level_sizes(10_000, 8), [10, 100, 1_000, 8_890]);
    assert_eq!(level_sizes(1_500, 8), [1, 15, 150, 1_334]);
    assert_eq!(level_sizes(10_000, 2), [10, 9_990]);
    assert_eq!(level_sizes(3, 8), [1, 1, 1]);
}

#[tokio::test]
async fn sinh_cay_hop_le_tao_them_nut_con_roi_tu_choi_lan_hai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &PERMISSIONS)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
        bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[Uuid::from_u128(1)]).unwrap();
        let directory = app.api::<dyn OrgDirectory>().unwrap();
        let task = task(app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())), directory, 8);
        let raw = [
            format!("confirm={CONFIRM}"),
            "count=1500".to_owned(),
            format!("ids={}", ids.display()),
        ];
        let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
        assert!(
            report.starts_with("Made 1500 organization units (per level: 1, 15, 150, 1334), 150 groups with 15000 members"),
            "{report}"
        );
        let all = autoxide_testkit::all_tenants(app.database());
        assert_eq!(all.read().find::<Unit>().count().await.unwrap(), 1501);
        assert_eq!(all.read().find::<GroupMember>().count().await.unwrap(), 15_000);

        // Trang đầu và trang sau của danh sách nút.
        let first = call(&app, Method::GET, "/units?limit=50", None).await;
        assert_eq!(ids_of(&first).len(), 50);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let second = call(&app, Method::GET, &format!("/units?limit=50&cursor={cursor}"), None).await;
        assert_eq!(ids_of(&second).len(), 50);
        assert!(ids_of(&first).iter().all(|id| !ids_of(&second).contains(id)));
        // Lọc theo cha và loại.
        let region = bench_seed::read_ids(&ids, REGIONS_KEY).unwrap()[0];
        let areas = call(&app, Method::GET, &format!("/units?parent_id={region}&limit=50"), None).await;
        assert_eq!(ids_of(&areas).len(), 15);
        let stores = call(&app, Method::GET, "/units?type=store&limit=100", None).await;
        assert_eq!(ids_of(&stores).len(), 100);
        assert!(stores["pagination"]["next_cursor"].is_string());

        // Cây gieo hợp lệ: thêm một nút con dưới một cửa hàng qua service, tổ tiên đủ bốn tầng.
        let store = bench_seed::read_ids(&ids, STORES_KEY).unwrap()[0];
        let created = call(
            &app,
            Method::POST,
            "/units",
            Some(json!({"parent_id": store, "unit_type": "team", "name": "Team mới"})),
        )
        .await;
        assert_eq!(created["data"]["status"], "active", "{created}");
        let id = created["data"]["id"].as_str().unwrap();
        let ancestors = call(&app, Method::GET, &format!("/units/{id}/ancestors"), None).await;
        let chain = ids_of(&ancestors);
        assert_eq!(chain.len(), 4, "{ancestors}");
        assert_eq!(chain[0], store.to_string());
        assert_eq!(chain[3], root_of(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT).as_uuid().to_string());

        // Thành viên một nhóm: 100 nút, trang 50.
        let group = bench_seed::read_ids(&ids, GROUPS_KEY).unwrap()[0];
        let members = call(&app, Method::GET, &format!("/groups/{group}/members?limit=50"), None).await;
        assert_eq!(members["data"].as_array().unwrap().len(), 50);
        let detail = call(&app, Method::GET, &format!("/groups/{group}"), None).await;
        assert_eq!(detail["data"]["member_count"], 100, "{detail}");

        // Lần hai: khách đã có nút → từ chối.
        let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
        assert_eq!(error.code(), "task_refused");
        std::fs::remove_file(ids).unwrap();
    })
    .await
    .unwrap();
}

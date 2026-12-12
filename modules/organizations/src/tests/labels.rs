//! Tên nút trong chi tiết yêu cầu duyệt (`labels` cạnh `org_id` / `org_ids`), trên cả SQLite và Postgres: người đọc
//! chỉ thấy tên nút trong phạm vi `organizations.units.read` của họ, không bao giờ tên nút của khách khác.

use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, ValidJson, Validate, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ALL, build, expect, id, org, tree};

// Lệnh thử mượn một permission thật không theo nút của module (không khai permission thử: câu mô tả phải có bản
// dịch trong locale thật).
const RUN: &str = "organizations.types.manage";

/// A command about units.
// Handler không đọc trường nào: thân chỉ để người duyệt xem.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Validate, Schema)]
struct Target {
    org_id: Uuid,
    org_ids: Vec<Uuid>,
    note: String,
}

/// Run the probe on units; an agent's call waits for approval.
#[endpoint(
    post,
    path = "/run",
    permission = "organizations.types.manage",
    approval = "agent",
    request_body = Target,
    responses((status = 200, description = "Done.", body = String))
)]
async fn run(ValidJson(_target): ValidJson<Target>) -> String {
    "done".to_owned()
}

/// Module thử: một lệnh cần duyệt có `org_id` / `org_ids`.
struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let routes: Routes = routes![run];
        context.routes(routes)
    }
}

fn labels(approval: &Value, field: &str) -> Value {
    let fields = approval["details"]["fields"].as_array().unwrap();
    let found = fields.iter().find(|item| item["name"] == field).unwrap();
    found.get("labels").cloned().unwrap_or(Value::Null)
}

#[tokio::test]
async fn ten_nut_theo_pham_vi_nguoi_doc_khong_lo_khach_khac() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let r1 = tree.r1.clone();
        let root = root_of(DEFAULT_TENANT);
        let app = build(test, move |builder| {
            let robot = Principal::new(Uuid::from_u128(7), [RUN.to_owned()])
                .via_api_key(Uuid::from_u128(70))
                .with_actor_kind(ActorKind::Agent);
            // Quyết được (`organizations.types.manage` không theo nút) nhưng chỉ đọc nút trong nhánh R1.
            let north = Principal::with_grants(
                Uuid::from_u128(5),
                [
                    (RUN.to_owned(), Grant::new(root, Scope::Tenant)),
                    ("organizations.units.read".to_owned(), Grant::new(org(&r1), Scope::Subtree)),
                ],
            );
            builder
                .module(Probe)
                .principal("robot", robot)
                .principal("north", north)
                .user("boss", 9, &[RUN, "organizations.units.read"])
                .user("blind", 10, &[RUN])
                .tenant("acme")
                .principal_in(
                    "acme",
                    "acme-admin",
                    Principal::new(Uuid::from_u128(11), ALL.map(str::to_owned)),
                )
        })
        .await;
        // Nút của khách khác: cùng dạng ID, không bao giờ có tên ở khách này.
        expect(
            &app,
            "POST",
            "/unit-types",
            "acme-admin",
            Some(json!({"code": "store", "name": "Store"})),
            StatusCode::CREATED,
        )
        .await;
        let acme_root = expect(&app, "GET", "/units", "acme-admin", None, StatusCode::OK).await;
        let acme_root = acme_root["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["parent_id"].is_null())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let body =
            json!({"parent_id": acme_root, "unit_type": "store", "name": "Acme Secret Store"});
        let foreign =
            id(&expect(&app, "POST", "/units", "acme-admin", Some(body), StatusCode::CREATED)
                .await);

        let body = json!({"org_id": tree.s1, "org_ids": [tree.r1, tree.r2, foreign], "note": "x"});
        let asked = app
            .post("/api/v1/probe/run")
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let approval = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let read = async |who: &str| {
            let answer = app
                .get(&format!("/api/v1/kernel/approvals/{approval}"))
                .token(who)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{who}: {}", answer.text());
            answer.json()["data"].clone()
        };

        // Đọc mọi nút: tên của cả ba nút của khách này, không có nút của `acme`.
        let boss = read("boss").await;
        assert_eq!(labels(&boss, "org_id"), json!({tree.s1.as_str(): "Store Hà Nội"}));
        assert_eq!(
            labels(&boss, "org_ids"),
            json!({tree.r1.as_str(): "Region North", tree.r2.as_str(): "Region South"})
        );
        assert!(!boss.to_string().contains("Acme Secret Store"), "{boss}");
        // Chỉ nhánh R1: R2 chỉ là ID.
        let north = read("north").await;
        assert_eq!(labels(&north, "org_id"), json!({tree.s1.as_str(): "Store Hà Nội"}));
        assert_eq!(labels(&north, "org_ids"), json!({tree.r1.as_str(): "Region North"}));
        assert!(!north.to_string().contains("Region South"), "{north}");
        // Không có `organizations.units.read`: không tên nào, chi tiết vẫn đủ.
        let blind = read("blind").await;
        assert_eq!(labels(&blind, "org_id"), Value::Null, "{blind}");
        assert_eq!(labels(&blind, "org_ids"), Value::Null, "{blind}");
        assert!(blind["details"]["fields"].as_array().unwrap().len() == 3, "{blind}");
    })
    .await
    .unwrap();
}

//! Khách tạo trong lúc một module tắt nhận dữ liệu khởi đầu của module đó khi nó được bật lại (bước 70 P9):
//! tạo khách qua REST ở bản cài có module tắt, rồi bật module (dựng lại app trên cùng database) và chạy worker.
//! Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantSeed};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Query};
use serde_json::json;
use uuid::Uuid;

/// Module có dữ liệu khởi đầu: ghi lại khách nào đã được gieo.
struct Seedy(Arc<Mutex<Vec<Uuid>>>);

struct Recorder(Arc<Mutex<Vec<Uuid>>>);

#[async_trait::async_trait]
impl TenantSeed for Recorder {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
        self.0.lock().unwrap().push(tenant.id().as_uuid());
        Ok(())
    }
}

impl Module for Seedy {
    fn manifest(&self) -> Manifest {
        Manifest::new("seedy", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn TenantSeed>(Arc::new(Recorder(self.0.clone())))
    }
}

async fn marked(app: &TestApp) -> Vec<String> {
    let select = Query::select()
        .column(Alias::new("module"))
        .from(Alias::new("kernel_dormant_seeds"))
        .to_owned();
    let rows = app.database().write().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get::<String>("", "module").unwrap()).collect()
}

#[tokio::test]
async fn khach_tao_luc_module_tat_nhan_du_lieu_khoi_dau_khi_bat_lai() {
    TestDatabase::run(async |test| {
        let seeded = Arc::new(Mutex::new(Vec::new()));
        // Bản cài có `seedy` tắt: tạo khách, bộ gieo của `seedy` không chạy.
        let off = TestApp::builder(test)
            .module_turned_off(Seedy(seeded.clone()))
            .multi_tenant()
            .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
            .build()
            .await
            .unwrap();
        let answer = off
            .post("/api/v1/kernel/tenants")
            .token("platform")
            .json(json!({"slug": "late", "name": "Late"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.json());
        let late: Uuid = answer.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        assert!(seeded.lock().unwrap().is_empty());
        assert_eq!(marked(&off).await, vec!["seedy".to_owned()]);
        drop(off);

        // Bật lại `seedy`: job theo lịch của kernel gieo cho khách đó, đúng một lần, rồi xoá dấu.
        let on = TestApp::builder(test)
            .empty_database()
            .module(Seedy(seeded.clone()))
            .multi_tenant()
            .build()
            .await
            .unwrap();
        let worker = on.modules().worker(4).unwrap();
        for _ in 0..5 {
            if worker.run_once().await.unwrap() == 0 {
                break;
            }
        }
        assert_eq!(*seeded.lock().unwrap(), vec![late]);
        assert!(marked(&on).await.is_empty());
        // Chạy worker lại: không gieo thêm.
        worker.run_once().await.unwrap();
        assert_eq!(*seeded.lock().unwrap(), vec![late]);
    })
    .await
    .unwrap();
}

/// Hai worker chạy cùng lúc trên nhiều khách: mỗi khách được gieo đúng một lần (job của khách, giữ bằng lease
/// của hàng đợi), mọi dấu bị xoá.
#[tokio::test]
async fn hai_worker_dong_thoi_gieo_moi_khach_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let seeded = Arc::new(Mutex::new(Vec::new()));
        let off = TestApp::builder(test)
            .module_turned_off(Seedy(seeded.clone()))
            .multi_tenant()
            .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
            .build()
            .await
            .unwrap();
        let mut created = Vec::new();
        for slug in ["one", "two", "three", "four"] {
            let answer = off
                .post("/api/v1/kernel/tenants")
                .token("platform")
                .json(json!({"slug": slug, "name": slug}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), 201, "{}", answer.json());
            created.push(answer.json()["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap());
        }
        drop(off);

        let on = TestApp::builder(test)
            .empty_database()
            .module(Seedy(seeded.clone()))
            .multi_tenant()
            .build()
            .await
            .unwrap();
        let first = on.modules().worker(2).unwrap();
        let second = on.modules().worker(2).unwrap();
        for _ in 0..5 {
            let (a, b) = tokio::join!(first.run_once(), second.run_once());
            if a.unwrap() + b.unwrap() == 0 {
                break;
            }
        }
        let mut got = seeded.lock().unwrap().clone();
        got.sort();
        created.sort();
        assert_eq!(got, created);
        assert!(marked(&on).await.is_empty());
    })
    .await
    .unwrap();
}

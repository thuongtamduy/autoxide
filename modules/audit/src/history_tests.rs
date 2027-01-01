//! Test của dòng hoạt động theo bản ghi (`GET /api/v1/kernel/records/{kind}/{id}/activity`): kernel đọc từ audit log
//! qua `RecordHistory` — chỉ event của đúng bản ghi, trang keyset không trùng không sót, chỉ cho người đọc được bản ghi,
//! dữ liệu cá nhân trong câu được che như danh sách audit.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, EventInfo};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

// `#[cfg(test)]` trên từng mục: chuỗi của module giả không cần bản dịch (`xtask check` bỏ qua mục test).
#[cfg(test)]
const SHOP_READ: Permission = Permission::new("shop.read", "See the shop.");
#[cfg(test)]
const SHOP_PERSONAL: Permission = Permission::new("shop.read_personal", "See customer emails.");

/// Mọi id đều có.
struct Everything;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Everything {
    async fn resolve(
        &self,
        _: &TenantContext,
        _: &Principal,
        ids: &[String],
        _: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        Ok(ids.iter().map(|id| (id.clone(), Resource::new(format!("Customer {id}")))).collect())
    }
}

/// Module giả: loại bản ghi `shop.customer`, event đổi tên mang email (dữ liệu cá nhân) và có câu hoạt động.
struct Shop;

#[cfg(test)]
impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([SHOP_READ, SHOP_PERSONAL]).events([
            EventInfo::new("shop.customer_renamed", "A customer was renamed.")
                .activity("{actor} renamed {email}", SHOP_READ)
                .personal(SHOP_PERSONAL),
            EventInfo::new("shop.customer_viewed", "A customer was viewed."),
        ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("shop.customer", Arc::new(Everything))
    }
}

async fn activity(app: &TestApp, uri: &str, who: &str) -> (StatusCode, Value) {
    let answer = app.get(uri).token(who).unchecked().send().await.unwrap();
    (answer.status_code(), serde_json::from_slice(answer.body()).unwrap())
}

#[tokio::test]
async fn hoat_dong_cua_ban_ghi_doc_tu_audit() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("clerk", 0, &["shop.read"])
            .user("full", 0, &["shop.read", "shop.read_personal"])
            .user("nobody", 0, &[])
            .module(Shop)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        let ada = Uuid::now_v7();
        let record = |name: &str, subject: &str| {
            Delivered::new(
                app.default_tenant(),
                "shop",
                name.to_owned(),
                json!({"after": {"email": "ada@example.com"}}),
            )
            .actor(Actor::user(ada))
            .subject(Some(subject.to_owned()))
            .occurred_at(Timestamp::now())
        };
        for _ in 0..4 {
            recorder.handle(&record("shop.customer_renamed", "shop.customer:1")).await.unwrap();
        }
        recorder.handle(&record("shop.customer_viewed", "shop.customer:1")).await.unwrap();
        recorder.handle(&record("shop.customer_renamed", "shop.customer:2")).await.unwrap();
        let uri = "/api/v1/kernel/records/shop.customer/1/activity";

        // Chỉ event của đúng bản ghi; người có quyền đọc dữ liệu cá nhân thấy email trong câu.
        let (status, all) = activity(&app, &format!("{uri}?limit=100&count=true"), "full").await;
        assert_eq!(status, StatusCode::OK, "{all}");
        let lines = all["data"].as_array().unwrap();
        assert_eq!(lines.len(), 5, "{all}");
        assert_eq!(all["pagination"]["total"], 5);
        assert_eq!(lines[0]["action"], "shop.customer_viewed", "mới nhất trước");
        assert_eq!(lines[0]["text"], Value::Null, "event không có câu hoạt động");
        assert_eq!(lines[1]["text"], "— renamed ada@example.com");
        assert_eq!(lines[1]["actor_id"], json!(ada));

        // Thiếu quyền đọc dữ liệu cá nhân: dòng vẫn có, câu không mang email.
        let (status, masked) = activity(&app, &format!("{uri}?limit=100"), "clerk").await;
        assert_eq!(status, StatusCode::OK, "{masked}");
        assert_eq!(masked["data"].as_array().unwrap().len(), 5);
        assert!(!masked.to_string().contains("ada@example.com"), "{masked}");

        // Không đọc được bản ghi: 404 như không có.
        let (status, hidden) = activity(&app, uri, "nobody").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
        assert_eq!(hidden["code"], "kernel.record_not_found");

        // Trang keyset: theo `next_cursor` tới hết không trùng không sót, hai chiều.
        let every: Vec<Value> = lines.iter().map(|line| line["id"].clone()).collect();
        for (order, expected) in
            [("desc", every.clone()), ("asc", every.iter().rev().cloned().collect())]
        {
            let mut seen = Vec::new();
            let mut next = format!("{uri}?limit=2&order={order}");
            loop {
                let (status, body) = activity(&app, &next, "full").await;
                assert_eq!(status, StatusCode::OK, "{body}");
                seen.extend(body["data"].as_array().unwrap().iter().map(|line| line["id"].clone()));
                match body["pagination"]["next_cursor"].as_str() {
                    Some(cursor) => next = format!("{uri}?limit=2&order={order}&cursor={cursor}"),
                    None => break,
                }
            }
            assert_eq!(seen, expected, "{order}");
        }
        let (status, bad) = activity(&app, &format!("{uri}?limit=0"), "full").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    })
    .await
    .unwrap();
}

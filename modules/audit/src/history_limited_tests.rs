//! Test của event giới hạn người xem ở hoạt động của bản ghi (`EventInfo::activity_only_for`): người không giữ quyền trên cả
//! khách nhận trang đầy, tổng và cursor như thể dòng đó không có; REST và MCP như nhau; dòng ghi TRƯỚC khi event được khai cũng
//! theo; event của module đã tắt vẫn bị giấu.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, EventInfo};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

// `#[cfg(test)]` trên từng mục: chuỗi của module giả không cần bản dịch (`xtask check` bỏ qua mục test).
#[cfg(test)]
const SHOP_READ: Permission = ScopedPermission::new("shop.read", "See the shop.").permission();
#[cfg(test)]
const SHOP_FRAUD: Permission =
    ScopedPermission::new("shop.fraud", "See suspected fraud.").permission();
#[cfg(test)]
const SHOP_LEGAL: Permission = Permission::new("shop.legal", "Handle legal requests.");
#[cfg(test)]
const WATCH_READ: Permission = Permission::new("watch.read", "See the watch list.");

const RENAMED: &str = "shop.customer_renamed";
const FLAGGED: &str = "shop.customer_flagged";
const WATCHED: &str = "watch.customer_watched";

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

/// Module giả có loại bản ghi `shop.customer`; `limited`: bản đã khai `shop.customer_flagged` chỉ cho hai quyền.
struct Shop {
    limited: bool,
}

#[cfg(test)]
impl Module for Shop {
    fn manifest(&self) -> Manifest {
        let flagged = EventInfo::new("shop.customer_flagged", "A customer was flagged.");
        Manifest::new("shop", "").permissions([SHOP_READ, SHOP_FRAUD, SHOP_LEGAL]).events([
            EventInfo::new("shop.customer_renamed", "A customer was renamed."),
            if self.limited {
                flagged.activity_only_for(&[SHOP_FRAUD, SHOP_LEGAL])
            } else {
                flagged
            },
        ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("shop.customer", Arc::new(Everything))
    }
}

/// Module giả ghi event về bản ghi của module `shop`.
struct Watch;

#[cfg(test)]
impl Module for Watch {
    fn manifest(&self) -> Manifest {
        Manifest::new("watch", "").permissions([WATCH_READ]).events([EventInfo::new(
            "watch.customer_watched",
            "A customer was put on the watch list.",
        )
        .activity_only_for(&[WATCH_READ])])
    }
}

/// Đọc cả khách, nhưng `shop.fraud` chỉ ở một nhánh: sổ không biết bản ghi thuộc nút nào nên không tính là có.
fn fraud_at_a_branch() -> Principal {
    let (root, branch) = (root_of(DEFAULT_TENANT), OrgId::from_uuid(Uuid::from_u128(0xB)));
    Principal::with_grants(
        Uuid::from_u128(4),
        [
            ("shop.read".to_owned(), Grant::new(root, Scope::Tenant)),
            ("shop.fraud".to_owned(), Grant::new(branch, Scope::Subtree)),
        ],
    )
}

/// Có `shop.fraud`, nhưng khách đòi xác nhận lại cho quyền đó và phiên chưa xác nhận.
fn fraud_to_confirm() -> Principal {
    let step_up = StepUp::new(None, Duration::from_mins(15));
    Principal::new(Uuid::from_u128(5), ["shop.read".to_owned(), "shop.fraud".to_owned()])
        .with_step_up(step_up.with_marked(["shop.fraud".to_owned()]))
}

/// API key của người giữ đủ quyền cả khách, nhưng gắn vào một nhánh.
fn key_of_a_branch() -> Principal {
    Principal::new(Uuid::from_u128(1), ["shop.read".to_owned(), "shop.fraud".to_owned()])
        .via_api_key(Uuid::from_u128(0xA))
        .with_fence(OrgId::from_uuid(Uuid::from_u128(0xB)))
}

async fn app(test: &TestDatabase, limited: bool, watch: Option<bool>) -> TestApp {
    let builder = TestApp::builder(test)
        .user("fraud", 1, &["shop.read", "shop.fraud"])
        .user("legal", 2, &["shop.read", "shop.legal"])
        .user("clerk", 3, &["shop.read"])
        .user("watcher", 6, &["shop.read", "watch.read"])
        .principal("branch", fraud_at_a_branch())
        .principal("unconfirmed", fraud_to_confirm())
        .principal("key", key_of_a_branch())
        .module(Shop { limited })
        .module(crate::module());
    let builder = match watch {
        Some(true) => builder.module(Watch),
        Some(false) => builder.module_turned_off(Watch),
        None => builder,
    };
    builder.build().await.unwrap()
}

/// Ghi vào nhật ký các event `names` về khách hàng 1, theo thứ tự.
async fn record(app: &TestApp, names: &[&str]) {
    let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
    let recorder = crate::recorder::Recorder::new((*keys).clone());
    for name in names {
        let module = name.split('.').next().unwrap();
        let event = Delivered::new(
            app.default_tenant(),
            if module == "shop" { "shop" } else { "watch" },
            (*name).to_owned(),
            json!({}),
        )
        .subject(Some("shop.customer:1".to_owned()));
        recorder.handle(&event).await.unwrap();
    }
}

/// Tên các event `who` thấy theo thứ tự `order`, đọc từng trang hai dòng qua REST và MCP (phải như nhau): trang nào cũng đầy,
/// tổng đúng bằng số dòng thấy được.
async fn seen(app: &TestApp, who: &str, order: &str) -> Vec<String> {
    let mcp = app.mcp(who).await.unwrap();
    let (mut names, mut total) = (Vec::new(), None);
    let mut cursor: Option<String> = None;
    loop {
        let mut uri = format!(
            "/api/v1/kernel/records/shop.customer/1/activity?limit=2&count=true&order={order}"
        );
        let mut input = json!({
            "kind": "shop.customer", "id": "1", "limit": 2, "count": true, "order": order,
        });
        if let Some(cursor) = &cursor {
            uri.push_str(&format!("&cursor={cursor}"));
            input["cursor"] = json!(cursor);
        }
        let answer = app.get(&uri).token(who).unchecked().send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{who}: {}", answer.text());
        let page: Value = answer.json();
        let call = autoxide_testkit::tool("kernel.get_record_activity", input);
        let tool = mcp.call_tool(call).await.unwrap().structured_content.unwrap();
        assert_eq!(tool["data"], page["data"], "{who}");
        assert_eq!(tool["pagination"], page["pagination"], "{who}");

        total = total.or_else(|| page["pagination"]["total"].as_u64());
        let lines = page["data"].as_array().unwrap();
        names.extend(lines.iter().map(|line| line["action"].as_str().unwrap().to_owned()));
        cursor = page["pagination"]["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
        assert_eq!(lines.len(), 2, "{who}: a page before the last one is full: {page}");
    }
    mcp.cancel().await.unwrap();
    assert_eq!(total, Some(names.len() as u64), "{who}: the total tells of hidden lines");
    names
}

#[tokio::test]
async fn event_gioi_han_chi_hien_voi_nguoi_giu_quyen() {
    TestDatabase::run(async |test| {
        // Dòng bị giấu ở đầu, giữa và cuối lịch sử.
        let log = [FLAGGED, RENAMED, FLAGGED, FLAGGED, RENAMED, RENAMED, RENAMED, FLAGGED];
        let everyone = ["fraud", "legal", "clerk", "branch", "unconfirmed"];

        // Bản chưa khai: ai đọc được bản ghi cũng thấy mọi dòng.
        let before = app(test, false, None).await;
        record(&before, &log).await;
        for who in everyone {
            assert_eq!(seen(&before, who, "asc").await, log, "{who}");
        }
        drop(before);

        // Bản có khai, cùng nhật ký, không ghi thêm gì.
        let after = app(test, true, None).await;
        for (who, holds) in everyone.into_iter().zip([true, true, false, false, false]) {
            let expected: Vec<&str> =
                log.into_iter().filter(|name| holds || *name != FLAGGED).collect();
            assert_eq!(seen(&after, who, "asc").await, expected, "{who}");
            let newest: Vec<&str> = expected.into_iter().rev().collect();
            assert_eq!(seen(&after, who, "desc").await, newest, "{who}");
        }

        // Key gắn vào một nhánh không mở được hoạt động của bản ghi nào (không biết bản ghi thuộc nút nào), dù chủ của nó giữ
        // đủ quyền: không dòng nào, cả REST lẫn MCP.
        let uri = "/api/v1/kernel/records/shop.customer/1/activity";
        let answer = after.get(uri).token("key").unchecked().send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
        assert_eq!(answer.json()["code"], "kernel.record_not_found");
        let mcp = after.mcp("key").await.unwrap();
        let input = json!({"kind": "shop.customer", "id": "1"});
        let call = autoxide_testkit::tool("kernel.get_record_activity", input);
        let refused = mcp.call_tool(call).await.unwrap();
        assert_eq!(refused.is_error, Some(true));
        let refused = refused.structured_content.unwrap().to_string();
        assert!(refused.contains("kernel.record_not_found"), "{refused}");
        assert!(!refused.contains(FLAGGED), "{refused}");
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Module tắt thì event của nó ra khỏi danh mục, nhưng dòng nó đã ghi về bản ghi của module đang chạy vẫn theo khai báo.
#[tokio::test]
async fn event_cua_module_da_tat_van_bi_giau() {
    TestDatabase::run(async |test| {
        let on = app(test, true, Some(true)).await;
        record(&on, &[WATCHED, RENAMED, WATCHED]).await;
        assert_eq!(seen(&on, "watcher", "asc").await, [WATCHED, RENAMED, WATCHED]);
        assert_eq!(seen(&on, "clerk", "asc").await, [RENAMED]);
        drop(on);

        let off = app(test, true, Some(false)).await;
        assert_eq!(seen(&off, "clerk", "asc").await, [RENAMED]);
        assert_eq!(seen(&off, "watcher", "asc").await, [WATCHED, RENAMED, WATCHED]);
    })
    .await
    .unwrap();
}

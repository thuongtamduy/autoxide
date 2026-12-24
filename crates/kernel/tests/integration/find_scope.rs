//! `GET /api/v1/kernel/find`: người chỉ làm ở một nhánh tìm được mà không phải nêu đơn vị; `org_id` / `scope` tới nguồn
//! đúng nghĩa; loại không có trường đang lọc thì không bị hỏi.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{CallerScope, OrgId, OrgTree, UnitScope};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: ScopedPermission = ScopedPermission::new("shop.read", "Read the shop.");
const STAFF: Permission = Permission::new("shop.staff.read", "Read the staff.");

type Asked = Arc<Mutex<Vec<(&'static str, String, usize, UnitScope)>>>;

/// Nguồn ghi lại câu hỏi nó nhận.
struct Source {
    kind: &'static str,
    permission: Permission,
    fields: &'static [&'static str],
    asked: Asked,
}

#[async_trait::async_trait]
impl FinderSource for Source {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn permission(&self) -> Permission {
        self.permission
    }

    fn fields(&self) -> &'static [&'static str] {
        self.fields
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let asked = (self.kind, query.text.clone(), query.filters.len(), scope.units());
        self.asked.lock().unwrap().push(asked);
        // Nhiều hơn `limit`: kernel cắt.
        Ok((0..30).map(|n| Found::new(n, "x").screen("shop.list")).collect())
    }
}

struct Shop(Asked);

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([READ.permission(), STAFF])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        for (kind, permission, fields) in [
            ("shop.order", READ.permission(), &["status"] as &[_]),
            ("shop.item", READ.permission(), &[]),
            ("shop.person", STAFF, &[]),
        ] {
            let asked = self.0.clone();
            context.contribute::<dyn FinderSource>(Arc::new(Source {
                kind,
                permission,
                fields,
                asked,
            }))?;
        }
        Ok(())
    }
}

fn kinds(body: &Value) -> Vec<&str> {
    let groups = body["data"]["groups"].as_array().unwrap();
    groups.iter().map(|group| group["kind"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn pham_vi_va_bo_loc_toi_dung_nguon() {
    TestDatabase::run(async |test| {
        let asked = Asked::default();
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (north, south) = (org(), org());
        let app = TestApp::builder(test)
            .member("north", 1, north, &[("shop.read", Scope::Subtree)])
            .user("boss", 2, &["shop.read", "shop.staff.read"])
            .module(Shop(asked.clone()))
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, north, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, south, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let find = async |who: &str, query: &str| {
            asked.lock().unwrap().clear();
            let path = format!("/api/v1/kernel/find?q={query}");
            let body = app.get(&path).token(who).send().await.unwrap().json();
            (body, std::mem::take(&mut *asked.lock().unwrap()))
        };

        // Quyền ở một nhánh, không nêu đơn vị: vẫn hỏi, trong phạm vi người đó thấy.
        let (body, seen) = find("north", "lamp").await;
        assert_eq!(kinds(&body), ["shop.order", "shop.item"], "{body}");
        assert!(seen.iter().all(|(_, _, _, units)| *units == UnitScope::Accessible));
        assert_eq!(body["data"]["groups"][0]["items"].as_array().unwrap().len(), 5, "mặc định 5");
        assert_eq!(body["data"]["groups"][0]["items"][0]["screen"], "shop.list");

        // Nêu đơn vị: mặc định cả nhánh; đơn vị ngoài phạm vi thì không nguồn nào bị hỏi.
        let (_, seen) = find("north", &format!("lamp&org_id={}", north.as_uuid())).await;
        assert_eq!(seen[0].3, UnitScope::Subtree(north));
        let (_, seen) = find("north", &format!("lamp&org_id={}&scope=unit", north.as_uuid())).await;
        assert_eq!(seen[0].3, UnitScope::Unit(north));
        let (body, seen) = find("north", &format!("lamp&org_id={}", south.as_uuid())).await;
        assert!(seen.is_empty() && kinds(&body).is_empty(), "{body}");
        let (body, _) = find("north", "lamp&scope=unit").await;
        assert_eq!(body["errors"][0]["field"], "org_id", "{body}");

        // Loại không theo đơn vị vẫn được tìm khi chọn đơn vị, và câu trả lời nói `scope` không áp cho nó.
        let (body, _) = find("boss", &format!("lamp&org_id={}", south.as_uuid())).await;
        assert_eq!(kinds(&body), ["shop.order", "shop.item", "shop.person"], "{body}");
        assert_eq!(body["data"]["ignored"], json!(["scope"]));

        // Lọc theo `status`: chỉ hỏi loại có trường đó; trường không ai có thì bỏ và báo lại.
        let (body, seen) = find("boss", "lamp%20status:open%20color:red").await;
        assert_eq!(kinds(&body), ["shop.order"], "{body}");
        assert_eq!(seen, [("shop.order", "lamp".to_owned(), 1, UnitScope::Accessible)]);
        assert_eq!(body["data"]["ignored"], json!(["color:red"]));
        // Không từ khoá, bộ lọc không ai hiểu: không hỏi ai (nguồn sẽ trả mọi thứ).
        let (body, seen) = find("boss", "color:red").await;
        assert!(seen.is_empty() && kinds(&body).is_empty(), "{body}");
    })
    .await
    .unwrap();
}

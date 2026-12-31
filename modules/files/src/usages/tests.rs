//! File đang dùng ở đâu (cả hai database): bản ghi người gọi xem được thì nêu, không xem được thì chỉ còn là "có một bản ghi",
//! không để lộ gì ở nội dung lẫn con trỏ trang; quyền trên file và khách như mọi endpoint của file; REST và MCP như nhau.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{Grant, Permission, ScopedPermission};
use autoxide_kernel::event::Actor;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::unstable::resource::ResourceResolver;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::*;
use crate::api::{Attachments, RecordFiles, Which};
use crate::edit::tests::{picture, tool};

const SHOP_READ: ScopedPermission = ScopedPermission::new("shop.read", "Read notes.");
const CARE_READ: Permission = Permission::new("care.read", "Read notes.");
const FACTORY: [&str; 6] = ["1", "2", "3", "4", "5", "6"];

/// Module bán hàng: hàng có tên và đường dẫn; hàng `secret` chỉ chủ hàng biết; hàng `gone` không còn.
struct Shop;
/// Module hồ sơ: gắn file vào hồ sơ mà không đăng ký loại bản ghi.
struct Care;

struct Items;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Items {
    async fn resolve(&self, _: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        let item = Resource::new(format!("Item {id}")).url(Some(format!("/items/{id}")));
        Ok((id != "gone").then_some(item))
    }

    async fn resolve_many_for(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        locale: Option<&str>,
    ) -> Result<HashMap<String, Resource>, Error> {
        assert!(matches!(locale, Some("en" | "vi")));
        let mut found = self.resolve_many(tenant, ids, locale).await?;
        if caller.user_id() != Uuid::from_u128(0xf0) {
            found.remove("secret");
        }
        Ok(found)
    }
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions(vec![SHOP_READ.into()])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let files = Arc::new(RecordFiles::new(context));
        context.provide::<RecordFiles>(files)?;
        context.resource_type("shop.item", Arc::new(Items))
    }
}

impl Module for Care {
    fn manifest(&self) -> Manifest {
        Manifest::new("care", "").permissions(vec![CARE_READ])
    }

    fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

fn person(id: u128, tenant: &TenantContext, permissions: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(id), permissions.iter().map(|one| (*one).to_owned()))
        .in_tenant(tenant.id())
}

pub(super) async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    let all = &["files.upload", "files.manage", "shop.read", "care.read"];
    // Quyền ở `files` trên cả khách, quyền đọc hàng thì hẹp hơn.
    let manage = Grant::new(OrgId::from_uuid(Uuid::now_v7()), Scope::Tenant);
    let branch = Grant::new(OrgId::from_uuid(Uuid::now_v7()), Scope::Subtree);
    let branch = [("files.manage".to_owned(), manage), ("shop.read".to_owned(), branch)];
    let both = ["files.manage".to_owned(), "shop.read".to_owned()];
    let fenced = Principal::new(Uuid::from_u128(0xfe), both)
        .via_api_key(Uuid::now_v7())
        .with_record_fence(["shop.read".to_owned()]);
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .setting("AUTOXIDE_FILES_THUMBNAIL_SIZES", "off")
        .tenant("a")
        .tenant("c")
        .user_in("a", "ada", 0xada, &["files.upload"])
        .user_in("a", "eve", 0xe7e, &["files.upload", "shop.read"])
        .user_in("a", "boss", 0xb055, all)
        .user_in("a", "founder", 0xf0, all)
        .user_in("a", "nobody", 0xb0d, &["shop.read"])
        .principal_in("a", "branch", Principal::with_grants(Uuid::from_u128(0xb4), branch))
        .principal_in("a", "fenced", fenced)
        .user_in("c", "cat", 0xca7, all)
        .module(crate::module())
        .module(Shop)
        .module(Care)
        .build()
        .await
        .unwrap()
}

pub(super) async fn attach(app: &TestApp, tenant: &TenantContext, record: &str, file: &str) {
    let boss = person(0xb055, tenant, &["files.manage"]);
    let record = RecordKey::parse(record).unwrap();
    let files = app.api::<dyn Attachments>().unwrap();
    files.attach(tenant, &boss, &record, file.parse().unwrap()).await.unwrap();
}

async fn usages(app: &TestApp, who: &str, id: &str, query: &str) -> (StatusCode, Value) {
    let path = format!("/api/v1/files/{id}/usages{query}");
    let answer = app.get(&path).token(who).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Khoá bản ghi của từng dòng; `-` khi không được nêu, và khi đó mọi ô nói về bản ghi đều rỗng.
fn records(page: &Value) -> Vec<String> {
    let read = |one: &Value| {
        let Some(record) = one["record"].as_str() else {
            for field in ["record", "kind", "title", "url"] {
                assert!(one[field].is_null(), "{one}");
            }
            return "-".to_owned();
        };
        record.to_owned()
    };
    page["data"].as_array().unwrap().iter().map(read).collect()
}

#[tokio::test]
async fn chi_neu_ban_ghi_nguoi_goi_xem_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.tenant("a").await.unwrap();
        let id = picture(&app, "ada", "a.png").await;
        let (status, none) = usages(&app, "ada", &id, "").await;
        assert_eq!((status, records(&none)), (StatusCode::OK, vec![]));

        let used = ["shop.item:1", "care.case:7", "shop.item:secret", "shop.item:gone"];
        for record in used {
            attach(&app, &tenant, record, &id).await;
        }
        let keep = app.api::<RecordFiles>().unwrap();
        let item = RecordKey::parse(used[0]).unwrap();
        let file = [id.parse().unwrap()];
        keep.keep(&tenant, Actor::system(), &item, Which::Only(&file)).await.unwrap();

        // Người tải ảnh lên không có quyền bán hàng: biết ảnh đang được dùng bốn chỗ, không biết chỗ nào.
        let (_, mine) = usages(&app, "ada", &id, "?count=true").await;
        assert_eq!(records(&mine), ["-", "-", "-", "-"]);
        assert_eq!(mine["pagination"]["total"], 4);
        let text = mine.to_string();
        for word in ["shop", "care", "secret", "Item"] {
            assert!(!text.contains(word), "{text}");
        }
        // Có quyền đọc hàng: thấy hàng; hồ sơ không ai đăng ký loại, hàng kín và hàng đã mất thì không. Mới gắn trước.
        let (_, seen) = usages(&app, "boss", &id, "").await;
        assert_eq!(records(&seen), ["-", "-", "-", "shop.item:1"]);
        let shown = &seen["data"][3];
        assert_eq!((&shown["kind"], &shown["title"]), (&json!("shop.item"), &json!("Item 1")));
        assert_eq!((&shown["url"], &shown["must_keep"]), (&json!("/items/1"), &json!(true)));
        assert_eq!(seen["data"][0]["must_keep"], false);
        let (_, seen) = usages(&app, "founder", &id, "?order=asc").await;
        assert_eq!(records(&seen), ["shop.item:1", "-", "shop.item:secret", "-"]);
        let by_tool =
            tool(&app, "founder", "list_file_usages", json!({"id": id, "order": "asc"})).await;
        assert_eq!(by_tool.unwrap()["data"], seen["data"]);

        // Quyền trên file vẫn đi trước: có quyền đọc hàng mà không xem được file, hay ở khách khác, thì không có gì.
        for who in ["eve", "cat"] {
            let (status, body) = usages(&app, who, &id, "").await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::NOT_FOUND, Some("files.file_not_found"))
            );
            let answer = tool(&app, who, "list_file_usages", json!({"id": id})).await;
            assert_eq!(answer.unwrap_err(), "files.file_not_found");
        }
        assert_eq!(usages(&app, "nobody", &id, "?limit=0").await.0, StatusCode::FORBIDDEN);

        // Khách khác gắn file của họ vào bản ghi cùng khoá: hai bên không thấy nhau.
        let other = app.tenant("c").await.unwrap();
        let theirs = picture(&app, "cat", "b.png").await;
        attach(&app, &other, used[0], &theirs).await;
        assert_eq!(records(&usages(&app, "cat", &theirs, "").await.1), ["shop.item:1"]);
        assert_eq!(records(&usages(&app, "boss", &id, "").await.1).len(), 4);
        // Gỡ khỏi bản ghi thì mất dòng; file trong thùng rác thì không hỏi được.
        keep.withdraw(&tenant, Actor::system(), &item, Which::All).await.unwrap();
        assert_eq!(records(&usages(&app, "boss", &id, "").await.1), ["-", "-", "-"]);
        app.delete(&format!("/api/v1/files/{id}")).token("ada").send().await.unwrap();
        assert_eq!(usages(&app, "ada", &id, "").await.0, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Đi từng trang một dòng, hai chiều: đủ, không lặp; con trỏ giải mã ra không có khoá bản ghi nào. Gắn cùng lúc cũng không trùng giờ.
#[tokio::test]
async fn con_tro_trang_khong_lo_ban_ghi() {
    use base64::Engine as _;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.tenant("a").await.unwrap();
        let id = picture(&app, "ada", "a.png").await;
        let keys: Vec<String> = FACTORY.iter().map(|one| format!("shop.item:{one}")).collect();
        futures_util::future::join_all(keys.iter().map(|key| attach(&app, &tenant, key, &id)))
            .await;
        for order in ["asc", "desc"] {
            let (_, whole) = usages(&app, "boss", &id, &format!("?order={order}")).await;
            let mut sorted = records(&whole);
            sorted.sort();
            assert_eq!(sorted, keys);
            let mut walked = Vec::new();
            let mut query = format!("?limit=1&order={order}");
            loop {
                let (_, page) = usages(&app, "boss", &id, &query).await;
                walked.extend(records(&page));
                let Some(next) = page["pagination"]["next_cursor"].as_str() else { break };
                let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(next).unwrap();
                assert!(!String::from_utf8_lossy(&raw).contains("shop"), "{raw:?}");
                query = format!("?limit=1&order={order}&cursor={next}");
            }
            assert_eq!(walked, records(&whole));
        }
    })
    .await
    .unwrap();
}

/// Quyền đọc chỉ ở một đơn vị, của key gắn một nhánh, hay của key chỉ cho vài bản ghi: không đủ để thấy bản ghi, vì sổ đối tượng
/// không nói bản ghi thuộc đơn vị nào.
#[test]
fn quyen_mot_nhanh_khong_du() {
    let user = Uuid::now_v7();
    let (root, branch) =
        (root_of(Principal::new(user, []).tenant_id()), OrgId::from_uuid(Uuid::now_v7()));
    let read = SHOP_READ.into();
    let holding = |org, scope| {
        Principal::with_grants(user, [("shop.read".to_owned(), Grant::new(org, scope))])
    };
    assert!(reads_whole_tenant(&holding(root, Scope::Tenant), &read));
    assert!(reads_whole_tenant(&holding(root, Scope::Subtree), &read));
    assert!(reads_whole_tenant(&Principal::with_all_permissions(user), &read));
    for (org, scope) in
        [(branch, Scope::Subtree), (branch, Scope::Unit), (root, Scope::Unit), (root, Scope::Own)]
    {
        assert!(!reads_whole_tenant(&holding(org, scope), &read), "{scope:?}");
    }
    assert!(!reads_whole_tenant(&holding(root, Scope::Tenant).with_fence(branch), &read));
    let fenced = holding(root, Scope::Tenant)
        .via_api_key(Uuid::now_v7())
        .with_record_fence(["shop.read".to_owned()]);
    assert!(!reads_whole_tenant(&fenced, &read));
    assert!(!reads_whole_tenant(&Principal::new(user, ["care.read".to_owned()]), &read));
}

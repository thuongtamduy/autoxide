//! Sổ đối tượng trên chương trình thật, cả SQLite và Postgres: danh sách loại đối tượng kèm
//! cờ "có cây", lọc theo quyền đọc của module.
//!
//! Module giữ lại không có loại đối tượng nào vừa có cây vừa có permission `<module>.read` (loại `auth.user`,
//! `organizations.unit`, `organizations.store` không có permission đọc trùng tên module), nên bài thêm một module
//! giả `library` cạnh mọi module của binary để kiểm đường của kernel.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{ResourceRef, ResourceTree};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

// `#[cfg(test)]`: chuỗi của module giả không cần bản dịch (`xtask check` bỏ qua mục test).
#[cfg(test)]
const LIBRARY_READ: Permission = Permission::new("library.read", "See the library.");

/// Module giả: kệ sách có cây (kệ con), sách không có.
struct Library;

/// Resolver không tìm thấy gì, kệ nào cũng không có kệ con.
struct Nothing;

#[async_trait::async_trait]
impl ResourceResolver for Nothing {
    async fn resolve(
        &self,
        _: &TenantContext,
        _: &Principal,
        _: &[String],
        _: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        Ok(HashMap::new())
    }
}

#[async_trait::async_trait]
impl ResourceTree for Nothing {
    async fn children(
        &self,
        _: &TenantContext,
        _: &str,
        _: Language,
        _: usize,
    ) -> Result<Vec<ResourceRef>, Error> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
impl Module for Library {
    fn manifest(&self) -> Manifest {
        Manifest::new("library", "").permissions([LIBRARY_READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("library.shelf", Arc::new(Nothing))?;
        context.resource_tree("library.shelf", Arc::new(Nothing))?;
        context.resource_type("library.book", Arc::new(Nothing))
    }
}

async fn app(test: &TestDatabase) -> TestApp {
    let everything = [
        "library.read",
        "organizations.units.read",
        "organizations.units.manage",
        "auth.users.read",
        "auth.read_personal",
    ];
    let mut builder = TestApp::builder(test)
        .user("editor", 1, &["library.read"])
        .user("organizer", 2, &everything)
        .user("nobody", 3, &[]);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.module(Library).build().await.unwrap()
}

async fn types(app: &TestApp, who: &str) -> Vec<Value> {
    // Mọi loại trong một trang (`limit` tối đa): kiểm cả danh sách.
    let answer = app.get("/api/v1/kernel/records/types?limit=200").token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    answer.json()["data"].as_array().unwrap().clone()
}

#[tokio::test]
async fn loai_doi_tuong_kem_co_cay_theo_quyen_doc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let editor = types(&app, "editor").await;
        let find = |kind: &str| editor.iter().find(|row| row["kind"] == kind).cloned();
        assert_eq!(find("library.shelf").unwrap()["has_children"], true);
        assert_eq!(find("library.book").unwrap()["has_children"], false);
        assert_eq!(find("library.book").unwrap()["module"], "library");
        // Không có permission đọc của module `organizations`: không thấy loại của module đó.
        assert!(find("organizations.unit").is_none());
        let kinds: Vec<&str> = editor.iter().map(|row| row["kind"].as_str().unwrap()).collect();
        let mut sorted = kinds.clone();
        sorted.sort_unstable();
        assert_eq!(kinds, sorted);
        assert_eq!(kinds, ["library.book", "library.shelf"]);

        // Chỉ loại của module có permission `<module>.read` (toàn khách) mới hiện: `organizations` và `auth` không có
        // permission đọc trùng tên module nên loại của chúng không hiện, kể cả cho người đọc được đơn vị và tài khoản.
        let organizer = types(&app, "organizer").await;
        let kinds: Vec<&str> = organizer.iter().map(|row| row["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["library.book", "library.shelf"]);

        assert!(types(&app, "nobody").await.is_empty());
    })
    .await
    .unwrap();
}

//! Ghi chú, hoạt động, nơi dùng và nhãn của bản ghi (`/kernel/records/…`, `/kernel/tags/…/apply`) không lọt qua
//! phạm vi nhánh (rà core K4): permission `.scoped()` mà người gọi chỉ giữ ở một nhánh thì không đọc / ghi được bản
//! ghi của nhánh khác. Sổ tài nguyên không cho kernel biết nhánh của bản ghi, nên kernel đòi permission ở độ sâu
//! cả khách; permission không `scoped` (luôn có hiệu lực cả khách) giữ nguyên.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Grant, Permission, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

const READ: Permission = Permission::new("probe.read", "Read probes in your scope.").scoped();
const WRITE: Permission = Permission::new("probe.write", "Edit probes in your scope.").scoped();

/// Mọi id đều "có" — bản ghi của nhánh nào thì kernel không biết.
struct Everything;

#[async_trait::async_trait]
impl ResourceResolver for Everything {
    async fn resolve(&self, _: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        Ok(Some(Resource::new(format!("Probe {id}"))))
    }
}

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("probe.item", Arc::new(Everything))?;
        context.resource_type("probe.other", Arc::new(Everything))?;
        context.taggable("probe.item", WRITE)?;
        context.taggable("probe.other", WRITE)
    }
}

fn at(org: OrgId, scope: Scope) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(7),
        [
            ("probe.read".to_owned(), Grant::new(org, scope)),
            ("probe.write".to_owned(), Grant::new(org, scope)),
        ],
    )
}

#[tokio::test]
async fn nguoi_chi_co_quyen_mot_nhanh_khong_cham_duoc_ghi_chu_nhan_cua_ban_ghi() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let branch = OrgId::from_uuid(Uuid::now_v7());
        let app = TestApp::builder(test)
            .user("boss", 1, &["kernel.tags.manage", "probe.read", "probe.write"])
            .principal("branch", at(branch, Scope::Unit))
            .principal("subtree", at(branch, Scope::Subtree))
            .principal("root_subtree", at(root, Scope::Subtree))
            .principal("tenant", at(root, Scope::Tenant))
            .module(Probe)
            .build()
            .await
            .unwrap();
        let tag = app
            .post("/api/v1/kernel/tags")
            .token("boss")
            .json(json!({"name": "Fraud suspect"}))
            .send()
            .await
            .unwrap();
        assert_eq!(tag.status_code(), StatusCode::CREATED, "{}", tag.text());
        let tag = tag.json()["data"]["id"].as_str().unwrap().to_owned();
        let record = "/api/v1/kernel/records/probe.item/x1";

        for token in ["branch", "subtree"] {
            for path in ["notes", "activity", "usages"] {
                let answer = app
                    .get(&format!("{record}/{path}"))
                    .token(token)
                    .unchecked()
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{token} {path}");
                assert_eq!(answer.json()["code"], "kernel.record_not_found");
            }
            let note = app
                .post(&format!("{record}/notes"))
                .token(token)
                .json(json!({"body": "hello"}))
                .unchecked()
                .send()
                .await
                .unwrap();
            assert_eq!(note.status_code(), StatusCode::NOT_FOUND, "{token}: {}", note.text());
            let tags = app
                .put(&format!("{record}/tags"))
                .token(token)
                .json(json!({"tag_ids": [tag]}))
                .unchecked()
                .send()
                .await
                .unwrap();
            assert_eq!(tags.status_code(), StatusCode::NOT_FOUND, "{token}: {}", tags.text());
            let apply = app
                .post(&format!("/api/v1/kernel/tags/{tag}/apply"))
                .token(token)
                .json(json!({"kind": "probe.item", "add": ["x1"]}))
                .unchecked()
                .send()
                .await
                .unwrap();
            assert_eq!(apply.status_code(), StatusCode::FORBIDDEN, "{token}: {}", apply.text());
            assert_eq!(apply.json()["code"], "kernel.tags_scope_too_narrow");
        }

        // Quyền cả khách (độ sâu `tenant`, hay `subtree` ở nút gốc): đọc, ghi chú, gắn nhãn được.
        for token in ["tenant", "root_subtree"] {
            for path in ["notes", "activity", "usages"] {
                let answer =
                    app.get(&format!("{record}/{path}")).token(token).send().await.unwrap();
                assert_eq!(
                    answer.status_code(),
                    StatusCode::OK,
                    "{token} {path}: {}",
                    answer.text()
                );
            }
        }
        let note = app
            .post(&format!("{record}/notes"))
            .token("tenant")
            .json(json!({"body": "hello"}))
            .send()
            .await
            .unwrap();
        assert_eq!(note.status_code(), StatusCode::CREATED, "{}", note.text());
        let tags = app
            .put(&format!("{record}/tags"))
            .token("tenant")
            .json(json!({"tag_ids": [tag]}))
            .send()
            .await
            .unwrap();
        assert_eq!(tags.status_code(), StatusCode::OK, "{}", tags.text());
        let apply = app
            .post(&format!("/api/v1/kernel/tags/{tag}/apply"))
            .token("tenant")
            .json(json!({"kind": "probe.item", "add": ["x2"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(apply.status_code(), StatusCode::OK, "{}", apply.text());
        assert_eq!(apply.json()["data"]["added"], json!(["x2"]));
    })
    .await
    .unwrap();
}

/// Mọi nhãn của khách dạng `tên=số bản ghi mang nó`.
async fn uses(app: &TestApp) -> Vec<String> {
    let page = app.get("/api/v1/kernel/tags").token("tenant").send().await.unwrap().json();
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tag| format!("{}={}", tag["name"].as_str().unwrap(), tag["uses"]))
        .collect()
}

/// Gộp nhãn A vào B: bản ghi loại khác trùng id với một bản ghi đã có B vẫn được chuyển sang B, không mất nhãn (rà core
/// K4: câu xoá cũ chỉ so `record_id`, bỏ quên `kind`).
#[tokio::test]
async fn gop_nhan_giu_ban_ghi_loai_khac_trung_id() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .user("boss", 1, &["kernel.tags.manage"])
            .principal("tenant", at(root, Scope::Tenant))
            .module(Probe)
            .build()
            .await
            .unwrap();
        let mut ids = Vec::new();
        for name in ["Alpha", "Beta"] {
            let made = app
                .post("/api/v1/kernel/tags")
                .token("boss")
                .json(json!({"name": name}))
                .send()
                .await
                .unwrap();
            ids.push(made.json()["data"]["id"].as_str().unwrap().to_owned());
        }
        let (alpha, beta) = (&ids[0], &ids[1]);
        for (kind, tags) in [("probe.item", json!([alpha, beta])), ("probe.other", json!([alpha]))]
        {
            let set = app
                .put(&format!("/api/v1/kernel/records/{kind}/x1/tags"))
                .token("tenant")
                .json(json!({"tag_ids": tags}))
                .send()
                .await
                .unwrap();
            assert_eq!(set.status_code(), StatusCode::OK, "{}", set.text());
        }
        let merged = app
            .post(&format!("/api/v1/kernel/tags/{alpha}/merge"))
            .token("boss")
            .json(json!({"into": beta}))
            .send()
            .await
            .unwrap();
        assert_eq!(merged.status_code(), StatusCode::OK, "{}", merged.text());
        // `probe.item:x1` giữ Beta một lần, `probe.other:x1` được chuyển sang Beta: hai bản ghi mang Beta.
        assert_eq!(merged.json()["data"]["uses"], 2, "{}", merged.text());
        assert_eq!(uses(&app).await, ["Beta=2"]);
        let other = app
            .put("/api/v1/kernel/records/probe.other/x1/tags")
            .token("tenant")
            .json(json!({"tag_ids": [beta]}))
            .send()
            .await
            .unwrap();
        assert_eq!(other.json()["data"].as_array().unwrap().len(), 1, "{}", other.text());
    })
    .await
    .unwrap();
}

/// Nhiều lượt cùng tạo một nhãn mới theo tên (`new_tags`) trên các bản ghi khác nhau, và cùng gắn một nhãn cho một bản
/// ghi: không lượt nào lỗi 500 (Postgres huỷ cả transaction khi chèn trùng khoá duy nhất).
#[tokio::test]
async fn tao_nhan_moi_dong_thoi_khong_loi() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .principal("tenant", at(root, Scope::Tenant))
            .user("boss", 1, &["kernel.tags.manage"])
            .module(Probe)
            .build()
            .await
            .unwrap();
        for round in 0..5 {
            let name = format!("VIP {round}");
            let calls = (0..4).map(|index| {
                let app = &app;
                let name = name.clone();
                async move {
                    app.put(&format!("/api/v1/kernel/records/probe.item/r{round}-{index}/tags"))
                        .token("tenant")
                        .json(json!({"tag_ids": [], "new_tags": [name]}))
                        .unchecked()
                        .send()
                        .await
                        .unwrap()
                }
            });
            for answer in futures_util::future::join_all(calls).await {
                assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            }
        }
        let tags = uses(&app).await;
        assert_eq!(tags.len(), 5, "{tags:?}");
        assert!(tags.iter().all(|tag| tag.ends_with("=4")), "{tags:?}");

        let tag = app
            .post("/api/v1/kernel/tags")
            .token("boss")
            .json(json!({"name": "Same"}))
            .send()
            .await
            .unwrap()
            .json()["data"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let calls = (0..4).map(|_| {
            let app = &app;
            let tag = tag.clone();
            async move {
                app.post(&format!("/api/v1/kernel/tags/{tag}/apply"))
                    .token("tenant")
                    .json(json!({"kind": "probe.item", "add": ["same"]}))
                    .unchecked()
                    .send()
                    .await
                    .unwrap()
            }
        });
        let mut added = 0;
        for answer in futures_util::future::join_all(calls).await {
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            added += answer.json()["data"]["added"].as_array().unwrap().len();
        }
        assert_eq!(added, 1, "exactly one call adds the tag");
    })
    .await
    .unwrap();
}

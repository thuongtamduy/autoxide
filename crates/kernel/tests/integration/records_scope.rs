//! Ghi chú và hoạt động của bản ghi (`/kernel/records/…`) không lọt qua phạm vi nhánh (rà core K4): permission `.scoped()` mà người gọi chỉ giữ ở một nhánh thì không đọc / ghi được bản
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
        context.resource_type("probe.other", Arc::new(Everything))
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
async fn nguoi_chi_co_quyen_mot_nhanh_khong_cham_duoc_ghi_chu_cua_ban_ghi() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let branch = OrgId::from_uuid(Uuid::now_v7());
        let app = TestApp::builder(test)
            .principal("branch", at(branch, Scope::Unit))
            .principal("subtree", at(branch, Scope::Subtree))
            .principal("root_subtree", at(root, Scope::Subtree))
            .principal("tenant", at(root, Scope::Tenant))
            .module(Probe)
            .build()
            .await
            .unwrap();
        let record = "/api/v1/kernel/records/probe.item/x1";

        for token in ["branch", "subtree"] {
            for path in ["notes", "activity"] {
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
        }

        // Quyền cả khách (độ sâu `tenant`, hay `subtree` ở nút gốc): đọc, ghi chú được.
        for token in ["tenant", "root_subtree"] {
            for path in ["notes", "activity"] {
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
    })
    .await
    .unwrap();
}

//! Test của "hoạt động gần đây" theo phạm vi quyền: dòng chỉ hiện cho người đọc được bản ghi gốc (nút của dòng trong
//! phạm vi permission đọc; độ sâu `own`: dòng do chính người gọi làm), lọc trong câu truy vấn nên trang không thiếu.

use autoxide_kernel::access::{Permission, Scope};
use autoxide_kernel::event::{Actor, Delivered, EventHandler, EventInfo};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::AuditEntry;

// `#[cfg(test)]` trên từng mục: chuỗi của module giả không cần bản dịch (`xtask check` bỏ qua mục test).
#[cfg(test)]
const NOTES_READ: Permission = Permission::new("branch.read", "Read notes.").scoped();

/// Module giả: event về ghi chú của một nút (`org_id` trong `after`).
struct Branch;

#[cfg(test)]
impl autoxide_kernel::module::Module for Branch {
    fn manifest(&self) -> Manifest {
        Manifest::new("branch", "").permissions([NOTES_READ]).events([EventInfo::new(
            "branch.note_added",
            "A note was added.",
        )
        .about_unit()
        .activity("{actor} added “{name}”", NOTES_READ)])
    }
}

async fn sentences(app: &TestApp, who: &str) -> Vec<String> {
    let answer = app.get("/api/v1/audit/activity?limit=100").token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    let page: Value = answer.json();
    let mut found: Vec<String> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["sentence"].as_str().unwrap().to_owned())
        .collect();
    found.sort();
    found
}

#[tokio::test]
async fn hoat_dong_theo_pham_vi_cua_permission_doc() {
    TestDatabase::run(async |test| {
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let app = TestApp::builder(test)
            .user("boss", 1, &["branch.read"])
            .member("north", 2, north, &[("branch.read", Scope::Subtree)])
            .member("mine", 3, north, &[("branch.read", Scope::Own)])
            .module(Branch)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, DEFAULT_TENANT).await;
        let root = root_of(DEFAULT_TENANT);
        OrgTree::insert(&write, DEFAULT_TENANT, north, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, south, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder { keys: (*keys).clone() };
        let mine = Uuid::from_u128(3);
        for (name, org, actor) in [
            ("n-other", Some(north), Uuid::now_v7()),
            ("n-mine", Some(north), mine),
            ("s-mine", Some(south), mine),
            ("tenant", None, Uuid::now_v7()),
        ] {
            let delivered = Delivered::new(
                app.default_tenant(),
                "branch",
                "branch.note_added",
                json!({"after": {"org_id": org.map(|org| org.as_uuid()), "name": name}}),
            )
            .actor(Actor::user(actor))
            .occurred_at(Timestamp::now());
            recorder.handle(&delivered).await.unwrap();
        }
        let line = |name: &str| format!("— added “{name}”");

        assert_eq!(
            sentences(&app, "boss").await,
            vec![line("n-mine"), line("n-other"), line("s-mine"), line("tenant")]
        );
        // Nhánh bắc: chỉ dòng của nhánh bắc (không phải nhánh nam, không phải dòng cấp khách ở nút gốc).
        assert_eq!(sentences(&app, "north").await, vec![line("n-mine"), line("n-other")]);
        // Độ sâu `own`: chỉ dòng do chính mình làm.
        assert_eq!(sentences(&app, "mine").await, vec![line("n-mine"), line("s-mine")]);

        // Dòng không có nút (ví dụ bản cũ của chương trình ghi trong lúc nâng cấp cuốn chiếu): chỉ người có quyền toàn
        // khách thấy.
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<AuditEntry>()
            .set(AuditEntry::ORG_ID, None)
            .filter(AuditEntry::AFTER.contains("n-other"))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(sentences(&app, "north").await, vec![line("n-mine")]);
        assert_eq!(sentences(&app, "boss").await.len(), 4);
    })
    .await
    .unwrap();
}

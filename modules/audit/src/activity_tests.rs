//! Test của "hoạt động gần đây" theo phạm vi quyền: dòng chỉ hiện cho người đọc được bản ghi gốc (nút của dòng trong
//! phạm vi permission đọc; độ sâu `own`: dòng do chính người gọi làm), lọc trong câu truy vấn nên trang không thiếu.

use autoxide_kernel::access::{Permission, Scope, ScopedPermission};
use autoxide_kernel::event::{Actor, Delivered, EventHandler, EventInfo};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

// `#[cfg(test)]` trên từng mục: chuỗi của module giả không cần bản dịch (`xtask check` bỏ qua mục test).
#[cfg(test)]
const NOTES_READ: Permission = ScopedPermission::new("branch.read", "Read notes.").permission();

/// Module giả: event về ghi chú của một nút (`org_id` trong `after`). Test khác của audit cũng dùng.
pub(crate) struct Branch;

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
    })
    .await
    .unwrap();
}

#[cfg(test)]
const PEOPLE_READ: Permission = Permission::new("people.read", "See contacts.");
#[cfg(test)]
const PEOPLE_PERSONAL: Permission =
    Permission::new("people.read_personal", "See contact emails and phone numbers.");

/// Module giả: event về danh bạ khai câu hoạt động điền email / điện thoại / mật khẩu, payload mang dữ liệu cá nhân.
struct People;

#[cfg(test)]
impl autoxide_kernel::module::Module for People {
    fn manifest(&self) -> Manifest {
        Manifest::new("people", "").permissions([PEOPLE_READ, PEOPLE_PERSONAL]).events([
            EventInfo::new("people.contact_changed", "A contact was changed.")
                .activity("{actor} changed {name}: {email} / {phone} / {password}", PEOPLE_READ)
                .personal(PEOPLE_PERSONAL),
        ])
    }
}

/// Câu "hoạt động gần đây" che dữ liệu cá nhân theo cùng quy tắc với phần đọc chi tiết audit: người không có quyền đọc
/// dữ liệu cá nhân của module không thấy email / điện thoại trong câu (giá trị trước lẫn sau); trường bí mật không bao
/// giờ hiện, kể cả với người có quyền.
#[tokio::test]
async fn hoat_dong_che_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("clerk", 1, &["people.read"])
            .user("full", 2, &["people.read", "people.read_personal"])
            .module(People)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder { keys: (*keys).clone() };
        let delivered = Delivered::new(
            app.default_tenant(),
            "people",
            "people.contact_changed",
            json!({
                "before": {"email": "old@example.com", "phone": "0901111111"},
                "after": {
                    "name": "Ada",
                    "email": "ada@example.com",
                    "phone": "0902222222",
                    "password": "hunter2-secret",
                },
            }),
        )
        .actor(Actor::user(Uuid::now_v7()))
        .occurred_at(Timestamp::now());
        recorder.handle(&delivered).await.unwrap();

        let masked = sentences(&app, "clerk").await;
        assert_eq!(masked.len(), 1, "{masked:?}");
        for hidden in [
            "ada@example.com",
            "old@example.com",
            "0902222222",
            "0901111111",
            "hunter2-secret",
            "Ada",
        ] {
            assert!(!masked[0].contains(hidden), "lộ `{hidden}`: {masked:?}");
        }
        assert_eq!(masked[0], "— changed —: — / — / —", "chỗ trống đã che thành dấu —");
        let full = sentences(&app, "full").await;
        assert!(full[0].contains("ada@example.com") && full[0].contains("0902222222"), "{full:?}");
        assert!(!full[0].contains("hunter2-secret"), "bí mật không bao giờ hiện: {full:?}");
        assert!(full[0].contains(crate::recorder::REDACTED), "{full:?}");
    })
    .await
    .unwrap();
}

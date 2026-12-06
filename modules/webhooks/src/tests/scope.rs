//! Endpoint theo nhánh (mô hình mối đe doạ 04/12): người quản lý một nhánh chỉ tạo / thấy endpoint của nhánh mình,
//! endpoint đó chỉ nhận event của nhánh, và tạm dừng khi chủ mất tài khoản, quyền hay credential. Endpoint của cả
//! khách giữ hành vi cũ.

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::event::EventCatalog;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, TenantHint};
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::{
    DEMO_EVENT, DEMO_PERSONAL, DEMO_READ, PERSONAL_EVENT, PRIVATE_EVENT, Setup, count_rows,
    deliveries, setup,
};
use crate::delivery::Fanout;
use crate::scope::Owners;
use crate::service::{EndpointChanges, NewEndpoint};

/// Bộ xác thực giả: quyền hiện tại của từng người (đổi được giữa chừng) và credential đã thu hồi.
#[derive(Default)]
struct Directory {
    people: Mutex<HashMap<Uuid, Principal>>,
    revoked: Mutex<HashSet<Uuid>>,
    /// Người mà tra cứu lỗi (giả database trục trặc).
    failing: Mutex<HashSet<Uuid>>,
}

impl Directory {
    fn set(&self, principal: &Principal) {
        self.people.lock().unwrap().insert(principal.user_id(), principal.clone());
    }
}

#[autoxide_kernel::async_trait]
impl Authenticator for Directory {
    async fn authenticate(&self, _: Option<&str>, _: &TenantHint) -> Result<Principal, Error> {
        Err(Error::internal("not used in tests"))
    }

    async fn principal_of(
        &self,
        _: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        if self.failing.lock().unwrap().contains(&user_id) {
            return Err(Error::internal("the directory is down"));
        }
        Ok(self.people.lock().unwrap().get(&user_id).cloned())
    }

    async fn credential_active(&self, _: &TenantContext, credential: Uuid) -> Result<bool, Error> {
        Ok(!self.revoked.lock().unwrap().contains(&credential))
    }
}

struct Tree {
    root: OrgId,
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

const MANAGE: &str = "webhooks.manage";

fn staff(user: u128, org: OrgId, scope: Scope, permissions: &[&str]) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(user),
        permissions.iter().map(|name| ((*name).to_owned(), Grant::new(org, scope))),
    )
}

/// `setup` của module, cộng cây gốc → a → a1, gốc → b, và bộ nhận event dùng `directory` để kiểm lại chủ.
async fn tree_setup(test: &TestDatabase) -> (Setup, Tree, Arc<Directory>) {
    let mut setup = setup(test, false).await;
    let write = setup.tenant.db().begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let tree = Tree { root, a: org(), b: org(), a1: org() };
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.b, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a1, tree.a, 8).await.unwrap();
    write.commit().await.unwrap();
    assert_eq!(root, root_of(DEFAULT_TENANT));
    let directory = Arc::new(Directory::default());
    let catalog = EventCatalog::new(vec![
        (
            "demo",
            vec![
                autoxide_kernel::event::EventInfo::new(DEMO_EVENT, "Something happened."),
                autoxide_kernel::event::EventInfo::new(
                    PRIVATE_EVENT,
                    "Something only readers see.",
                )
                .streamable(DEMO_READ),
                // Chỉ ở bộ giao (service không cho đăng ký đích danh): endpoint nghe `*` nhận nó.
                autoxide_kernel::event::EventInfo::new(
                    PERSONAL_EVENT,
                    "A person was added (with their email).",
                )
                .personal(DEMO_PERSONAL),
            ],
        ),
        ("webhooks", crate::events::all()),
    ])
    .unwrap();
    let permissions = autoxide_kernel::unstable::access::PermissionCatalog::new(vec![
        ("demo", vec![DEMO_READ, DEMO_PERSONAL]),
        ("webhooks", crate::permissions::all()),
    ])
    .unwrap();
    let authenticator: Arc<dyn Authenticator> = directory.clone();
    setup.fanout = Fanout {
        jobs: JobQueue::new("webhooks"),
        owners: Owners::new(Some(authenticator), permissions, &catalog),
        outbox: Outbox::standalone("webhooks", crate::events::all()),
    };
    (setup, tree, directory)
}

fn new(org: Option<OrgId>, events: &[&str]) -> NewEndpoint {
    NewEndpoint {
        org_id: org.map(|org| org.as_uuid()),
        url: "https://example.com/hook".to_owned(),
        description: String::new(),
        events: events.iter().map(|event| (*event).to_owned()).collect(),
    }
}

/// Event `name` ở nút `org` (`None`: event không nêu nút).
fn event_at(setup: &Setup, name: &str, org: Option<OrgId>) -> Delivered {
    let payload = match org {
        Some(org) => json!({"after": {"org_id": org.as_uuid()}}),
        None => json!({"after": {}}),
    };
    Delivered::new(setup.tenant.clone(), "demo", name.to_owned(), payload)
}

/// Số lần gửi đã tạo cho endpoint `id`.
async fn sent_to(setup: &Setup, id: Uuid) -> usize {
    deliveries(&setup.database).await.iter().filter(|row| row.endpoint_id == id).count()
}

#[tokio::test]
async fn endpoint_nhanh_chi_nhan_event_cua_nhanh() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        directory.set(&north);
        directory.set(&boss);

        // Không nêu nút: nút duy nhất người tạo quản lý webhook. Nút khác hay cả khách: ngoài phạm vi.
        let branch = service
            .create(&setup.tenant, &north, new(None, &[DEMO_EVENT, PRIVATE_EVENT]))
            .await
            .unwrap()
            .endpoint;
        assert_eq!(branch.org_id, Some(tree.a.as_uuid()));
        for org in [tree.b, tree.root] {
            let error =
                service.create(&setup.tenant, &north, new(Some(org), &["*"])).await.unwrap_err();
            assert_eq!(error.code(), "org_out_of_scope", "{org:?}");
        }
        // Người quản lý cả khách: endpoint của cả khách (`org_id` NULL), như trước.
        let whole = service.create(&setup.tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        assert_eq!(whole.org_id, None);

        for org in [Some(tree.a1), Some(tree.a), Some(tree.b), None] {
            setup.fanout.handle(&event_at(&setup, DEMO_EVENT, org)).await.unwrap();
            setup.fanout.handle(&event_at(&setup, PRIVATE_EVENT, org)).await.unwrap();
        }
        // a1, a: cả hai event; b và không nêu nút: không.
        assert_eq!(sent_to(&setup, branch.id).await, 4);
        assert_eq!(sent_to(&setup, whole.id).await, 8);
        let reloaded = service.get(&setup.tenant, &north, branch.id).await.unwrap();
        assert_eq!(reloaded.disabled_at, None, "event outside the branch never pauses it");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_khac_khong_thay_endpoint_va_lan_gui() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE]);
        let south = staff(0x20, tree.b, Scope::Subtree, &[MANAGE]);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE]);
        for person in [&north, &south, &boss] {
            directory.set(person);
        }
        let in_a =
            service.create(&setup.tenant, &north, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        let whole =
            service.create(&setup.tenant, &boss, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();

        let page = PageRequest::default();
        let ids = |list: Vec<crate::service::Endpoint>| {
            list.into_iter().map(|endpoint| endpoint.id).collect::<Vec<_>>()
        };
        let listed = service.list(&setup.tenant, &south, None, &page).await.unwrap().data;
        assert!(listed.is_empty(), "south sees neither north's nor the tenant's endpoint");
        let listed = service.list(&setup.tenant, &north, None, &page).await.unwrap().data;
        assert_eq!(ids(listed), [in_a.id]);
        let mut listed = ids(service.list(&setup.tenant, &boss, None, &page).await.unwrap().data);
        listed.sort();
        assert_eq!(listed, [in_a.id, whole.id]);

        // Ngoài phạm vi: 404 như không có, kể cả sửa / xoá / thay secret.
        let hidden = "webhooks.endpoint_not_found";
        assert_eq!(service.get(&setup.tenant, &south, in_a.id).await.unwrap_err().code(), hidden);
        assert_eq!(service.get(&setup.tenant, &north, whole.id).await.unwrap_err().code(), hidden);
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        let error = service.update(&setup.tenant, &south, in_a.id, off, None).await.unwrap_err();
        assert_eq!(error.code(), hidden);
        let error = service.rotate_secret(&setup.tenant, &south, in_a.id).await.unwrap_err();
        assert_eq!(error.code(), hidden);
        assert_eq!(
            service.delete(&setup.tenant, &south, in_a.id).await.unwrap_err().code(),
            hidden
        );

        // Lần gửi (thân là event của nhánh): chỉ của endpoint trong phạm vi.
        let all = async |who: &Principal| {
            let found = service.all_deliveries(&setup.tenant, who, None, None, &page).await;
            found.unwrap().data.len()
        };
        assert_eq!(all(&south).await, 0);
        assert_eq!(all(&north).await, 1);
        assert_eq!(all(&boss).await, 2);
        let delivery = deliveries(&setup.database).await[0].id;
        let error = service.redeliver(&setup.tenant, &south, delivery).await.unwrap_err();
        assert_eq!(error.code(), "webhooks.delivery_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chu_mat_quyen_tai_khoan_hay_key_thi_endpoint_tam_dung() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        directory.set(&boss);
        let paused_events = async || {
            count_rows(
                &setup.database,
                "SELECT COUNT(*) FROM webhooks_events WHERE name = 'webhooks.endpoint_paused'",
            )
            .await
        };

        // 1. Mất `webhooks.manage` ở nút của endpoint: tạm dừng `permission_lost`, có event, lần gửi không tạo.
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        directory.set(&north);
        let endpoint =
            service.create(&setup.tenant, &north, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        directory.set(&staff(0x10, tree.a, Scope::Subtree, &["demo.read"]));
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        let paused = service.get(&setup.tenant, &boss, endpoint.id).await.unwrap();
        assert!(paused.disabled_at.is_some());
        assert_eq!(paused.paused_reason.as_deref(), Some("permission_lost"));
        assert_eq!(sent_to(&setup, endpoint.id).await, 0);
        assert_eq!(paused_events().await, 1);
        // Event kế tiếp: đã tắt, không tạm dừng lần nữa.
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        assert_eq!(paused_events().await, 1);

        // Người khác có quyền bật lại: thành chủ, lý do xoá, nhận event trở lại.
        let on = EndpointChanges { disabled: Some(false), ..Default::default() };
        let back = service.update(&setup.tenant, &boss, endpoint.id, on, None).await.unwrap();
        assert_eq!((back.disabled_at, back.paused_reason.clone()), (None, None));
        assert_eq!(back.owner_id, Some(boss.user_id()));
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a1))).await.unwrap();
        assert_eq!(sent_to(&setup, endpoint.id).await, 1);

        // 2. Mất `stream_permission` của event đăng ký ở mọi nút: tạm dừng `permission_lost`.
        let reader = staff(0x11, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        directory.set(&reader);
        let private = service
            .create(&setup.tenant, &reader, new(None, &[PRIVATE_EVENT]))
            .await
            .unwrap()
            .endpoint;
        directory.set(&staff(0x11, tree.a, Scope::Subtree, &[MANAGE]));
        setup.fanout.handle(&event_at(&setup, PRIVATE_EVENT, Some(tree.a))).await.unwrap();
        let reason = service.get(&setup.tenant, &boss, private.id).await.unwrap().paused_reason;
        assert_eq!(reason.as_deref(), Some("permission_lost"));

        // 3. Tài khoản chủ không còn: `owner_unavailable`.
        let gone = staff(0x12, tree.a, Scope::Subtree, &[MANAGE]);
        directory.set(&gone);
        let orphan =
            service.create(&setup.tenant, &gone, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        directory.people.lock().unwrap().remove(&gone.user_id());
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        let reason = service.get(&setup.tenant, &boss, orphan.id).await.unwrap().paused_reason;
        assert_eq!(reason.as_deref(), Some("owner_unavailable"));

        // 4. Tạo bằng API key, key bị thu hồi (kể cả khi event thu hồi không tới): `credential_revoked`.
        let key = Uuid::now_v7();
        let machine = staff(0x13, tree.a, Scope::Subtree, &[MANAGE]).via_api_key(key);
        directory.set(&staff(0x13, tree.a, Scope::Subtree, &[MANAGE]));
        let keyed = service
            .create(&setup.tenant, &machine, new(None, &[DEMO_EVENT]))
            .await
            .unwrap()
            .endpoint;
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        assert_eq!(sent_to(&setup, keyed.id).await, 1);
        directory.revoked.lock().unwrap().insert(key);
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        let reason = service.get(&setup.tenant, &boss, keyed.id).await.unwrap().paused_reason;
        assert_eq!(reason.as_deref(), Some("credential_revoked"));
        assert_eq!(sent_to(&setup, keyed.id).await, 1);

        // Chủ bị thu hẹp (cây a → chỉ nút a): event ở nút con a1 bỏ qua, ở a vẫn gửi, không tạm dừng.
        let wide = staff(0x14, tree.a, Scope::Subtree, &[MANAGE]);
        directory.set(&wide);
        let narrowed =
            service.create(&setup.tenant, &wide, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        directory.set(&staff(0x14, tree.a, Scope::Unit, &[MANAGE]));
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a1))).await.unwrap();
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        assert_eq!(sent_to(&setup, narrowed.id).await, 1);
        let reloaded = service.get(&setup.tenant, &boss, narrowed.id).await.unwrap();
        assert_eq!(reloaded.disabled_at, None);

        // Quyền được nới sau khi tạo không tới endpoint: bản chụp lúc tạo (chỉ nút a) giới hạn, nút con a1 vẫn ngoài.
        let unit = staff(0x15, tree.a, Scope::Unit, &[MANAGE]);
        directory.set(&unit);
        let small =
            service.create(&setup.tenant, &unit, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        directory.set(&staff(0x15, tree.root, Scope::Tenant, &[MANAGE]));
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a1))).await.unwrap();
        assert_eq!(sent_to(&setup, small.id).await, 0);
    })
    .await
    .unwrap();
}

/// Endpoint của cả khách: đổi địa chỉ hay bật lại cần `stream_permission` của mọi event nó nhận (không thì là đường
/// vòng đọc event luồng event chặn); tạo / trỏ bằng API key thì key bị thu hồi làm endpoint tạm dừng. Tạo bằng phiên
/// thì không giữ credential, vẫn nhận như trước.
#[tokio::test]
async fn endpoint_ca_khach_kiem_quyen_khi_doi_dia_chi_va_dung_khi_thu_hoi_key() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        directory.set(&boss);
        let everything =
            service.create(&setup.tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        assert_eq!((everything.org_id, everything.owner_credential), (None, None));

        // Quản trị webhook cả khách nhưng không đọc được `demo.private`: không trỏ được endpoint `*` về chỗ mình.
        let admin = staff(0x41, tree.root, Scope::Tenant, &[MANAGE]);
        let elsewhere = EndpointChanges {
            url: Some("https://attacker.example/hook".into()),
            ..Default::default()
        };
        let refused = service.update(&setup.tenant, &admin, everything.id, elsewhere, None).await;
        assert_eq!(refused.unwrap_err().code(), "permission_denied");
        // Tắt rồi bật lại cũng vậy; chỉ đổi mô tả thì được.
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        service.update(&setup.tenant, &admin, everything.id, off, None).await.unwrap();
        let on = EndpointChanges { disabled: Some(false), ..Default::default() };
        let refused = service.update(&setup.tenant, &admin, everything.id, on, None).await;
        assert_eq!(refused.unwrap_err().code(), "permission_denied");
        let note = EndpointChanges { description: Some("note".into()), ..Default::default() };
        service.update(&setup.tenant, &admin, everything.id, note, None).await.unwrap();

        // Bật lại bằng API key của người đủ quyền: endpoint giữ key; key bị thu hồi thì tạm dừng `credential_revoked`.
        let key = Uuid::now_v7();
        let machine = boss.clone().via_api_key(key);
        let on = EndpointChanges { disabled: Some(false), ..Default::default() };
        let back = service.update(&setup.tenant, &machine, everything.id, on, None).await.unwrap();
        assert_eq!(back.owner_credential, Some(key));
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.b))).await.unwrap();
        assert_eq!(sent_to(&setup, everything.id).await, 1);
        directory.revoked.lock().unwrap().insert(key);
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.b))).await.unwrap();
        let paused = service.get(&setup.tenant, &boss, everything.id).await.unwrap();
        assert_eq!(paused.paused_reason.as_deref(), Some("credential_revoked"));
        assert_eq!(sent_to(&setup, everything.id).await, 1);
    })
    .await
    .unwrap();
}

/// Xét chủ của một endpoint lỗi (database trục trặc): endpoint khác vẫn nhận lần gửi, bộ nhận báo lỗi để event được
/// giao lại; lần giao lại khi hết lỗi gửi cho endpoint lỗi mà không tạo trùng cho endpoint đã có.
#[tokio::test]
async fn loi_mot_endpoint_khong_chan_endpoint_khac_va_duoc_giao_lai() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let north = staff(0x20, tree.a, Scope::Subtree, &[MANAGE]);
        let other = staff(0x21, tree.a, Scope::Subtree, &[MANAGE]);
        directory.set(&north);
        directory.set(&other);
        let broken =
            service.create(&setup.tenant, &north, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        let fine =
            service.create(&setup.tenant, &other, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        directory.failing.lock().unwrap().insert(north.user_id());
        let event = event_at(&setup, DEMO_EVENT, Some(tree.a));
        assert!(setup.fanout.handle(&event).await.is_err(), "the event is delivered again");
        assert_eq!((sent_to(&setup, broken.id).await, sent_to(&setup, fine.id).await), (0, 1));
        directory.failing.lock().unwrap().clear();
        setup.fanout.handle(&event).await.unwrap();
        assert_eq!((sent_to(&setup, broken.id).await, sent_to(&setup, fine.id).await), (1, 1));
    })
    .await
    .unwrap();
}

/// Người vào từ khách khác (uỷ quyền, quyền hỗ trợ) không làm chủ endpoint nhánh được — `principal_of` ở khách này
/// không biết họ, endpoint sẽ tự tạm dừng ở event đầu: từ chối rõ ngay lúc tạo. Endpoint của cả khách vẫn tạo được.
#[tokio::test]
async fn nguoi_ngoai_khach_khong_lam_chu_endpoint_nhanh() {
    TestDatabase::run(async |test| {
        let (setup, tree, _) = tree_setup(test).await;
        let service = &setup.service;
        for access in [
            autoxide_kernel::access::AccessPath::Delegation(Uuid::now_v7()),
            autoxide_kernel::access::AccessPath::Support(Uuid::now_v7()),
        ] {
            let visitor =
                staff(0x50, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]).with_access(access);
            let error = service
                .create(&setup.tenant, &visitor, new(Some(tree.a), &[DEMO_EVENT]))
                .await
                .unwrap_err();
            assert_eq!(error.code(), "webhooks.owner_outside_tenant", "{access:?}");
            let whole = service
                .create(&setup.tenant, &visitor, new(Some(tree.root), &[DEMO_EVENT]))
                .await
                .unwrap()
                .endpoint;
            assert_eq!((whole.org_id, whole.owner_id), (None, None));
        }
    })
    .await
    .unwrap();
}

/// Chỉ đổi mô tả hay tắt endpoint nhánh: chỉ cần `webhooks.manage` ở nút, không đòi `stream_permission` của event và
/// không đổi chủ. Đổi địa chỉ / event hay bật lại vẫn đòi đủ quyền.
#[tokio::test]
async fn doi_mo_ta_hay_tat_khong_doi_quyen_doc_event() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        let clerk = staff(0x13, tree.a, Scope::Subtree, &[MANAGE]);
        directory.set(&north);
        directory.set(&clerk);
        let endpoint = service
            .create(&setup.tenant, &north, new(None, &[PRIVATE_EVENT]))
            .await
            .unwrap()
            .endpoint;

        let rename = EndpointChanges { description: Some("Kho".to_owned()), ..Default::default() };
        let renamed =
            service.update(&setup.tenant, &clerk, endpoint.id, rename, None).await.unwrap();
        assert_eq!(renamed.description, "Kho");
        assert_eq!(renamed.owner_id, Some(north.user_id()), "chủ giữ nguyên");
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        let off = service.update(&setup.tenant, &clerk, endpoint.id, off, None).await.unwrap();
        assert!(off.disabled_at.is_some());
        assert_eq!(off.owner_id, Some(north.user_id()));

        for changes in [
            EndpointChanges { disabled: Some(false), ..Default::default() },
            EndpointChanges {
                url: Some("https://example.org/other".to_owned()),
                ..Default::default()
            },
        ] {
            let error = service
                .update(&setup.tenant, &clerk, endpoint.id, changes, None)
                .await
                .unwrap_err();
            assert_eq!(error.code(), "permission_denied", "{error:?}");
        }
        // Người không quản lý webhook ở nút đó không đổi được cả mô tả.
        let south = staff(0x20, tree.b, Scope::Subtree, &[MANAGE, "demo.read"]);
        let rename = EndpointChanges { description: Some("x".to_owned()), ..Default::default() };
        let error =
            service.update(&setup.tenant, &south, endpoint.id, rename, None).await.unwrap_err();
        assert_eq!(error.code(), "webhooks.endpoint_not_found");
    })
    .await
    .unwrap();
}

/// `m0009`: endpoint đang bật có từ trước (không biết ai tạo, có thể là người chỉ quản lý một nhánh) bị tạm dừng chờ rà
/// (`review_after_upgrade`); endpoint đã tắt giữ nguyên. Người quản lý cả khách bật lại được.
#[tokio::test]
async fn m0009_tam_dung_endpoint_cu_cho_ra_lai() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::migration::ModuleMigrations;
        use autoxide_kernel::unstable::migration::Migrator;
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        directory.set(&boss);
        let on = service.create(&setup.tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        let off = service.create(&setup.tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        let disable = EndpointChanges { disabled: Some(true), ..Default::default() };
        service.update(&setup.tenant, &boss, off.id, disable, None).await.unwrap();

        // Lùi về ngay trước m0009 rồi chạy lại từ đó.
        let all = crate::migration::all();
        let from = all.iter().position(|m| m.name() == "m0009_endpoint_scope").unwrap();
        let steps = u32::try_from(all.len() - from).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("webhooks", all)]).unwrap();
        migrator.down(&setup.database, "webhooks", steps).await.unwrap();
        migrator.up(&setup.database).await.unwrap();

        // Quay lui sau khi đã tạm dừng: endpoint bị `up` tạm dừng bật lại (bản cũ không có `paused_reason`), endpoint
        // người tắt vẫn tắt; rồi chạy lại `up` như trên.
        migrator.down(&setup.database, "webhooks", steps).await.unwrap();
        let sql = "SELECT COUNT(*) FROM webhooks_endpoint WHERE disabled_at IS NULL";
        let enabled: Vec<(i64,)> =
            autoxide_testkit::all_tenants(&setup.database).read().sql(sql).all().await.unwrap();
        assert_eq!(enabled, vec![(1,)], "only the endpoint the migration paused is enabled again");
        migrator.up(&setup.database).await.unwrap();

        let paused = service.get(&setup.tenant, &boss, on.id).await.unwrap();
        assert!(paused.disabled_at.is_some());
        assert_eq!(paused.paused_reason.as_deref(), Some("review_after_upgrade"));
        let still_off = service.get(&setup.tenant, &boss, off.id).await.unwrap();
        assert!(still_off.disabled_at.is_some());
        assert_eq!(still_off.paused_reason, None);
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, None)).await.unwrap();
        assert_eq!(sent_to(&setup, on.id).await, 0);

        let enable = EndpointChanges { disabled: Some(false), ..Default::default() };
        let back = service.update(&setup.tenant, &boss, on.id, enable, None).await.unwrap();
        assert_eq!((back.disabled_at, back.paused_reason), (None, None));
    })
    .await
    .unwrap();
}

/// Event mang dữ liệu cá nhân (`EventInfo::personal`): chủ endpoint (nhánh hay cả khách) thiếu quyền đọc không che thì
/// riêng event đó bị bỏ qua — endpoint không dừng, event khác vẫn giao. Endpoint cả khách cũng kiểm lại người nhận trách
/// nhiệm lúc giao: mất quyền thì ngừng nhận các event đó.
#[tokio::test]
async fn event_ca_nhan_bo_qua_khi_chu_thieu_quyen() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        let full =
            staff(0x50, tree.root, Scope::Tenant, &[MANAGE, "demo.read", "demo.read_personal"]);
        for person in [&north, &boss, &full] {
            directory.set(person);
        }
        let branch =
            service.create(&setup.tenant, &north, new(None, &["*"])).await.unwrap().endpoint;
        let whole = service.create(&setup.tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        let trusted =
            service.create(&setup.tenant, &full, new(None, &["*"])).await.unwrap().endpoint;

        setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, Some(tree.a))).await.unwrap();
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        assert_eq!(sent_to(&setup, branch.id).await, 1, "only the event without personal data");
        assert_eq!(sent_to(&setup, whole.id).await, 1, "only the event without personal data");
        assert_eq!(sent_to(&setup, trusted.id).await, 2);
        let reloaded = service.get(&setup.tenant, &north, branch.id).await.unwrap();
        assert_eq!(
            reloaded.disabled_at, None,
            "a skipped personal event never pauses the endpoint"
        );

        // Người nhận trách nhiệm endpoint cả khách mất quyền đọc không che: các event đó ngừng tới endpoint.
        directory.set(&boss);
        directory.set(&staff(0x50, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]));
        setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, None)).await.unwrap();
        assert_eq!(sent_to(&setup, trusted.id).await, 2);
    })
    .await
    .unwrap();
}

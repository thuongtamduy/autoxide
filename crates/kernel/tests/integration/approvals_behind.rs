//! Lệnh đã duyệt xét RIÊNG từng người đứng sau nó: bản ghi được chia sẻ cho ai, quyền người duyệt có đúng lúc duyệt; và câu trả
//! lời khi bị từ chối nói đúng ai thiếu, không bị giữ theo `Idempotency-Key`.

use std::sync::Arc;

use autoxide_kernel::access::{
    ActorKind, Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission,
};
use autoxide_kernel::db::{Queries as _, Record};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Path, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::Method;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const WRITE: ScopedPermission = ScopedPermission::new("probe.write", "Edit probes.");
const EXTRA: Permission = Permission::new("probe.extra", "Extra.");
const OTHER: Permission = Permission::new("probe.other", "Unrelated.");
/// Theo đơn vị, và không lệnh nào khai: chỉ handler xét.
const FAR: ScopedPermission = ScopedPermission::new("probe.far", "Reach a unit.");
const ITEMS: ShareKind = ShareKind::new(
    "probe.item",
    WRITE.permission(),
    &[ShareRelation::new("editor", &[WRITE.permission()])],
);
const ITEM: Uuid = Uuid::from_u128(0x1);
const ROLE: Uuid = Uuid::from_u128(0xA0);
/// Bản ghi nằm ở nhánh 72 (ngoài nhánh 71 của agent), của một người thứ ba.
const TARGET: OrgTarget = OrgTarget::owned(unit(72), Some(Uuid::from_u128(0x77)));

struct Items;

#[async_trait::async_trait]
impl ShareTarget for Items {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok((id == ITEM).then_some(TARGET))
    }
}

/// Một dòng để hỏi danh sách (`scope_on`) cùng câu với một bản ghi.
#[derive(Record, Clone, Debug)]
#[record(table = "kernel_shares", scope = tenant)]
struct Shared {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    object_id: Uuid,
    subject_id: Uuid,
}

/// Erase one item; an AI agent's call waits for approval.
#[endpoint(delete, path = "/items/{id}", permission = "probe.write", approval = "agent",
    params(("id" = Uuid, Path, description = "The item.")),
    responses((status = 204, description = "Done.")))]
async fn erase(
    principal: Principal,
    tenant: TenantContext,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&WRITE)?;
    let read = tenant.db().read_latest();
    // Một bản ghi, cả trang, và danh sách trả lời như nhau.
    let one = principal.access_on(&read, &WRITE, &ITEMS, id, TARGET).await?;
    let page = principal.access_on_many(&read, &WRITE, &ITEMS, &[(id, TARGET)]).await?;
    assert_eq!(page, [one]);
    let allowed = principal.check_on(&read, &WRITE, &ITEMS, id, TARGET).await?;
    assert_eq!(allowed == autoxide_kernel::access::Decision::Allow, one.is_some());
    // Cột nút và chủ không có ở bảng này nên chỉ hỏi được phần chia sẻ: `subject_id` không bao giờ là một nút hay chủ bản ghi.
    let list = principal.scope_on(
        &tenant,
        &WRITE,
        &ITEMS,
        Shared::OBJECT_ID,
        Shared::SUBJECT_ID,
        None::<autoxide_kernel::db::Col<Shared, Uuid>>,
    )?;
    let listed = read.find::<Shared>().filter(list).exists().await?;
    assert!(!listed || one.is_some(), "danh sách rộng hơn một bản ghi");
    let transaction = tenant.db().begin_write().await?;
    let allowed = principal.require_write_on(&transaction, &WRITE, &ITEMS, id, TARGET).await;
    transaction.rollback().await?;
    assert_eq!(allowed.is_ok(), one.is_some());
    allowed.map(|()| NoContent)
}

/// Act; an AI agent's call waits for approval.
#[endpoint(post, path = "/act/{what}", permission = "probe.write", approval = "agent",
    params(("what" = String, Path, description = "What to do.")),
    responses((status = 204, description = "Done.")))]
async fn act(
    principal: Principal,
    tenant: TenantContext,
    Path(what): Path<String>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&WRITE)?;
    done(&principal, &tenant, &what).await
}

/// Act on something of your own; an AI agent's call waits for its owner.
#[endpoint(post, path = "/mine/{what}", signed_in, approval = "agent",
    params(("what" = String, Path, description = "What to do.")),
    responses((status = 204, description = "Done.")))]
async fn mine(
    principal: Principal,
    tenant: TenantContext,
    Path(what): Path<String>,
) -> Result<NoContent, Error> {
    done(&principal, &tenant, &what).await
}

async fn done(
    principal: &Principal,
    tenant: &TenantContext,
    what: &str,
) -> Result<NoContent, Error> {
    let read = tenant.db().read_latest();
    match what {
        "root" => principal.require_at_root(&FAR)?,
        "list" => {
            principal.scope(
                &FAR,
                Shared::OBJECT_ID,
                None::<autoxide_kernel::db::Col<Shared, Uuid>>,
            )?;
        }
        "unit" => {
            principal.default_unit(&read, &FAR).await?;
        }
        "at-72" | "at-73" => {
            let org = unit(if what == "at-72" { 72 } else { 73 });
            principal.require_at(&read, &FAR, OrgTarget::unowned(org)).await?;
        }
        "extra" => principal.require(&EXTRA)?,
        "any" => principal.require_any(&[&EXTRA, &OTHER])?,
        "closed" => return Err(Error::forbidden("probe.closed_today", "Closed today.")),
        "busy" => {
            principal
                .require(&EXTRA)
                .map_err(|_| Error::forbidden("tenant_read_only", "Locked."))?;
        }
        "beyond" => principal.ask(|who| {
            who.require(&EXTRA)
                .map_err(|_| Error::forbidden("probe.beyond_you", "More than you may do."))
        })?,
        _ => {}
    }
    Ok(NoContent)
}

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([WRITE.permission(), EXTRA, OTHER, FAR.permission()])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.shareable(ITEMS, Arc::new(Items))?;
        context.routes(routes![erase, act, mine])
    }
}

const fn unit(id: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(id))
}

fn who(user: u128, org: OrgId, names: &[&str]) -> Principal {
    let grants = names.iter().map(|name| ((*name).to_owned(), Grant::new(org, Scope::Subtree)));
    Principal::with_grants(Uuid::from_u128(user), grants)
}

fn robot(principal: Principal) -> Principal {
    principal.via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent)
}

const W: &str = "probe.write";
const F: &str = "probe.far";
const ALL: [&str; 4] = [W, "probe.extra", "probe.other", F];

async fn app(test: &TestDatabase) -> TestApp {
    let root = root_of(DEFAULT_TENANT);
    let store: Arc<dyn IdempotencyStore> = Arc::new(MemoryIdempotencyStore::default());
    let app = TestApp::builder(test)
        .provide::<dyn IdempotencyStore>(store)
        // Một key gửi hàng chục lệnh liền nhau.
        .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "1000")
        .principal("robot", robot(who(9, unit(71), &[W])))
        // Cùng quyền thường trực với agent; khác nhau ở chỗ bản ghi được chia sẻ cho ai.
        .principal("plain", who(3, unit(71), &[W]))
        .principal("sharer", who(4, unit(71), &[W]).with_roles([ROLE]))
        .principal("chief", who(1, root, &ALL))
        .module(Probe)
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    for id in [71, 72, 73] {
        OrgTree::insert(&write, DEFAULT_TENANT, unit(id), root, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    app
}

async fn send(
    app: &TestApp,
    (method, path): (Method, &str),
    token: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (u16, Value) {
    let mut request = app.request(method, path).token(token);
    if let Some(body) = body {
        request = request.json(body.clone());
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code().as_u16(), serde_json::from_str(&answer.text()).unwrap_or_default())
}

/// Agent xin, `approver` duyệt, `after` (chủ agent hay người duyệt đổi quyền), agent gửi lại; bị từ chối thì xin lại cùng key phải
/// là một yêu cầu mới. Trả về mã lỗi, rỗng khi lệnh chạy.
async fn through(
    app: &TestApp,
    (method, path): (Method, &str),
    approver: &str,
    after: impl FnOnce(),
) -> String {
    through_with(app, (method, path), None, approver, after).await
}

/// [`through`] cho lệnh có thân.
async fn through_with(
    app: &TestApp,
    (method, path): (Method, &str),
    body: Option<&Value>,
    approver: &str,
    after: impl FnOnce(),
) -> String {
    let key = Uuid::now_v7().to_string();
    let key = ("idempotency-key", key.as_str());
    let (status, asked) = send(app, (method.clone(), path), "robot", &[key], body).await;
    assert_eq!(status, 202, "{asked}");
    let id = asked["data"]["id"].as_str().unwrap();
    let approve = format!("/api/v1/kernel/approvals/{id}/approve");
    let (status, decided) = send(app, (Method::POST, &approve), approver, &[], None).await;
    assert_eq!(status, 200, "{decided}");
    after();
    let headers = [key, ("autoxide-approval", id)];
    let (status, ran) = send(app, (method.clone(), path), "robot", &headers, body).await;
    if status < 300 {
        return String::new();
    }
    assert!(status == 403 || status == 404, "{ran}");
    let (status, again) = send(app, (method, path), "robot", &[key], body).await;
    assert_eq!(status, 202, "xin lại cùng key: {again}");
    // Quyết luôn yêu cầu mới: để nó chờ thì lần xin sau của cùng lệnh nhận lại nó, với quyền của agent lúc này.
    let id = again["data"]["id"].as_str().unwrap();
    let reject = format!("/api/v1/kernel/approvals/{id}/reject");
    let reason = json!({"reason": "Not needed"});
    let (status, decided) = send(app, (Method::POST, &reject), approver, &[], Some(&reason)).await;
    assert_eq!(status, 200, "{decided}");
    ran["code"].as_str().unwrap().to_owned()
}

/// Bản ghi chỉ tới được nhờ chia sẻ: người duyệt cũng phải với tới nó (bằng chia sẻ hay bằng phạm vi), agent phải với tới từ lúc xin.
#[tokio::test]
async fn ban_ghi_chia_se_xet_tung_nguoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let path = format!("/api/v1/probe/items/{ITEM}");
        let erase = || (Method::DELETE, path.as_str());
        for (kind, subject) in [("role", ROLE), ("user", Uuid::from_u128(9))] {
            let share = json!({"object_kind": "probe.item", "object_id": ITEM, "subject_kind": kind, "subject_id": subject, "relation": "editor"});
            let made =
                app.post("/api/v1/kernel/shares").token("chief").json(share).send().await.unwrap();
            assert!(made.status_code().is_success(), "{}", made.text());
            let holding = |role: bool| {
                let agent = who(9, unit(71), &[W]);
                robot(if role { agent.with_roles([ROLE]) } else { agent })
            };
            let set = |principal| app.users().set("robot", principal);
            set(holding(kind == "role"));
            // Người không được chia sẻ và phạm vi không phủ: tự làm thì bị từ chối, duyệt cho agent cũng không chạy.
            assert_eq!(send(&app, erase(), "plain", &[], None).await.0, 403);
            assert_eq!(through(&app, erase(), "plain", || ()).await, "kernel.approval_too_narrow");
            // Người tới nó bằng phạm vi thì được.
            assert_eq!(through(&app, erase(), "chief", || ()).await, "");
            if kind == "role" {
                assert_eq!(through(&app, erase(), "sharer", || ()).await, "");
                // Agent chỉ có role đó SAU lúc xin.
                set(holding(false));
                let late = through(&app, erase(), "sharer", || set(holding(true))).await;
                assert_eq!(late, "kernel.approval_too_narrow");
            }
            let id = made.json()["data"]["id"].as_str().unwrap().to_owned();
            let gone = format!("/api/v1/kernel/shares/{id}");
            assert!(send(&app, (Method::DELETE, &gone), "chief", &[], None).await.0 < 300);
        }
    })
    .await
    .unwrap();
}

/// Người duyệt có quyền thường trực rộng hơn thứ họ dùng được LÚC DUYỆT (role chỉ có hiệu lực giờ khác, địa chỉ khác): lệnh chỉ
/// được phần họ có ở cả hai lúc.
#[tokio::test]
async fn quyen_nguoi_duyet_co_luc_duyet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let extra = (Method::POST, "/api/v1/probe/act/extra");
        app.users().set("robot", robot(who(9, unit(71), &ALL)));
        // `principal_of` trả bản mới nhất: lúc quyết chỉ có `probe.write`, lúc agent gửi lại thì có đủ.
        let grown = || app.users().set("plain", who(3, unit(71), &ALL));
        assert_eq!(
            through(&app, extra.clone(), "plain", grown).await,
            "kernel.approval_too_narrow"
        );
        // Giờ họ có đủ ở cả hai lúc.
        assert_eq!(through(&app, extra, "plain", || ()).await, "");
    })
    .await
    .unwrap();
}

/// Câu trả lời khi bị từ chối: quy cho lần duyệt chỉ khi đúng là vì nó, còn lại giữ câu của handler. Xin lại cùng key luôn được
/// (`through` tự kiểm).
#[tokio::test]
async fn tu_choi_noi_dung_ai_thieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let full = || robot(who(9, unit(71), &ALL));
        let few = |names: &[&str]| robot(who(9, unit(71), names));
        let narrow = "kernel.approval_too_narrow";
        // (agent lúc xin, agent lúc gửi lại, việc, người duyệt) → mã lỗi.
        for (asked, now, what, approver, expected) in [
            (full(), full(), "extra", "plain", narrow),
            (full(), full(), "extra", "chief", ""),
            // Quyền agent có thêm sau lúc xin: người duyệt đủ mọi quyền cũng không đổi được, phải xin lại.
            (few(&[W]), full(), "extra", "chief", narrow),
            // Một trong nhiều permission.
            (full(), full(), "any", "plain", narrow),
            // Lời từ chối không nêu permission nhưng nói rõ là vì ít quyền hơn.
            (full(), full(), "beyond", "plain", narrow),
            (few(&[W]), few(&[W]), "beyond", "chief", "probe.beyond_you"),
            // Chính agent thiếu.
            (few(&[W]), few(&[W]), "extra", "plain", "permission_denied"),
            (full(), few(&[W, "probe.other"]), "extra", "plain", "permission_denied"),
            // Cả hai cùng thiếu: người duyệt thiếu thêm thứ khác cũng không đổi được là chính agent không làm được.
            (
                few(&[W, "probe.other"]),
                few(&[W, "probe.other"]),
                "beyond",
                "plain",
                "probe.beyond_you",
            ),
            (
                few(&[W, "probe.other"]),
                few(&[W, "probe.other"]),
                "extra",
                "plain",
                "permission_denied",
            ),
            // Không vì quyền của ai.
            (full(), full(), "closed", "plain", "probe.closed_today"),
            (full(), full(), "busy", "plain", "tenant_read_only"),
        ] {
            app.users().set("robot", asked);
            let path = format!("/api/v1/probe/act/{what}");
            let command = (Method::POST, path.as_str());
            let code = through(&app, command, approver, || app.users().set("robot", now)).await;
            assert_eq!(code, expected, "{what} do {approver} duyệt");
        }
    })
    .await
    .unwrap();
}

/// Hai người cùng giữ một quyền theo đơn vị ở những nhánh khác nhau: đơn vị agent không tới thì là agent thiếu, đơn vị chỉ người
/// duyệt không tới thì là vì lần duyệt.
#[tokio::test]
async fn ngoai_pham_vi_noi_dung_ai_thieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = root_of(DEFAULT_TENANT);
        let at = |user: u128, units: &[OrgId]| {
            let write = (W.to_owned(), Grant::new(unit(71), Scope::Subtree));
            let far = units.iter().map(|org| (F.to_owned(), Grant::new(*org, Scope::Subtree)));
            Principal::with_grants(Uuid::from_u128(user), std::iter::once(write).chain(far))
        };
        let narrow = "kernel.approval_too_narrow";
        for (agent, approver, what, expected) in [
            (vec![unit(71), unit(72)], vec![unit(71)], "at-72", narrow),
            (vec![unit(71), unit(72)], vec![unit(71)], "at-73", "org_out_of_scope"),
            (vec![unit(71), unit(72)], vec![unit(72)], "at-72", ""),
            (vec![unit(71), unit(72)], vec![unit(71)], "root", "org_out_of_scope"),
            (vec![root], vec![unit(71)], "root", narrow),
            (vec![unit(71)], vec![unit(72)], "list", narrow),
            (vec![], vec![unit(72)], "list", "permission_denied"),
            (vec![unit(71)], vec![unit(72)], "unit", narrow),
            (vec![], vec![unit(72)], "unit", "permission_denied"),
            (vec![unit(71)], vec![root], "unit", ""),
        ] {
            app.users().set("robot", robot(at(9, &agent)));
            app.users().set("plain", at(3, &approver));
            let path = format!("/api/v1/probe/act/{what}");
            let code = through(&app, (Method::POST, &path), "plain", || ()).await;
            assert_eq!(code, expected, "{what}: agent {agent:?}, người duyệt {approver:?}");
        }
    })
    .await
    .unwrap();
}

/// Lệnh không khai permission, chủ agent tự duyệt: lệnh chỉ được phần họ có cả LÚC DUYỆT, như lệnh có khai permission.
#[tokio::test]
async fn chu_tu_duyet_van_xet_quyen_luc_duyet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = root_of(DEFAULT_TENANT);
        let narrow = "kernel.approval_too_narrow";
        let owner = |org: OrgId, names: &[&str]| app.users().set("owner", who(9, org, names));
        app.users().set("robot", robot(who(9, root, &ALL)));
        // Việc handler xét quyền riêng: permission, permission ở gốc, đơn vị.
        for (what, names, expected) in [
            ("extra", &[W][..], narrow),
            ("extra", &ALL[..], ""),
            ("root", &ALL[..], narrow),
            ("at-72", &ALL[..], narrow),
            ("nothing", &[][..], ""),
        ] {
            owner(unit(71), names);
            let path = format!("/api/v1/probe/mine/{what}");
            let code = through(&app, (Method::POST, &path), "owner", || ()).await;
            assert_eq!(code, expected, "{what} với {names:?}");
        }
        // Chia sẻ một bản ghi ở nhánh 72.
        let share = json!({"object_kind": "probe.item", "object_id": ITEM, "subject_kind": "user", "subject_id": Uuid::from_u128(3), "relation": "editor"});
        let shares = || (Method::POST, "/api/v1/kernel/shares");
        for names in [&[][..], &ALL[..]] {
            owner(unit(71), names);
            let (alone, _) = send(&app, shares(), "owner", &[], Some(&share)).await;
            assert_eq!(alone, if names.is_empty() { 403 } else { 404 });
            assert_eq!(through_with(&app, shares(), Some(&share), "owner", || ()).await, narrow);
        }
        // Chính agent không tới bản ghi thì nói như với mọi người gọi khác.
        app.users().set("robot", robot(who(9, unit(71), &ALL)));
        assert_eq!(
            through_with(&app, shares(), Some(&share), "owner", || ()).await,
            "kernel.share_object_not_found"
        );
        app.users().set("robot", robot(who(9, root, &ALL)));
        owner(root, &ALL);
        assert_eq!(through_with(&app, shares(), Some(&share), "owner", || ()).await, "");
    })
    .await
    .unwrap();
}

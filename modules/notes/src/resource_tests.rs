//! Tên ghi chú cho module khác (`resource.rs`): đúng những ghi chú người gọi thấy trong danh sách, che như ở danh sách; ghi
//! chú không được biết vắng y như ghi chú không có. Chạy trên SQLite và Postgres.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, State, endpoint};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::MASK;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::resource::NOTE;
use crate::share_tests::{KEY, READ, WRITE, app, call, choose_for_key, create, member, share};

const PERSONAL: &str = "notes.read_personal";
const FULL: [(&str, Scope); 2] = [(READ, Scope::Subtree), (PERSONAL, Scope::Subtree)];

/// ID → tên mà `caller` nhận được, khi hỏi `ids` cùng một lô.
async fn names(app: &TestApp, caller: &Principal, ids: &[&str]) -> BTreeMap<String, String> {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    let (resources, tenant) = (app.modules().resources(), app.default_tenant());
    let found = resources.resolve(&tenant, NOTE, caller, &ids, Language::En).await.unwrap();
    found.into_iter().map(|(id, note)| (id, note.title)).collect()
}

fn some(names: &[(&str, &str)]) -> BTreeMap<String, String> {
    names.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect()
}

#[tokio::test]
async fn chi_neu_ghi_chu_nguoi_goi_xem_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let in_a = create(&app, "north", "plan A", tree.a).await;
        let in_b = create(&app, "south", "plan B", tree.b).await;
        let trashed = create(&app, "north", "gone", tree.a).await;
        call(&app, "DELETE", &format!("/notes/{trashed}"), "north", None).await;
        let missing = Uuid::now_v7().to_string();
        let upper = in_a.to_uppercase();
        // Cả lô: có thật, trong thùng rác, không có, sai dạng, viết khác dạng chuẩn, lặp lại. Không lỗi, chỉ vắng.
        let asked = [&in_a, &in_b, &trashed, &missing, "not-an-id", "", &upper, &in_a];

        let (north, south) = (member(1, tree.a, &FULL), member(2, tree.b, &FULL));
        assert_eq!(names(&app, &north, &asked).await, some(&[(&in_a, "plan A")]));
        assert_eq!(names(&app, &south, &asked).await, some(&[(&in_b, "plan B")]));
        // Độ sâu `own`: chỉ của mình. Không có `notes.read`, kể cả khi ghi được: không thấy gì, không phải lỗi.
        let own = member(1, tree.b, &[(READ, Scope::Own)]);
        assert_eq!(names(&app, &own, &asked).await, some(&[(&in_a, "plan A")]));
        for grants in [&[][..], &[(WRITE, Scope::Tenant)]] {
            assert_eq!(names(&app, &member(4, tree.a, grants), &asked).await, some(&[]));
        }
        // API key gắn đơn vị A của người thấy cả khách: chỉ nhánh A, ghi chú của chính người đó ở B cũng ngoài.
        let root = root_of(DEFAULT_TENANT);
        let boss = member(2, root, &[(READ, Scope::Tenant), (PERSONAL, Scope::Tenant)]);
        let both = some(&[(&in_a, "plan A"), (&in_b, "plan B")]);
        assert_eq!(names(&app, &boss, &asked).await, both);
        let key = boss.via_api_key(Uuid::now_v7()).with_fence(tree.a);
        assert_eq!(names(&app, &key, &asked).await, some(&[(&in_a, "plan A")]));

        // Key chỉ vài bản ghi: chưa chọn thì không thấy gì, chọn ghi chú nào thấy ghi chú đó.
        let chosen = member(1, tree.a, &FULL)
            .via_api_key(KEY)
            .with_record_fence([READ.to_owned(), WRITE.to_owned()]);
        assert_eq!(names(&app, &chosen, &asked).await, some(&[]));
        choose_for_key(&app, &tree, &in_a, "viewer").await;
        assert_eq!(names(&app, &chosen, &asked).await, some(&[(&in_a, "plan A")]));
    })
    .await
    .unwrap();
}

/// Chia sẻ mở đúng ghi chú được chia; thu hồi thì mất ngay, dù bản sao đọc còn cũ. Không vượt qua đơn vị mà key gắn vào.
#[tokio::test]
async fn chia_se_mo_va_thu_hoi_dong_ngay() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "plan A", tree.a).await;
        let other = create(&app, "north", "other", tree.a).await;
        let (_, shared) = share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        let south = member(2, tree.b, &[(READ, Scope::Subtree)]);
        let asked = [note.as_str(), other.as_str()];
        // Người được chia thấy tên đủ dù thiếu `notes.read_personal`.
        assert_eq!(names(&app, &south, &asked).await, some(&[(&note, "plan A")]));
        let key = south.clone().via_api_key(Uuid::now_v7()).with_fence(tree.b);
        assert_eq!(names(&app, &key, &asked).await, some(&[]));

        test.freeze_reads(app.database()).await.unwrap();
        let revoke = format!("/kernel/shares/{}", shared["data"]["id"].as_str().unwrap());
        let (status, _) = call(&app, "DELETE", &revoke, "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(names(&app, &south, &asked).await, some(&[]));
    })
    .await
    .unwrap();
}

/// Ghi chú người khác, tới qua phạm vi, thiếu `notes.read_personal`: biết là có, tên che như ở danh sách. Số câu không tăng
/// theo số ghi chú.
#[tokio::test]
async fn che_ten_nhu_danh_sach_va_so_cau_co_dinh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let mine = create(&app, "elevated", "mine", tree.a).await;
        let theirs = create(&app, "north", "theirs", tree.a).await;
        let lent = create(&app, "north", "lent", tree.a).await;
        let reader = Uuid::from_u128(6);
        share(&app, "north", &lent, "user", reader, "viewer").await;
        let asked = [mine.as_str(), theirs.as_str(), lent.as_str()];
        let expected = some(&[(&mine, "mine"), (&theirs, MASK), (&lent, "lent")]);
        let plain = member(6, tree.a, &[(READ, Scope::Subtree)]);
        assert_eq!(names(&app, &plain, &asked).await, expected);

        // Khách đòi xác nhận lại để xem bản đủ mà phiên đã cũ: như thiếu quyền đó, không phải lỗi. Đòi cho chính `notes.read`:
        // không nêu gì.
        let stale = |marked: &str| {
            let step_up = StepUp::new(None, Duration::from_mins(15));
            member(6, tree.a, &FULL).with_step_up(step_up.with_marked([marked.to_owned()]))
        };
        assert_eq!(names(&app, &stale(PERSONAL), &asked).await, expected);
        assert_eq!(names(&app, &stale(READ), &asked).await, some(&[]));

        // Thấy đủ: một câu cho cả lô. Phải che: thêm vài câu hỏi quyền, không thêm theo số ghi chú.
        let (_, one) = app.statements(names(&app, &member(1, tree.a, &FULL), &asked)).await;
        assert_eq!(one.len(), 1, "{one:#?}");
        let (_, few) = app.statements(names(&app, &plain, &asked[..2])).await;
        let mut more: Vec<String> = Vec::new();
        for at in 0..8 {
            more.push(create(&app, "north", &format!("more {at}"), tree.a).await);
        }
        let asked: Vec<&str> = more.iter().map(String::as_str).collect();
        let (found, many) = app.statements(names(&app, &plain, &asked)).await;
        assert!(found.len() == 8 && found.values().all(|name| name == MASK), "{found:?}");
        assert_eq!(many.len(), few.len(), "{many:#?}");
    })
    .await
    .unwrap();
}

/// Phiên xem hộ (`viewed_by`): thấy đúng những gì người được xem thấy, che như họ thấy; ghi chú của chính người xem không thêm vào.
#[tokio::test]
async fn phien_xem_ho_thay_dung_nhu_nguoi_duoc_xem() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let theirs = create(&app, "north", "theirs", tree.a).await;
        let mine = create(&app, "elevated", "mine", tree.a).await;
        let viewers = create(&app, "south", "of the viewer", tree.b).await;
        let asked = [theirs.as_str(), mine.as_str(), viewers.as_str()];
        let viewed = member(6, tree.a, &[(READ, Scope::Subtree)]);
        let expected = some(&[(&theirs, MASK), (&mine, "mine")]);
        assert_eq!(names(&app, &viewed, &asked).await, expected);
        let viewing = viewed.viewed_by(Uuid::from_u128(2)).in_view_session(Uuid::now_v7());
        assert_eq!(names(&app, &viewing, &asked).await, expected);
    })
    .await
    .unwrap();
}

// `#[cfg(test)]`: chuỗi của module thử không cần bản dịch (`xtask check` bỏ qua mục test).
#[cfg(test)]
const PROBE_RUN: Permission = Permission::new("probe.run", "Run the probe.");

/// Người gọi của lần chạy gần nhất.
type Caught = Arc<Mutex<Option<Principal>>>;

/// Module thử: lệnh của agent phải chờ duyệt, lúc chạy giữ lại người gọi mà kernel dựng cho lệnh đã duyệt.
struct Probe(Caught);

/// Run the probe.
#[endpoint(delete, path = "/run", permission = "probe.run", approval = "agent",
    responses((status = 204, description = "Ran.")))]
async fn run_probe(State(caught): State<Caught>, _: TenantContext, caller: Principal) -> NoContent {
    *caught.lock().unwrap() = Some(caller);
    NoContent
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_RUN])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![run_probe].with_state(self.0.clone()))
    }
}

/// Lệnh của agent mà một người đã duyệt: chỉ nêu ghi chú CẢ HAI xem được, dù qua đơn vị hay qua chia sẻ.
#[tokio::test]
async fn lenh_da_duyet_chi_neu_ghi_chu_ca_hai_xem_duoc() {
    TestDatabase::run(async |test| {
        let units = [81, 82, 83, 84].map(|id| OrgId::from_uuid(Uuid::from_u128(id)));
        let [of_agent, of_both, of_approver, elsewhere] = units;
        let root = root_of(DEFAULT_TENANT);
        let at = |user: u128, units: &[OrgId], scope: Scope| {
            let reads = units.iter().flat_map(|unit| {
                [READ, WRITE, PERSONAL].map(|name| (name.to_owned(), Grant::new(*unit, scope)))
            });
            let run = ("probe.run".to_owned(), Grant::new(root, Scope::Tenant));
            Principal::with_grants(Uuid::from_u128(user), reads.chain([run]))
        };
        let agent = at(21, &[of_agent, of_both], Scope::Subtree)
            .via_api_key(Uuid::from_u128(22))
            .with_actor_kind(ActorKind::Agent);
        let caught = Caught::default();
        let app = TestApp::builder(test)
            .principal("owner", at(20, &[root], Scope::Tenant))
            .principal("agent", agent.clone())
            .principal("approver", at(23, &[of_both, of_approver], Scope::Subtree))
            .module(crate::module())
            .module(Probe(caught.clone()))
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        for unit in units {
            OrgTree::insert(&write, DEFAULT_TENANT, unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();

        let mut ids = Vec::new();
        for (title, unit, shared_with) in [
            ("unit of the agent", of_agent, &[][..]),
            ("unit of both", of_both, &[]),
            ("unit of the approver", of_approver, &[]),
            ("shared with the agent", elsewhere, &[21]),
            ("shared with the approver", elsewhere, &[23]),
            ("shared with both", elsewhere, &[21, 23]),
        ] {
            let id = create(&app, "owner", title, unit).await;
            for user in shared_with {
                let user = Uuid::from_u128(*user);
                let (status, body) = share(&app, "owner", &id, "user", user, "viewer").await;
                assert_eq!(status, StatusCode::CREATED, "{body}");
            }
            ids.push(id);
        }
        let asked: Vec<&str> = ids.iter().map(String::as_str).collect();

        let run = async |approval: Option<&str>| {
            let request = app.delete("/api/v1/probe/run").token("agent");
            let request = match approval {
                Some(approval) => request.header("autoxide-approval", approval),
                None => request,
            };
            request.send().await.unwrap()
        };
        let waiting = run(None).await;
        assert_eq!(waiting.status_code(), StatusCode::ACCEPTED, "{}", waiting.text());
        let approval = waiting.json()["data"]["id"].as_str().unwrap().to_owned();
        let approve = format!("/kernel/approvals/{approval}/approve");
        let (status, decided) = call(&app, "POST", &approve, "approver", None).await;
        assert_eq!(status, StatusCode::OK, "{decided}");
        let ran = run(Some(&approval)).await;
        assert_eq!(ran.status_code(), StatusCode::NO_CONTENT, "{}", ran.text());
        let both = caught.lock().unwrap().take().unwrap();

        let expected = some(&[(asked[1], "unit of both"), (asked[5], "shared with both")]);
        assert_eq!(names(&app, &both, &asked).await, expected);
        // Một mình agent thì thấy cả phần của riêng nó: phép thử trên không rỗng vì lý do khác.
        assert_eq!(names(&app, &agent, &asked).await.len(), 4);
    })
    .await
    .unwrap();
}

// Chia sẻ cho một ĐƠN VỊ tới "ai là thành viên đúng đơn vị đó". Việc chạy sau (bản chụp kiểm lại), file đã làm và phần chung của
// lệnh đã duyệt chỉ nhận nó khi CẢ HAI bên là thành viên: grant hẹp hơn còn lại sau khi giao hai bên không tự sinh ra tư
// cách đó. Cây như ở `tree.rs`: gốc R; A dưới R; A1 dưới A; B dưới R. Bản ghi nằm ở gốc nên chỉ quyền cả khách mới tới bằng
// phạm vi.

use super::super::share::RecordAccess;
use super::super::*;
use super::tree::{NOTE_SHARES, READ, Tree, WRITE, holding, share, tree, user};
use crate::module::Later;
use crate::tenancy::{TenantContext, TenantHint};
use crate::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;

const SCOPE: Option<RecordAccess> = Some(RecordAccess::Scope);
const SHARE: Option<RecordAccess> = Some(RecordAccess::Share);
const KEY: Uuid = Uuid::from_u128(77);

fn root() -> OrgId {
    root_of(DEFAULT_TENANT)
}

fn reading(places: &[(OrgId, Scope)]) -> Principal {
    let grants: Vec<_> = places.iter().map(|(org, scope)| (READ, *org, *scope)).collect();
    holding(&grants)
}

fn branch(org: OrgId) -> Principal {
    reading(&[(org, Scope::Subtree)])
}

fn admin() -> Principal {
    Principal::with_all_permissions(user())
}

// Bộ xác thực chỉ biết một người, với quyền lúc này.
struct Now(Principal);

#[async_trait::async_trait]
impl Authenticator for Now {
    async fn authenticate(&self, _: Option<&str>, _: &TenantHint) -> Result<Principal, Error> {
        Ok(self.0.clone())
    }

    async fn principal_of(&self, _: &TenantContext, _: Uuid) -> Result<Option<Principal>, Error> {
        Ok(Some(self.0.clone()))
    }

    async fn credential_active(&self, _: &TenantContext, _: Uuid) -> Result<bool, Error> {
        Ok(true)
    }
}

fn now_is(now: &Principal) -> Recheck {
    let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
    Recheck::new(Later::ready(Some(Arc::new(Now(now.clone())))), catalog)
}

async fn rechecked(tree: &Tree, snapshot: &PrincipalSnapshot, now: &Principal) -> Principal {
    snapshot.recheck(&tree.tenant, &now_is(now), Rights::Standing, &[]).await.unwrap()
}

// Ghi chú ở gốc, chia cho đơn vị `org`.
async fn shared_with(tree: &Tree, org: OrgId) -> Uuid {
    let note = Uuid::now_v7();
    share(tree, &NOTE_SHARES, note, ShareSubject::Org(org), "viewer", None).await;
    note
}

async fn reads(tree: &Tree, who: &Principal, note: Uuid) -> Option<RecordAccess> {
    let read = tree.tenant.db().read();
    let at = OrgTarget::unowned(root());
    who.access_on(&read, &READ, &NOTE_SHARES, note, at).await.unwrap()
}

// Mỗi hàng: lúc xếp việc, lúc này → việc đó còn đọc được bản ghi chia cho A1 không, và người đó còn với tới mọi thứ lúc trước
// không (không thì file cũ không được giao).
#[tokio::test]
async fn roi_don_vi_thi_viec_dang_cho_khong_con_nhan_chia_se() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let (a, a1, b) = (tree.a, tree.a1, tree.b);
        let note = shared_with(&tree, a1).await;
        let unit = Scope::Unit;
        for (label, then, now, expected, keeps) in [
            ("không đổi gì", branch(a1), branch(a1), SHARE, true),
            (
                "thêm một đơn vị",
                branch(a1),
                reading(&[(a1, Scope::Subtree), (b, unit)]),
                SHARE,
                true,
            ),
            ("lên đơn vị cha", branch(a1), branch(a), None, false),
            // Cố ý: có quyền cả khách nhưng không còn là thành viên A1 thì mất chia sẻ của A1 (xuất lại file, xếp lại việc).
            ("lên cả khách", branch(a1), reading(&[(root(), Scope::Tenant)]), None, false),
            ("sang nhánh khác", branch(a1), branch(b), None, false),
            ("mới xuống đơn vị con", branch(a), branch(a1), None, false),
            (
                "mất một trong hai",
                reading(&[(a1, unit), (b, unit)]),
                reading(&[(b, unit)]),
                None,
                false,
            ),
            (
                "còn một trong hai",
                reading(&[(a1, unit), (b, unit)]),
                reading(&[(a1, unit)]),
                SHARE,
                false,
            ),
            // Người có mọi quyền tới mọi bản ghi bằng phạm vi: không mất gì khi lên, và khi xuống thì còn đúng chia sẻ của họ.
            ("thành quản trị", branch(a1), admin(), SHARE, true),
            ("quản trị xuống A1", admin(), branch(a1), SHARE, false),
            ("quản trị xuống A", admin(), branch(a), None, false),
            ("vẫn là quản trị", admin(), admin(), SCOPE, true),
        ] {
            let work = rechecked(&tree, &then.snapshot(), &now).await;
            assert_eq!(reads(&tree, &work, note).await, expected, "{label}");
            // Kiểm lại giữa các lô, từ bản chụp gốc hay từ kết quả lần trước: như nhau.
            let again = rechecked(&tree, &work.snapshot(), &now).await;
            assert_eq!(reads(&tree, &again, note).await, expected, "{label}, lần hai");
            let kept = now_is(&now).keeps_reach(&tree.tenant, &then, &now).await.unwrap();
            assert_eq!(kept, keeps, "{label}");
        }
    })
    .await
    .unwrap();
}

// Kiểm lại nhiều lần không mở lại thứ đã mất; quay về đơn vị thì bản chụp gốc nhận lại chia sẻ.
#[tokio::test]
async fn kiem_lai_nhieu_lan_khong_noi_lai() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let note = shared_with(&tree, tree.a1).await;
        let (here, moved) = (branch(tree.a1), branch(tree.a));
        let original = here.snapshot();
        let narrowed = rechecked(&tree, &original, &moved).await.snapshot();
        for now in [&here, &admin()] {
            let work = rechecked(&tree, &narrowed, now).await;
            assert_eq!(reads(&tree, &work, note).await, None);
            assert_eq!(reads(&tree, &rechecked(&tree, &original, now).await, note).await, SHARE);
        }
        // Qua một lần làm quản trị rồi xuống A: không giữ tư cách thành viên A1.
        let promoted = rechecked(&tree, &original, &admin()).await.snapshot();
        assert_eq!(reads(&tree, &rechecked(&tree, &promoted, &moved).await, note).await, None);
    })
    .await
    .unwrap();
}

// Bản chụp lưu trước khi có tập đơn vị riêng: đọc được, và tư cách thành viên tính lại theo quyền lúc này.
#[tokio::test]
async fn ban_chup_cu_tinh_lai_tu_cach_thanh_vien() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let note = shared_with(&tree, tree.a1).await;
        let old = |who: &Principal| -> PrincipalSnapshot {
            let mut json = serde_json::to_value(who.snapshot()).unwrap();
            json["sharing"].as_object_mut().unwrap().remove("units");
            serde_json::from_value(json).unwrap()
        };
        let stored = old(&branch(tree.a1));
        for (now, expected) in [(branch(tree.a1), SHARE), (branch(tree.a), None)] {
            assert_eq!(reads(&tree, &rechecked(&tree, &stored, &now).await, note).await, expected);
        }
        // Bản chụp của một phần chung cũ: nút A1 chỉ có trong grant, người đó đang ở A.
        let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let theirs = branch(tree.a1);
        let common = branch(tree.a).bounded_by(&tree.tenant, &theirs, &catalog).await.unwrap();
        let stored = old(&common);
        let work = rechecked(&tree, &stored, &branch(tree.a)).await;
        assert_eq!(reads(&tree, &work, note).await, None);
    })
    .await
    .unwrap();
}

// Key theo chủ: gắn nhánh hay chỉ bản ghi đã chọn đều không giữ chia sẻ của đơn vị chủ key đã rời.
#[tokio::test]
async fn key_khong_giu_chia_se_cua_don_vi_chu_da_roi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let note = Uuid::now_v7();
        share(&tree, &NOTE_SHARES, note, ShareSubject::Org(tree.a1), "viewer", None).await;
        share(&tree, &NOTE_SHARES, note, ShareSubject::ApiKey(KEY), "viewer", None).await;
        let owner = || reading(&[(tree.a1, Scope::Unit), (tree.b, Scope::Own)]);
        let moved = reading(&[(tree.a, Scope::Subtree), (tree.b, Scope::Own)]);
        let whole = Principal::with_all_permissions(user());
        let selected = owner().via_api_key(KEY).with_record_fence([READ.name().to_owned()]);
        // Ghi chú ở B có chủ là người khác: `own` ở B không tới, chỉ chia sẻ cho A1 mới tới.
        let at = OrgTarget::owned(tree.b, Some(Uuid::from_u128(2)));
        let read = tree.tenant.db().read();
        for key in [owner().via_api_key(KEY).with_fence(tree.b), selected] {
            for (now, expected) in [(owner(), SHARE), (moved.clone(), None), (whole.clone(), SHARE)]
            {
                let work = rechecked(&tree, &key.snapshot(), &now).await;
                let got = work.access_on(&read, &READ, &NOTE_SHARES, note, at).await.unwrap();
                assert_eq!(got, expected, "{now:?}");
            }
        }
    })
    .await
    .unwrap();
}

// Luồng đồng bộ và danh sách hỏi cùng tập người nhận.
#[tokio::test]
async fn dong_bo_va_danh_sach_theo_cung_tap_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let past = Timestamp::now() - Duration::from_hours(1);
        let gone = Uuid::now_v7();
        let to = ShareSubject::Org(tree.a1);
        share(&tree, &NOTE_SHARES, gone, to, "viewer", Some(past)).await;
        let tenant = tree.tenant.id();
        let ended = async |who: &Principal| {
            let span = ((past - Duration::from_hours(1), Uuid::nil()), Timestamp::now());
            let connection = tree.tenant.database().fresh_connection();
            let found = who.shares_ended(connection, (tenant, &READ, &NOTE_SHARES), span, 10).await;
            found.unwrap().into_iter().map(|(record, _)| record).collect::<Vec<_>>()
        };
        let then = branch(tree.a1);
        let stays = rechecked(&tree, &then.snapshot(), &then).await;
        let left = rechecked(&tree, &then.snapshot(), &branch(tree.a)).await;
        assert_eq!(ended(&then).await, [gone]);
        assert_eq!(ended(&stays).await, [gone]);
        assert!(ended(&left).await.is_empty());
        assert!(stays.share_subjects().contains(&to));
        assert!(!left.share_subjects().contains(&to));
    })
    .await
    .unwrap();
}

// Giới hạn "không tự chia cho chính mình quá hạn quyền tạm" không lỏng đi: đơn vị của một trong hai bên vẫn là "chính mình".
#[tokio::test]
async fn don_vi_cua_mot_ben_van_la_chinh_minh_khi_chia_se() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let until = Timestamp::now() + Duration::from_hours(1);
        let temporary = branch(tree.a).with_temporary_access(Some(until), false, [], []);
        let work = rechecked(&tree, &temporary.snapshot(), &branch(tree.a1)).await;
        assert!(work.is_own_subject(&ShareSubject::Org(tree.a1)));
        assert_eq!(work.self_share(), SelfShare::Until(until));
    })
    .await
    .unwrap();
}

// Lệnh đã duyệt: agent thuộc A, người duyệt thuộc A1. Phần chung mang sang job không nhận chia sẻ của đơn vị người duyệt.
#[tokio::test]
async fn phan_chung_cua_lenh_da_duyet_khong_muon_don_vi_cua_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let note = shared_with(&tree, tree.a1).await;
        let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let agent = branch(tree.a).via_api_key(KEY).with_actor_kind(ActorKind::Agent);
        let approver = Principal::with_grants(
            Uuid::from_u128(2),
            [(READ.name().to_owned(), Grant::new(tree.a1, Scope::Subtree))],
        );
        let mut both = agent.clone().bounded_by(&tree.tenant, &approver, &catalog).await.unwrap();
        both.narrow_sharing_to(&approver);
        assert_eq!(reads(&tree, &approver, note).await, SHARE);
        assert_eq!(reads(&tree, &agent, note).await, None);
        assert_eq!(reads(&tree, &both, note).await, None);
        assert_eq!(reads(&tree, &both.snapshot().restore(), note).await, None);
    })
    .await
    .unwrap();
}

// Người duyệt có MỌI quyền tới bản ghi bằng phạm vi, không phải nhờ chia sẻ: lệnh đang chạy coi là phạm vi (không phải cả hai đều
// được chia), còn job nó xếp tính theo đơn vị của chủ agent — ở A1 thì nhận chia sẻ của A1, rời A1 thì mất.
#[tokio::test]
async fn nguoi_duyet_co_moi_quyen_thi_job_theo_don_vi_cua_chu_agent() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let note = shared_with(&tree, tree.a1).await;
        let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let agent = branch(tree.a1).via_api_key(KEY).with_actor_kind(ActorKind::Agent);
        let approver = Principal::with_all_permissions(Uuid::from_u128(2));
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: approver.user_id(),
            requested_at: Timestamp::now(),
        };
        let mut both = agent.clone().bounded_by(&tree.tenant, &approver, &catalog).await.unwrap();
        both.narrow_sharing_to(&approver);
        let run = both.approved_between(approval, agent.clone(), agent.clone(), approver);
        assert_eq!(reads(&tree, &agent, note).await, SHARE);
        assert_eq!(reads(&tree, &run, note).await, SCOPE);
        let job = run.snapshot();
        for (owner, expected) in [(branch(tree.a1), SHARE), (branch(tree.a), None)] {
            assert_eq!(reads(&tree, &rechecked(&tree, &job, &owner).await, note).await, expected);
        }
    })
    .await
    .unwrap();
}

//! Tên ghi chú cho module khác (`resource.rs`): đúng những ghi chú người gọi thấy trong danh sách, che như ở danh sách; ghi
//! chú không được biết vắng y như ghi chú không có. Chạy trên SQLite và Postgres.

use std::collections::BTreeMap;

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::privacy::MASK;
use autoxide_kernel::tenancy::root_of;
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

// Ai thấy, ai quyết một yêu cầu duyệt: luật thuần, không cần database.

use super::*;
use crate::access::{AccessPath, OAuthAccess};
use crate::tenancy::TenantId;

const PERMISSION: &str = "shop.things.delete";

fn person(user: u128) -> Principal {
    Principal::new(Uuid::from_u128(user), [PERMISSION.to_owned()])
}

// Yêu cầu của người 1; `kind`: do module tạo, không phải lệnh của agent.
fn request(permissions: &[&str], kind: Option<&str>) -> ApprovalView {
    ApprovalView {
        id: Uuid::from_u128(100),
        url: String::new(),
        summary: "DELETE /api/v1/shop/things/1".to_owned(),
        details: None,
        kind: kind.map(str::to_owned),
        reference: None,
        requested_by: Uuid::from_u128(1),
        api_key_id: None,
        status: "pending".to_owned(),
        permissions: permissions.iter().map(|name| (*name).to_owned()).collect(),
        decided_by: None,
        decided_at: None,
        reason: None,
        expires_at: Timestamp::now(),
        created_at: Timestamp::now(),
    }
}

// Mỗi người gọi không phải một người đang trong phiên đăng nhập, giữ đủ permission của lệnh.
fn not_in_person(user: u128) -> Vec<(&'static str, Principal)> {
    let oauth = OAuthAccess::new(Uuid::from_u128(7), "client".to_owned(), String::new());
    vec![
        ("API key của người", person(user).via_api_key(Uuid::from_u128(8))),
        ("client OAuth", person(user).with_oauth(oauth)),
        ("agent không credential", person(user).with_actor_kind(ActorKind::Agent)),
        ("hệ thống", person(user).with_actor_kind(ActorKind::System)),
    ]
}

#[test]
fn chi_nguoi_trong_phien_dang_nhap_quyet() {
    let asked = request(&[PERMISSION], None);
    assert!(decides_at_all(&person(2)) && may_decide(&person(2), &asked));
    assert!(decides_at_all(&person(2).with_actor_kind(ActorKind::Support)));
    let rule = person(2).with_access(AccessPath::Automation(Uuid::from_u128(9)));
    for (who, caller) in not_in_person(2).into_iter().chain([("luật tự động", rule)]) {
        assert!(!decides_at_all(&caller), "{who}");
        assert!(!may_decide(&caller, &asked), "{who}");
        assert!(!may_see(&caller, &asked), "{who}");
    }
}

#[test]
fn nguoi_quyet_giu_permission_cua_lenh() {
    let none = Principal::new(Uuid::from_u128(2), ["shop.things.read".to_owned()]);
    assert!(!may_decide(&none, &request(&[PERMISSION], None)));
    // Cổng đầu: giữ một permission là được xét; phủ đủ mọi permission agent giữ là việc của `uncovered`.
    assert!(may_decide(&person(2), &request(&["shop.things.archive", PERMISSION], None)));
    // Lệnh không đòi permission: chỉ chính chủ của agent, dù người khác có toàn quyền.
    let bare = request(&[], None);
    assert!(may_decide(&person(1), &bare));
    assert!(!may_decide(&Principal::with_all_permissions(Uuid::from_u128(2)), &bare));
    // Lệnh của agent: chủ agent duyệt được; yêu cầu do module tạo thì người xin không tự duyệt.
    assert!(may_decide(&person(1), &request(&[PERMISSION], None)));
    let raised = request(&[PERMISSION], Some("demo.two_people"));
    assert!(!may_decide(&person(1), &raised));
    assert!(may_see(&person(1), &raised), "vẫn thấy yêu cầu của mình");
    assert!(may_decide(&person(2), &raised));
}

// Yêu cầu do module tạo chỉ do người của chính khách quyết; lệnh của agent thì người vào bằng đường khác cũng quyết được.
#[test]
fn yeu_cau_cua_module_do_nguoi_cua_khach_quyet() {
    let raised = request(&[PERMISSION], Some("demo.two_people"));
    let command = request(&[PERMISSION], None);
    assert!(decides_from_here(&person(2), &raised));
    let outsiders = [
        person(2).with_access(AccessPath::Delegation(Uuid::from_u128(3))),
        person(2).with_access(AccessPath::Support(Uuid::from_u128(3))),
        person(2).operating(TenantId::from_uuid(Uuid::from_u128(4))),
    ];
    for caller in outsiders {
        assert!(!decides_from_here(&caller, &raised), "{:?}", caller.access());
        assert!(decides_from_here(&caller, &command), "{:?}", caller.access());
        assert!(came_from_elsewhere(&caller));
    }
    assert!(!came_from_elsewhere(&person(2)));
}

// Danh sách lọc trong database theo đúng luật thấy: chỉ người trong phiên được xét yêu cầu của người khác.
#[test]
fn danh_sach_chi_mo_yeu_cau_cua_nguoi_khac_cho_nguoi_trong_phien() {
    let sql = |principal: &Principal| {
        SqlQuery::select()
            .expr(Expr::val(1))
            .from(Alias::new(TABLE))
            .cond_where(visible_to(principal))
            .to_string(sea_orm::sea_query::SqliteQueryBuilder)
    };
    let own = |text: &str| text.contains("requested_by");
    let others = |text: &str| text.contains("LIKE");
    let person_sees = sql(&person(2));
    assert!(own(&person_sees) && others(&person_sees), "{person_sees}");
    for (who, caller) in not_in_person(2) {
        let text = sql(&caller);
        assert!(own(&text) && !others(&text), "{who}: {text}");
    }
    let admin = Principal::with_all_permissions(Uuid::from_u128(2));
    let all = sql(&admin);
    assert!(!own(&all) && !others(&all), "toàn quyền: không lọc theo người: {all}");
    let key = sql(&admin.via_api_key(Uuid::from_u128(8)));
    assert!(own(&key), "key toàn quyền chỉ thấy yêu cầu của chủ nó: {key}");
}

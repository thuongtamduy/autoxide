// Test đơn vị của phần thuần (băm chia nhóm, khai báo); phần chạm database ở `tests/integration/feature_flags.rs`,
// trên cả SQLite và Postgres.

use uuid::Uuid;

use super::{Flag, FlagCatalog, bucket};

#[test]
fn nhom_co_dinh_qua_moi_ban() {
    // Giá trị chốt: đổi cách băm làm người dùng đổi nhóm sau khi nâng cấp — test này phải đỏ.
    let user = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0001);
    let first = bucket("notes.stats", user);
    assert_eq!(first, bucket("notes.stats", user));
    assert!(first < 100);
    let pinned: Vec<u8> = (0..5u128).map(|n| bucket("lab.beta", Uuid::from_u128(n))).collect();
    assert_eq!(pinned, PINNED);
}

// Nhóm của `lab.beta` cho người dùng 0..5 (`Uuid::from_u128`).
const PINNED: [u8; 5] = [60, 6, 23, 38, 22];

#[test]
fn nhom_phan_bo_deu_va_doc_lap_giua_cac_flag() {
    let users: Vec<Uuid> = (0..10_000u128).map(Uuid::from_u128).collect();
    let mut counts = [0u32; 100];
    for user in &users {
        counts[usize::from(bucket("lab.beta", *user))] += 1;
    }
    assert!(counts.iter().all(|count| (50..=150).contains(count)), "{counts:?}");
    // Cùng người, hai flag khác nhau: không cùng nhóm cho mọi người (ai cũng là "người thử đầu tiên" thì sai).
    let same = users
        .iter()
        .filter(|user| bucket("lab.beta", **user) == bucket("lab.gamma", **user))
        .count();
    assert!(same < 300, "{same}");
}

#[test]
fn khai_bao_sai_bi_bao() {
    let (catalog, problems) = FlagCatalog::build(vec![(
        "lab",
        vec![Flag::new("lab.beta", "Beta."), Flag::new("lab.on", "On.").on_by_default()],
    )]);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(catalog.all().count(), 2);
    assert!(catalog.get("lab.on").unwrap().flag.default());
    assert!(catalog.declared(&Flag::new("lab.beta", "Beta.")).is_ok());
    assert!(catalog.declared(&Flag::new("lab.missing", "Missing.")).is_err());

    let (_, problems) = FlagCatalog::build(vec![
        ("lab", vec![Flag::new("other.x", "Not ours."), Flag::new("lab.y", "")]),
        ("shop", vec![Flag::new("shop.z", "Z."), Flag::new("shop.z", "Again.")]),
    ]);
    assert_eq!(problems.len(), 3, "{problems:?}");
}

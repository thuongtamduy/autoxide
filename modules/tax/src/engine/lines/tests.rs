//! Test cố định cho phần chia về dòng: bên cạnh các bất biến mà property
//! test kiểm (tổng dòng, tổng cột, mọi ô ≥ 0), ở đây kiểm đúng LỰA CHỌN đã ghi trong quyết định — cột nào
//! cho, dòng nào nhận — để kết quả chia ổn định giữa các phiên bản (issue #658: các lựa chọn này trước đây
//! đổi được mà không test nào thấy).

use super::*;
use autoxide_kernel::money::Currency;
use uuid::Uuid;

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

fn percent(stage: i32) -> ResolvedRate {
    ResolvedRate {
        id: Uuid::from_u128(u128::from(stage.unsigned_abs())),
        tax_kind: "vat".to_owned(),
        basis: Basis::Percent,
        rate_percent: Decimal::from(10),
        per_unit: None,
        stage,
    }
}

fn per_unit(stage: i32, unit: i64) -> ResolvedRate {
    ResolvedRate {
        id: Uuid::from_u128(u128::from(stage.unsigned_abs())),
        tax_kind: "excise".to_owned(),
        basis: Basis::PerUnit,
        rate_percent: Decimal::ZERO,
        per_unit: Some(vnd(unit)),
        stage,
    }
}

fn quantities(values: &[i64]) -> Vec<Decimal> {
    values.iter().map(|value| Decimal::from(*value)).collect()
}

/// Tổng từng dòng của ma trận `cells[cột][dòng]`, làm số tiền của dòng.
fn row_sums(cells: &[Vec<i64>]) -> Vec<Money> {
    (0..cells[0].len()).map(|row| vnd(cells.iter().map(|column| column[row]).sum())).collect()
}

fn minors(values: &[Money]) -> Vec<i64> {
    values.iter().map(|value| value.minor()).collect()
}

/// Sửa ô âm bằng giá chưa thuế: dòng nhận là dòng có ô `rest` lớn nhất, không phải dòng đầu tiên có ô ≥ 1.
#[test]
fn o_am_lay_tu_gia_chua_thue_dong_nhan_la_dong_co_thue_lon_nhat() {
    let chain = [percent(1)];
    // Cột 0 = giá chưa thuế, cột 1 = thuế (cột `rest`).
    let mut cells = vec![vec![3, 0, 0], vec![-1, 1, 4]];
    let amounts = row_sums(&cells);
    let shares = [2, 1, 4];
    let none = quantities(&[0, 0, 0]);
    let split = Split {
        chain: &chain,
        amounts: &amounts,
        shares: &shares,
        quantities: &none,
        weights: None,
    };
    assert!(split.repair(&mut cells, 1).is_ok());
    assert_eq!(cells, [vec![2, 0, 1], vec![0, 1, 3]]);
}

/// Bằng nhau thì dòng trước nhận.
#[test]
fn o_am_dong_nhan_bang_nhau_thi_dong_truoc() {
    let chain = [percent(1)];
    let mut cells = vec![vec![2, 0, 0], vec![-1, 3, 3]];
    let amounts = row_sums(&cells);
    let shares = [1, 3, 3];
    let none = quantities(&[0, 0, 0]);
    let split = Split {
        chain: &chain,
        amounts: &amounts,
        shares: &shares,
        quantities: &none,
        weights: None,
    };
    assert!(split.repair(&mut cells, 1).is_ok());
    assert_eq!(cells, [vec![1, 1, 0], vec![0, 2, 3]]);
}

/// Cột cho là thuế theo đơn vị: chỉ dòng có số lượng nhận được nó, và trong số đó dòng có ô `rest` lớn
/// nhất nhận — dòng không số lượng (dù ô `rest` lớn hơn) không bao giờ mang thuế theo đơn vị.
#[test]
fn o_am_lay_tu_thue_theo_don_vi_chi_dong_co_so_luong_nhan() {
    let chain = [per_unit(1, 1), percent(2)];
    // Cột 0 = giá chưa thuế, 1 = thuế theo đơn vị, 2 = thuế phần trăm (cột `rest`).
    let mut cells = vec![vec![0, 0, 0, 0], vec![2, 0, 0, 0], vec![-1, 5, 1, 4]];
    let amounts = row_sums(&cells);
    let shares = [1, 5, 1, 4];
    let counts = quantities(&[2, 0, 1, 3]);
    // Dựng bằng `Split::new` như đường thật: chuỗi có thuế theo đơn vị nên có trọng số theo cột, `repair`
    // chạy nhánh thuế theo đơn vị (chỉ dòng có số lượng mang được cột đó).
    let split = Split::new(PriceMode::Exclusive, &chain, &amounts, &shares, &counts).unwrap();
    assert!(split.repair(&mut cells, 2).is_ok());
    assert_eq!(cells, [vec![0, 0, 0, 0], vec![1, 0, 0, 1], vec![0, 5, 1, 3]]);
}

/// Không có cách chia hợp lệ (thuế theo đơn vị chỉ dòng 0 mang được, mà dòng 0 không đủ tiền): báo
/// đúng dòng, không "sửa" bằng cách lấy từ một ô đang 0 (để lại ô âm).
#[test]
fn khong_co_cach_chia_thi_bao_dong_khong_tao_o_am() {
    let chain = [per_unit(1, 1), percent(2), percent(3)];
    let mut cells = vec![vec![0, 0], vec![1, 0], vec![0, 0], vec![-1, 3]];
    let amounts = row_sums(&cells);
    let shares = [0, 3];
    let counts = quantities(&[1, 0]);
    // Dựng bằng `Split::new` như đường thật: chuỗi có thuế theo đơn vị nên có trọng số theo cột, `repair`
    // chạy nhánh thuế theo đơn vị (chỉ dòng có số lượng mang được cột đó).
    let split = Split::new(PriceMode::Exclusive, &chain, &amounts, &shares, &counts).unwrap();
    assert!(matches!(split.repair(&mut cells, 3), Err(Stuck::Line(0))));
}

/// Giá đã gồm thuế mà giá chưa thuế chính xác của mọi dòng là 0 (toàn bộ là thuế theo đơn vị), nhưng tổng
/// nhóm làm tròn ra 1 đồng: cột giá chưa thuế lùi về chia theo số tiền dòng thay vì báo lỗi.
#[test]
fn cot_trong_so_bang_0_lui_ve_so_tien_dong() {
    let chain = [per_unit(1, 1000)];
    let amounts = [vnd(1000), vnd(3000)];
    let shares = [1000, 3000];
    let counts = quantities(&[1, 3]);
    let split = Split::new(PriceMode::Inclusive, &chain, &amounts, &shares, &counts).unwrap();
    assert_eq!(minors(&split.allocate(0, vnd(1)).unwrap()), [0, 1]);
    assert_eq!(minors(&split.allocate(1, vnd(4000)).unwrap()), [1000, 3000]);
}

/// Thuế theo đơn vị đi theo số lượng, không theo số tiền dòng (I2): dòng không số lượng không mang nó, kể cả
/// khi không dòng nào có số lượng — khi đó là lỗi, không rải theo số tiền.
#[test]
fn thue_theo_don_vi_chi_chia_cho_dong_co_so_luong() {
    let chain = [per_unit(1, 1000)];
    let amounts = [vnd(300), vnd(100)];
    let shares = [300, 100];
    let counts = quantities(&[0, 2]);
    let split = Split::new(PriceMode::Exclusive, &chain, &amounts, &shares, &counts).unwrap();
    assert_eq!(minors(&split.allocate(1, vnd(2000)).unwrap()), [0, 2000]);

    let nobody = quantities(&[0, 0]);
    let split = Split::new(PriceMode::Exclusive, &chain, &amounts, &shares, &nobody).unwrap();
    assert!(split.allocate(1, vnd(5)).is_err());
}

/// Ô âm −2: cùng một dòng nhận hai lần liên tiếp khi nó vẫn có ô `rest` lớn nhất (dòng vừa nhận được đưa lại vào
/// heap với giá trị mới), không chuyển sang dòng khác.
#[test]
fn o_am_hai_don_vi_cung_dong_nhan_hai_lan() {
    let chain = [percent(1)];
    let mut cells = vec![vec![4, 0, 0], vec![-2, 5, 1]];
    let amounts = row_sums(&cells);
    let shares = [2, 5, 1];
    let none = quantities(&[0, 0, 0]);
    let split = Split {
        chain: &chain,
        amounts: &amounts,
        shares: &shares,
        quantities: &none,
        weights: None,
    };
    assert!(split.repair(&mut cells, 1).is_ok());
    assert_eq!(cells, [vec![2, 2, 0], vec![0, 3, 1]]);
}

/// Như trên với cột cho là thuế theo đơn vị: dòng nhận (có số lượng) được đưa lại vào heap của các dòng mang được
/// thuế theo đơn vị.
#[test]
fn o_am_hai_don_vi_thue_theo_don_vi_cung_dong_nhan_hai_lan() {
    let chain = [per_unit(1, 1), percent(2)];
    let mut cells = vec![vec![0, 0, 0], vec![2, 0, 0], vec![-2, 6, 5]];
    let amounts = row_sums(&cells);
    let shares = [1, 6, 5];
    let counts = quantities(&[1, 0, 2]);
    let split = Split::new(PriceMode::Exclusive, &chain, &amounts, &shares, &counts).unwrap();
    assert!(split.repair(&mut cells, 2).is_ok());
    assert_eq!(cells, [vec![0, 0, 0], vec![0, 0, 2], vec![0, 6, 3]]);
}

/// Chia theo trọng số: phần lẻ lớn nhất nhận thêm, hết phần dư thì dừng; trọng số 0 nhận 0; tổng 0 ra toàn 0;
/// không có trọng số dương hay tổng âm là lỗi nội bộ.
#[test]
fn chia_theo_trong_so() {
    let weights =
        |values: &[i64]| values.iter().map(|value| Decimal::new(*value, 0)).collect::<Vec<_>>();
    assert_eq!(minors(&by_weights(vnd(10), &weights(&[1, 1, 1])).unwrap()), [4, 3, 3]);
    assert_eq!(minors(&by_weights(vnd(11), &weights(&[1, 1, 1])).unwrap()), [4, 4, 3]);
    assert_eq!(minors(&by_weights(vnd(7), &weights(&[1, 0, 2])).unwrap()), [2, 0, 5]);
    assert_eq!(minors(&by_weights(vnd(0), &weights(&[0, 0])).unwrap()), [0, 0]);
    for (total, values) in [(vnd(10), [0, 0]), (vnd(-4), [1, 1])] {
        let error = by_weights(total, &weights(&values)).unwrap_err();
        assert_eq!(error.code(), "internal_error", "{total:?} {values:?}");
    }
}

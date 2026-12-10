//! `Col::is_in` với danh sách rất dài (đóng kỳ sổ cái của một khách có hàng chục nghìn tài khoản): vượt trần số
//! tham số mỗi câu của cả SQLite (32 766) lẫn Postgres (65 535) mà vẫn đúng — đọc, phủ định, lồng trong `any`,
//! `update`, `delete`, câu con — và vẫn lọc theo khách.

use super::*;

/// Hơn trần của cả hai database.
const LONG: u128 = 70_000;

fn line(tenant: &TenantContext, n: u128, account: Uuid) -> Line {
    Line {
        id: id(n),
        tenant_id: TenantKey::new(tenant.id()),
        account_id: account,
        side: "debit".into(),
        amount_minor: 1,
        effective_date: day("2026-01-01"),
    }
}

/// Danh sách `LONG` UUID, chứa `wanted` ở giữa và ở cuối.
fn accounts(wanted: &[Uuid]) -> Vec<Uuid> {
    let mut list: Vec<Uuid> = (0..LONG).map(|n| id(0x9_0000_0000 + n)).collect();
    for (index, account) in wanted.iter().enumerate() {
        list.insert(1_000 + index * 20_000, *account);
    }
    list
}

#[tokio::test]
async fn is_in_danh_sach_dai_vuot_tran_tham_so_tren_ca_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let (x, y, z) = (id(0x7001), id(0x7002), id(0x7003));
        let tx = a.db().begin_write().await.unwrap();
        tx.insert_many([line(&a, 1, x), line(&a, 2, y), line(&a, 3, z)]).exec().await.unwrap();
        tx.commit().await.unwrap();
        // Khách B có dòng cùng tài khoản `x`: không bao giờ lọt vào kết quả của A.
        let tx = b.db().begin_write().await.unwrap();
        tx.insert(line(&b, 4, x)).exec().await.unwrap();
        tx.commit().await.unwrap();

        let list = accounts(&[x, y]);
        let read = a.db().read();
        let mut found: Vec<Uuid> = read
            .find::<Line>()
            .filter(Line::ACCOUNT_ID.is_in(list.clone()))
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        found.sort();
        assert_eq!(found, vec![id(1), id(2)]);

        // Phủ định: mọi dòng của A không nằm trong danh sách.
        let outside =
            read.find::<Line>().filter(!Line::ACCOUNT_ID.is_in(list.clone())).all().await.unwrap();
        assert_eq!(outside.iter().map(|row| row.id).collect::<Vec<_>>(), vec![id(3)]);

        // Lồng trong `any` cùng điều kiện thường, rồi phủ định cả nhóm.
        let either =
            Cond::any().with(Line::ACCOUNT_ID.is_in(list.clone())).with(Line::ID.eq(id(3)));
        assert_eq!(read.find::<Line>().filter(either.clone()).count().await.unwrap(), 3);
        assert_eq!(read.find::<Line>().filter(!either).count().await.unwrap(), 0);

        // Câu con mang điều kiện danh sách dài.
        let sub = read.sub(Line::ID).filter(Line::ACCOUNT_ID.is_in(list.clone()));
        assert_eq!(read.find::<Line>().filter(Line::ID.in_sub(sub)).count().await.unwrap(), 2);

        // Ghi: `update` và `delete` lọc bằng danh sách dài, chỉ chạm dòng của A.
        let tx = a.db().begin_write().await.unwrap();
        let changed = tx
            .update::<Line>()
            .set(Line::AMOUNT_MINOR, 9)
            .filter(Line::ACCOUNT_ID.is_in(list.clone()))
            .exec()
            .await
            .unwrap();
        assert_eq!(changed, 2);
        let deleted =
            tx.delete::<Line>().filter(Line::ACCOUNT_ID.is_in(list.clone())).exec().await.unwrap();
        assert_eq!(deleted, 2);
        tx.commit().await.unwrap();
        let left = b.db().read().find::<Line>().all().await.unwrap();
        assert_eq!((left.len(), left[0].amount_minor), (1, 1), "tenant B untouched");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn is_in_danh_sach_dai_so_nguyen_va_chu() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let key = TenantKey::new(a.id());
        let tx = a.db().begin_write().await.unwrap();
        tx.insert_many([
            Counter { id: id(1), tenant_id: key, attempts: 7 },
            Counter { id: id(2), tenant_id: key, attempts: -3 },
            Counter { id: id(3), tenant_id: key, attempts: i32::MAX },
        ])
        .exec()
        .await
        .unwrap();
        for (n, code) in [(4, "Ưu đãi \"đặc biệt\""), (5, "a'b\\c%_"), (6, "khác")] {
            tx.insert(Level { id: id(n), tenant_id: key, code: code.into(), on_hand: 0 })
                .exec()
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        let read = a.db().read();

        // Số nguyên (`INTEGER`, `i32`): âm, lớn nhất, nằm trong danh sách dài.
        let numbers: Vec<i32> = (-35_000..35_000).chain([i32::MAX]).collect();
        let mut found: Vec<i32> = read
            .find::<Counter>()
            .filter(Counter::ATTEMPTS.is_in(numbers))
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.attempts)
            .collect();
        found.sort();
        assert_eq!(found, vec![-3, 7, i32::MAX]);

        // Chữ: Unicode, nháy, gạch chéo ngược, ký tự đại diện của LIKE — so khớp đúng từng ký tự; hoa thường khác
        // nhau là khác.
        let mut codes: Vec<String> = (0..LONG).map(|n| format!("code-{n}")).collect();
        codes.extend(["Ưu đãi \"đặc biệt\"".to_owned(), "a'b\\c%_".to_owned(), "KHÁC".to_owned()]);
        let mut found: Vec<String> = read
            .find::<Level>()
            .filter(Level::CODE.is_in(codes))
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.code)
            .collect();
        found.sort();
        assert_eq!(found, vec!["a'b\\c%_".to_owned(), "Ưu đãi \"đặc biệt\"".to_owned()]);
    })
    .await
    .unwrap();
}

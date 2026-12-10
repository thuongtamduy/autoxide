//! `contains` / `contains_verbatim` trên cột cho phép NULL, cùng dữ liệu mẫu với `db_layer`.

use super::*;

#[tokio::test]
async fn tim_chu_tren_cot_cho_null_giong_nhau_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        // Một dòng `NULL`: không bao giờ khớp.
        let tx = a.db().begin_write().await.unwrap();
        let blank = ProductAttr {
            id: id(0x1F00),
            tenant_id: TenantKey::new(a.id()),
            product_id: id(0x1F01),
            attribute_id: id(0xC0),
            value_text: None,
        };
        tx.insert(blank).exec().await.unwrap();
        tx.commit().await.unwrap();
        let read = a.db().read();
        let ids = |rows: Vec<ProductAttr>| {
            let mut ids: Vec<Uuid> = rows.into_iter().map(|row| row.id).collect();
            ids.sort();
            ids
        };
        // Không phân biệt hoa thường; chỉ dòng của khách A.
        let red = read
            .find::<ProductAttr>()
            .filter(ProductAttr::VALUE_TEXT.contains("RE"))
            .all()
            .await
            .unwrap();
        assert_eq!(ids(red), [id(0x1080), id(0x1082)]);
        // Đúng chữ: hoa thường có nghĩa.
        let exact = read
            .find::<ProductAttr>()
            .filter(ProductAttr::VALUE_TEXT.contains_verbatim("lu"))
            .all()
            .await
            .unwrap();
        assert_eq!(ids(exact), [id(0x1081)]);
        let none = read
            .find::<ProductAttr>()
            .filter(ProductAttr::VALUE_TEXT.contains_verbatim("LU"))
            .all()
            .await
            .unwrap();
        assert!(none.is_empty());
        // Chuỗi rỗng khớp mọi dòng có giá trị, không khớp `NULL`.
        let all = read
            .find::<ProductAttr>()
            .filter(ProductAttr::VALUE_TEXT.contains(""))
            .count()
            .await
            .unwrap();
        assert_eq!(all, 3);
    })
    .await
    .unwrap();
}

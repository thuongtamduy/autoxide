//! Trang theo cột tự nhiên (`page_by`) và theo tầng / theo khoá khác, trên cả hai database.

use super::*;

// Trang theo một cột khác id (`page_by`): thứ tự (cột, id), giá trị trùng không lặp không sót qua các trang, cả hai
// chiều; con trỏ của cột khác hay giá trị sai kiểu là 422 trên `cursor`; dòng của khách khác không lộ.
#[tokio::test]
async fn trang_theo_cot_tu_nhien() {
    use autoxide_kernel::pagination::NaturalOrderPageQuery;
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let stock = [(0x3001, 3), (0x3002, 1), (0x3003, 3), (0x3004, 2), (0x3005, 3)];
        let tx = a.db().begin_write().await.unwrap();
        for (n, on_hand) in stock {
            let row = Level {
                id: id(n),
                tenant_id: TenantKey::new(a.id()),
                code: format!("P-{n:x}"),
                on_hand,
            };
            tx.insert(row).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        let tx = b.db().begin_write().await.unwrap();
        let row = Level {
            id: id(0x3999),
            tenant_id: TenantKey::new(b.id()),
            code: "P-B".into(),
            on_hand: 0,
        };
        tx.insert(row).exec().await.unwrap();
        tx.commit().await.unwrap();

        let read = a.db().read();
        let walk = async |order: &str| {
            let mut seen = Vec::new();
            let mut cursor = None;
            loop {
                let query =
                    NaturalOrderPageQuery::new(Some("2".into()), cursor, Some(order.into()));
                let request = PageRequest::try_from(query).unwrap();
                let page = read
                    .find::<Level>()
                    .page_by(Level::ON_HAND, |row| row.on_hand, Level::ID, &request)
                    .await
                    .unwrap();
                assert!(page.data.len() <= 2);
                seen.extend(page.data.iter().map(|row| row.id));
                match page.pagination.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => return seen,
                }
            }
        };
        let ascending = vec![id(0x3002), id(0x3004), id(0x3001), id(0x3003), id(0x3005)];
        // Con trỏ của trang `desc` dùng với `asc` là 422 `order_mismatch` (cả danh sách sắp theo cột).
        let first_desc = PageRequest::try_from(NaturalOrderPageQuery::new(
            Some("2".into()),
            None,
            Some("desc".into()),
        ))
        .unwrap();
        let issued = read
            .find::<Level>()
            .page_by(Level::ON_HAND, |row| row.on_hand, Level::ID, &first_desc)
            .await
            .unwrap()
            .pagination
            .next_cursor
            .unwrap();
        let flipped = PageRequest::try_from(NaturalOrderPageQuery::new(
            Some("2".into()),
            Some(issued),
            Some("asc".into()),
        ))
        .unwrap_err();
        assert_eq!(flipped.fields()[0].code, "order_mismatch");
        assert_eq!(walk("asc").await, ascending);
        let mut descending = ascending.clone();
        descending.reverse();
        assert_eq!(walk("desc").await, descending);

        // Có tổng ở trang đầu như `page`.
        let counted = PageRequest::try_from(
            NaturalOrderPageQuery::new(Some("2".into()), None, None).with_count(true),
        )
        .unwrap();
        let first = read
            .find::<Level>()
            .page_by(Level::CODE, |row| row.code.clone(), Level::ID, &counted)
            .await
            .unwrap();
        assert_eq!(first.pagination.total, Some(5));
        let by_code = first.pagination.next_cursor.unwrap();

        // Con trỏ của danh sách theo `code` dùng cho danh sách theo `on_hand`: 422 trên `cursor`.
        let wrong =
            PageRequest::try_from(NaturalOrderPageQuery::new(None, Some(by_code), None)).unwrap();
        let error = read
            .find::<Level>()
            .page_by(Level::ON_HAND, |row| row.on_hand, Level::ID, &wrong)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Con trỏ theo id (UUID) cho danh sách theo cột: cũng 422.
        let id_cursor = PageRequest::first(2, Order::Asc).after(id(0x3001));
        let error = read
            .find::<Level>()
            .page_by(Level::ON_HAND, |row| row.on_hand, Level::ID, &id_cursor)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Đúng tên cột nhưng giá trị là chữ (con trỏ bị sửa): 422, không tới database.
        let tampered = autoxide_kernel::unstable::pagination::text_key_cursor(
            "on_hand",
            "x",
            autoxide_kernel::pagination::Order::Asc,
        );
        let tampered =
            PageRequest::try_from(NaturalOrderPageQuery::new(None, Some(tampered), None)).unwrap();
        let error = read
            .find::<Level>()
            .page_by(Level::ON_HAND, |row| row.on_hand, Level::ID, &tampered)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");

        // `page_by_keyed`: cột phá hoà là cột UUID khác `id` — ở đây `tenant_id` (bằng nhau trên mọi dòng của một
        // khách, như bảng khoá `(tenant_id, code)`): `code` quyết thứ tự, không lặp không sót, dòng khách B không lộ.
        let walk_keyed = async |order: &str| {
            let mut seen = Vec::new();
            let mut cursor = None;
            loop {
                let query =
                    NaturalOrderPageQuery::new(Some("2".into()), cursor, Some(order.into()));
                let request = PageRequest::try_from(query).unwrap();
                let page = read
                    .find::<Level>()
                    .page_by_keyed(
                        Level::CODE,
                        |row| row.code.clone(),
                        Level::TENANT_ID,
                        |row| row.tenant_id.as_uuid(),
                        &request,
                    )
                    .await
                    .unwrap();
                assert!(page.data.len() <= 2);
                seen.extend(page.data.iter().map(|row| row.code.clone()));
                match page.pagination.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => return seen,
                }
            }
        };
        let codes: Vec<String> =
            ["P-3001", "P-3002", "P-3003", "P-3004", "P-3005"].map(String::from).into();
        assert_eq!(walk_keyed("asc").await, codes);
        let mut reversed = codes.clone();
        reversed.reverse();
        assert_eq!(walk_keyed("desc").await, reversed);
        // Phá hoà bằng `id` qua `page_by_keyed` cho cùng thứ tự với `page_by`.
        let request =
            PageRequest::try_from(NaturalOrderPageQuery::new(Some("10".into()), None, None))
                .unwrap();
        let keyed = read
            .find::<Level>()
            .page_by_keyed(Level::ON_HAND, |row| row.on_hand, Level::ID, |row| row.id, &request)
            .await
            .unwrap();
        assert_eq!(keyed.data.iter().map(|row| row.id).collect::<Vec<_>>(), ascending);
    })
    .await
    .unwrap();
}

// Trang theo tầng (`page_tiers`): mọi dòng của tầng đầu trước, dòng khớp cả hai tầng chỉ ra một lần, con trỏ đi qua
// ranh giới tầng; trang theo một cột UUID khác `id` (`page_keyed`) như `page`.
#[tokio::test]
async fn trang_theo_tang_va_theo_khoa_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, _) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let codes =
            [(0x4001, "apple pie"), (0x4002, "pineapple"), (0x4003, "apple"), (0x4004, "grape")];
        let tx = a.db().begin_write().await.unwrap();
        for (n, code) in codes {
            let row = Level {
                id: id(n),
                tenant_id: TenantKey::new(a.id()),
                code: code.into(),
                on_hand: 1,
            };
            tx.insert(row).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        let read = a.db().read();
        let tiers =
            [Level::CODE.starts_with_verbatim("apple"), Level::CODE.contains_verbatim("apple")];
        let mut seen = Vec::new();
        let mut request = PageRequest::first(2, Order::Asc).counted();
        loop {
            let page = read.find::<Level>().page_tiers(&tiers, Level::ID, &request).await.unwrap();
            if seen.is_empty() {
                assert_eq!(page.pagination.total, Some(3));
            }
            seen.extend(page.data.iter().map(|row| row.id));
            let Some(cursor) = page.pagination.next_cursor else { break };
            let query = tier_query(cursor);
            request = PageRequest::try_from(query).unwrap();
        }
        assert_eq!(seen, vec![id(0x4001), id(0x4003), id(0x4002)]);

        let keyed = read
            .find::<Level>()
            .filter(Level::CODE.contains_verbatim("apple"))
            .page_keyed(Level::ID, |row| row.id, &PageRequest::first(2, Order::Desc))
            .await
            .unwrap();
        assert_eq!(
            keyed.data.iter().map(|row| row.id).collect::<Vec<_>>(),
            vec![id(0x4003), id(0x4002)]
        );
        let next = PageRequest::try_from(PageQuery::new(
            Some("2".into()),
            keyed.pagination.next_cursor,
            Some("desc".into()),
        ))
        .unwrap();
        let rest = read
            .find::<Level>()
            .filter(Level::CODE.contains_verbatim("apple"))
            .page_keyed(Level::ID, |row| row.id, &next)
            .await
            .unwrap();
        assert_eq!(rest.data.iter().map(|row| row.id).collect::<Vec<_>>(), vec![id(0x4001)]);
        assert_eq!(rest.pagination.next_cursor, None);
    })
    .await
    .unwrap();
}

fn tier_query(cursor: String) -> autoxide_kernel::pagination::NaturalOrderPageQuery {
    autoxide_kernel::pagination::NaturalOrderPageQuery::new(
        Some("2".into()),
        Some(cursor),
        Some("asc".into()),
    )
}

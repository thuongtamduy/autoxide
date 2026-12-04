//! `Find::page_tiers` (tìm kiếm xếp hạng theo tầng, thay `fetch_page_tiers` đã gỡ): chiều giảm dần giữ thứ tự tầng và
//! đảo thứ tự id trong tầng; con trỏ của danh sách khác bị từ chối (422 trên `cursor`); dòng của khách khác không lộ —
//! cả SQLite và Postgres.

use autoxide_kernel::error::ErrorKind;

use super::*;

async fn seed(tenant: &TenantContext, rows: &[(u128, &str)]) {
    let tx = tenant.db().begin_write().await.unwrap();
    for (n, code) in rows {
        let row = Level {
            id: id(*n),
            tenant_id: TenantKey::new(tenant.id()),
            code: (*code).into(),
            on_hand: 1,
        };
        tx.insert(row).exec().await.unwrap();
    }
    tx.commit().await.unwrap();
}

fn desc_query(cursor: String) -> autoxide_kernel::pagination::NaturalOrderPageQuery {
    autoxide_kernel::pagination::NaturalOrderPageQuery::new(
        Some("2".into()),
        Some(cursor),
        Some("desc".into()),
    )
}

#[tokio::test]
async fn trang_theo_tang_giam_dan_con_tro_sai_va_khach_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(
            &a,
            &[(0x5001, "apple pie"), (0x5002, "pineapple"), (0x5003, "apple"), (0x5004, "grape")],
        )
        .await;
        // Khách B có dòng khớp cả hai tầng: không bao giờ hiện trong trang (hay tổng) của A.
        seed(&b, &[(0x5005, "apple tart"), (0x5006, "crab apple")]).await;
        let read = a.db().read();
        let tiers = [Level::CODE.starts_with("apple"), Level::CODE.contains("apple")];

        let mut seen = Vec::new();
        let mut request = PageRequest::first(2, Order::Desc).counted();
        loop {
            let page = read.find::<Level>().page_tiers(&tiers, Level::ID, &request).await.unwrap();
            if seen.is_empty() {
                assert_eq!(page.pagination.total, Some(3));
            }
            seen.extend(page.data.iter().map(|row| row.id));
            let Some(cursor) = page.pagination.next_cursor else { break };
            request = PageRequest::try_from(desc_query(cursor)).unwrap();
        }
        // Tầng giữ thứ tự (khớp đầu chuỗi trước), trong tầng id giảm dần.
        assert_eq!(seen, vec![id(0x5003), id(0x5001), id(0x5002)]);

        // Con trỏ của danh sách khác: theo id (`page`) hay theo cột khác (`page_by`) — 422 trên `cursor`.
        let by_id = read
            .find::<Level>()
            .page(Level::ID, &PageRequest::first(1, Order::Desc))
            .await
            .unwrap();
        let by_code = read
            .find::<Level>()
            .page_by(
                Level::CODE,
                |row| row.code.clone(),
                Level::ID,
                &PageRequest::first(1, Order::Desc),
            )
            .await
            .unwrap();
        for cursor in
            [by_id.pagination.next_cursor.unwrap(), by_code.pagination.next_cursor.unwrap()]
        {
            let request = PageRequest::try_from(desc_query(cursor.clone()));
            let error = match request {
                Ok(request) => {
                    read.find::<Level>().page_tiers(&tiers, Level::ID, &request).await.unwrap_err()
                }
                Err(error) => error,
            };
            assert_eq!(error.kind(), ErrorKind::Validation, "{cursor}");
            assert!(error.fields().iter().any(|field| field.field == "cursor"), "{cursor}");
        }
    })
    .await
    .unwrap();
}

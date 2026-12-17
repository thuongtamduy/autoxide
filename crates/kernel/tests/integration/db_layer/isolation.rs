//! Cách ly khách ở lớp `db`: khách không chạm được dòng của khách khác, SQL viết tay và trang keyset, lối thoát đã đóng
//! (upsert nhiều dòng, subquery, chữ hoa thường), record `scope = global` trên bảng của khách bị từ chối lúc chạy, trần
//! đọc của bộ dựng câu.

use super::*;

#[tokio::test]
async fn khach_khong_cham_duoc_dong_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;

        // Đọc, sửa, xoá theo ID của khách kia: không thấy, 0 dòng.
        assert!(
            b.db()
                .read()
                .find::<Level>()
                .filter(Level::ID.eq(id(0x1040)))
                .one()
                .await
                .unwrap()
                .is_none()
        );
        let tx = b.db().begin_write().await.unwrap();
        assert_eq!(
            tx.update::<Level>()
                .set(Level::ON_HAND, 99)
                .filter(Level::ID.eq(id(0x1040)))
                .exec()
                .await
                .unwrap(),
            0
        );
        assert_eq!(tx.delete::<Level>().filter(Level::ID.eq(id(0x1040))).exec().await.unwrap(), 0);

        // Upsert trên khoá unique không có tenant_id: đụng dòng của A thành lỗi unique, dòng của A không đổi.
        let clash = Level {
            id: id(0x2099),
            tenant_id: TenantKey::new(b.id()),
            code: "L-1000".into(),
            on_hand: 1,
        };
        let error = tx
            .insert(clash)
            .on_conflict_update([Level::CODE.key()], [Level::ON_HAND.updated()])
            .exec()
            .await
            .unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        // Insert dòng mang tenant_id của khách khác: từ chối trước khi gửi câu.
        let foreign = Level {
            id: id(0x2098),
            tenant_id: TenantKey::new(a.id()),
            code: "X".into(),
            on_hand: 0,
        };
        assert!(tx.insert(foreign).exec().await.is_err());
        tx.rollback().await.unwrap();
        let still = a
            .db()
            .read()
            .find::<Level>()
            .filter(Level::CODE.eq("L-1000".into()))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(still.on_hand, 5);

        // Upsert của chính A vẫn cập nhật; insert trùng thường là lỗi unique.
        let tx = a.db().begin_write().await.unwrap();
        let own = Level {
            id: id(0x1099),
            tenant_id: TenantKey::new(a.id()),
            code: "L-1000".into(),
            on_hand: 3,
        };
        assert_eq!(
            tx.insert(own.clone())
                .on_conflict_update([Level::CODE.key()], [Level::ON_HAND.updated()])
                .exec()
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            tx.insert(own.clone())
                .on_conflict_do_nothing([Level::CODE.key()])
                .exec()
                .await
                .unwrap(),
            0
        );
        assert!(is_unique_violation(&tx.insert(own).exec().await.unwrap_err()));
        tx.rollback().await.unwrap();

        // `returning` đọc lại dòng vừa đổi, chỉ của khách mình.
        let tx = a.db().begin_write().await.unwrap();
        let changed = tx
            .update::<Level>()
            .set(Level::ON_HAND, 7)
            .filter(Level::CODE.starts_with_verbatim("L-"))
            .returning()
            .await
            .unwrap();
        assert_eq!(changed.iter().map(|level| level.id).collect::<Vec<_>>(), vec![id(0x1040)]);
        tx.commit().await.unwrap();

        // Mỗi khách đếm đúng phần mình; handle "mọi khách" thấy cả hai.
        let mut per_tenant = HashMap::new();
        for ctx in [&a, &b] {
            per_tenant.insert(ctx.id(), ctx.db().read().find::<Line>().count().await.unwrap());
        }
        assert!(per_tenant.values().all(|n| *n == 3));
        let everyone = all_tenants(&database);
        assert_eq!(everyone.read().find::<Line>().count().await.unwrap(), 6);
        assert_eq!(everyone.read().find::<Plan>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sql_viet_tay_va_trang_keyset() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();

        let raw: Vec<(String, i64)> = read
            .sql("SELECT currency, CAST(SUM(amount_minor) AS BIGINT) FROM kernel_t_daily WHERE tenant_id = :tenant AND local_day >= :from GROUP BY currency ORDER BY currency")
            .bind("from", day("2026-03-01"))
            .all()
            .await
            .unwrap();
        assert_eq!(raw, vec![("USD".to_owned(), 7), ("VND".to_owned(), 350)]);
        assert!(read.sql("SELECT currency, amount_minor FROM kernel_t_daily").all::<(String, i64)>().await.is_err());

        // Trang keyset theo id, mới nhất trước, có tổng ở trang đầu; con trỏ của khách A không lộ dòng của B.
        let first = read.find::<Line>().page(Line::ID, &PageRequest::first(2, Order::Desc).counted()).await.unwrap();
        assert_eq!(first.data.iter().map(|line| line.id).collect::<Vec<_>>(), vec![id(0x1012), id(0x1011)]);
        assert_eq!(first.pagination.total, Some(3));
        let cursor = first.pagination.next_cursor.clone().unwrap();
        let follow = |order: &str| {
            PageRequest::try_from(PageQuery::new(
                Some("2".into()),
                Some(cursor.clone()),
                Some(order.into()),
            ))
        };
        // Con trỏ gắn với `order` đã phát nó: đổi `order` giữa chừng là 422 `cursor`, không lật trang im lặng.
        let flipped = follow("asc").unwrap_err();
        assert_eq!(flipped.code(), "validation_failed");
        assert_eq!(flipped.fields()[0].field, "cursor");
        assert_eq!(flipped.fields()[0].code, "order_mismatch");
        let next = follow("desc").unwrap();
        let second = read.find::<Line>().page(Line::ID, &next).await.unwrap();
        assert_eq!(second.data.iter().map(|line| line.id).collect::<Vec<_>>(), vec![id(0x1010)]);
        assert_eq!(second.pagination.next_cursor, None);

        // `exists` dừng ở dòng đầu (`SELECT 1 … LIMIT 1`) mà vẫn tôn trọng ORDER BY / LIMIT người gọi đặt trước.
        assert!(read.find::<Line>().exists().await.unwrap());
        assert!(!read.find::<Line>().filter(Line::ID.eq(id(0xDEAD))).exists().await.unwrap());
        assert!(!read.find::<Line>().limit(0).exists().await.unwrap());
        assert!(read.find::<Line>().order_desc(Line::ID).limit(1).exists().await.unwrap());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_thoat_da_dong_upsert_nhieu_dong_subquery_la_hoa_thuong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;

        // Upsert nhiều dòng của B, một dòng va khoá unique của A: cả lô là lỗi (không lặng lẽ bỏ dòng).
        let key = TenantKey::new(b.id());
        let rows = [
            Level { id: id(0x2201), tenant_id: key, code: "B-NEW".into(), on_hand: 1 },
            Level { id: id(0x2202), tenant_id: key, code: "L-1000".into(), on_hand: 1 },
        ];
        let tx = b.db().begin_write().await.unwrap();
        let error = tx
            .insert_many(rows)
            .on_conflict_update([Level::CODE.key()], [Level::ON_HAND.updated()])
            .exec()
            .await
            .unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        tx.rollback().await.unwrap();

        // Subquery dựng từ handle của khách B (hay handle "mọi khách") không dùng được trong query của khách A.
        let read_a = a.db().read();
        let read_b = b.db().read();
        let of_b = read_b.sub(ProductAttr::PRODUCT_ID);
        let error =
            read_a.find::<Entry>().filter(Entry::PRODUCT_ID.in_sub(of_b)).all().await.unwrap_err();
        assert!(error.to_string().contains("another handle"), "{error:?}");
        let everyone = all_tenants(&database);
        let all_reads = everyone.read();
        let of_all = all_reads.sub(ProductAttr::PRODUCT_ID);
        assert!(
            read_a.find::<Entry>().filter(Entry::PRODUCT_ID.in_sub(of_all)).count().await.is_err()
        );
        let tx = a.db().begin_write().await.unwrap();
        let of_b = read_b.sub(ProductAttr::PRODUCT_ID);
        assert!(tx.delete::<Entry>().filter(Entry::PRODUCT_ID.in_sub(of_b)).exec().await.is_err());
        tx.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

/// Record nhẹ khai `global` trên bảng của khách (`kernel_t_level` có `tenant_id`, không phải bảng control-plane).
#[derive(Record, Debug, Clone)]
#[record(table = "kernel_t_level", scope = global)]
struct LevelAsGlobal {
    id: Uuid,
    code: String,
}

#[tokio::test]
async fn record_global_tren_bang_cua_khach_bi_tu_choi_luc_chay() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        // Mọi đường đều lỗi, dù lint có bỏ sót record này: đọc, đếm, subquery, sửa, xoá.
        let read = a.db().read();
        assert!(read.find::<LevelAsGlobal>().all().await.is_err());
        assert!(read.find::<LevelAsGlobal>().count().await.is_err());
        let sub = read.sub(LevelAsGlobal::ID);
        assert!(read.find::<Level>().filter(Level::ID.in_sub(sub)).all().await.is_err());
        let everyone = all_tenants(&database);
        assert!(everyone.read().find::<LevelAsGlobal>().all().await.is_err());
        let tx = a.db().begin_write().await.unwrap();
        assert!(
            tx.update::<LevelAsGlobal>().set(LevelAsGlobal::CODE, "x".into()).exec().await.is_err()
        );
        assert!(tx.delete::<LevelAsGlobal>().exec().await.is_err());
        tx.rollback().await.unwrap();
        // Dữ liệu không đổi.
        assert_eq!(read.find::<Level>().count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

/// `Find::within` / `Grouped::within`: câu của bộ dựng câu chạy dưới trần thời gian cho cùng kết quả như không có trần
/// (mọi kiểu giá trị bind, cả `LIMIT`), vẫn lọc theo khách; trên transaction ghi thì là lỗi, không âm thầm bỏ qua.
#[tokio::test]
async fn doc_co_tran_tren_bo_dung_cau() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let limit = std::time::Duration::from_secs(5);
        let query = || {
            read.find::<Line>()
                .filter(Line::AMOUNT_MINOR.gte(0))
                .filter(Line::EFFECTIVE_DATE.gte(day("2000-01-01")))
                .order_desc(Line::ID)
                .limit(2)
        };
        let plain: Vec<Uuid> = query().all().await.unwrap().iter().map(|line| line.id).collect();
        let bounded: Vec<Uuid> =
            query().within(limit).all().await.unwrap().iter().map(|line| line.id).collect();
        assert_eq!(bounded, plain);
        assert_eq!(bounded, vec![id(0x1012), id(0x1011)], "tenant A only");
        let ids: Vec<(Uuid,)> = query().within(limit).select((Line::ID,)).all().await.unwrap();
        assert_eq!(ids, vec![(id(0x1012),), (id(0x1011),)]);

        // `page` cũng đi qua trần (cả câu đếm lẫn câu lấy dòng), không bỏ qua lặng lẽ.
        let request = PageRequest::first(2, Order::Desc).counted();
        let page = read.find::<Line>().within(limit).page(Line::ID, &request).await.unwrap();
        assert_eq!(page.data.iter().map(|line| line.id).collect::<Vec<_>>(), plain);

        // Trên transaction ghi, `within` là lỗi ở mọi cách đọc — bằng chứng cách đọc đó đi qua trần.
        let tx = a.db().begin_write().await.unwrap();
        assert!(tx.find::<Line>().within(limit).all().await.is_err());
        assert!(tx.find::<Line>().within(limit).count().await.is_err());
        let uncounted = PageRequest::first(2, Order::Desc);
        let rows = tx.find::<Line>().within(limit).page(Line::ID, &uncounted);
        assert!(rows.await.is_err(), "page honours within");
        let counted = tx.find::<Line>().within(limit).page(Line::ID, &request);
        assert!(counted.await.is_err(), "the page count honours within");
        tx.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

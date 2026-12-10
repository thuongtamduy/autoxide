//! Lớp `db`, phần thùng rác (`#[record(soft_delete)]`): đọc mặc định bỏ dòng đã xoá mềm (cả bảng nối và câu con),
//! `only_deleted` / `with_deleted` đọc tường minh; `trash` / `restore` / `purge`; `update` mặc định chỉ đổi dòng sống,
//! `delete` xoá mọi dòng khớp; unique chỉ trên dòng sống (`Index::live_only`) — giống nhau trên SQLite và Postgres.

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, is_unique_violation};
use autoxide_kernel::pagination::{PageQuery, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

/// Tài liệu, có thùng rác.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_doc", scope = tenant, soft_delete)]
struct Doc {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    title: String,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

/// Nhãn gắn vào tài liệu (bảng không có thùng rác, nối sang `Doc`).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_doc_tag", scope = tenant)]
struct Tag {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    doc_id: Uuid,
}

const DDL: &[&str] = &[
    // Khoá chính (khách, id): khách B có tài liệu cùng ID với khách A.
    "CREATE TABLE kernel_t_doc (id uuid NOT NULL, tenant_id uuid NOT NULL, title text NOT NULL, \
     deleted_at timestamptz NULL, deleted_by uuid NULL, PRIMARY KEY (tenant_id, id))",
    // Unique chỉ trên dòng sống: cùng điều kiện `Index::live_only` sinh ra.
    "CREATE UNIQUE INDEX kernel_t_doc_title ON kernel_t_doc (tenant_id, title) WHERE \"deleted_at\" IS NULL",
    "CREATE TABLE kernel_t_doc_tag (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, doc_id uuid NOT NULL)",
];

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_doc", "kernel_t_doc_tag"]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    for ddl in DDL {
        tx.sql(ddl).execute().await.unwrap();
    }
    tx.commit().await.unwrap();
    database
}

fn tenant(database: &Database, n: u128) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(n)),
        format!("t{n}"),
        format!("Tenant {n}"),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn doc(tenant: &TenantContext, n: u128, title: &str) -> Doc {
    Doc {
        id: id(n),
        tenant_id: TenantKey::new(tenant.id()),
        title: title.to_owned(),
        deleted_at: None,
        deleted_by: None,
    }
}

/// Khách A: tài liệu 1 "a", 2 "b", 3 "c"; nhãn trỏ vào 1 và 2. Khách B: tài liệu 1 "a" (cùng ID).
async fn seed(a: &TenantContext, b: &TenantContext) {
    let tx = a.db().begin_write().await.unwrap();
    tx.insert_many([doc(a, 1, "a"), doc(a, 2, "b"), doc(a, 3, "c")]).exec().await.unwrap();
    let key = TenantKey::new(a.id());
    for (n, target) in [(11, 1), (12, 2)] {
        tx.insert(Tag { id: id(n), tenant_id: key, doc_id: id(target) }).exec().await.unwrap();
    }
    tx.commit().await.unwrap();
    let tx = b.db().begin_write().await.unwrap();
    tx.insert(doc(b, 1, "a")).exec().await.unwrap();
    tx.commit().await.unwrap();
}

fn ids(docs: &[Doc]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = docs.iter().map(|doc| doc.id).collect();
    ids.sort();
    ids
}

// Xoá mềm → mọi đường đọc mặc định không thấy; `only_deleted` / `with_deleted` thấy; khôi phục; xoá vĩnh viễn chỉ
// dòng đã ở thùng rác.
#[tokio::test]
async fn thung_rac_an_dong_da_xoa_khoi_moi_duong_doc() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let ada = id(0xada);

        let tx = a.db().begin_write().await.unwrap();
        let trashed =
            tx.trash::<Doc>(Some(ada)).filter(Doc::ID.eq(id(2))).returning().await.unwrap();
        assert_eq!(trashed.len(), 1);
        assert!(trashed[0].deleted_at.is_some());
        assert_eq!(trashed[0].deleted_by, Some(ada));
        // Đã ở thùng rác: xoá mềm lần nữa không khớp dòng nào.
        assert_eq!(tx.trash::<Doc>(None).filter(Doc::ID.eq(id(2))).exec().await.unwrap(), 0);
        tx.commit().await.unwrap();

        let read = a.db().read();
        assert_eq!(ids(&read.find::<Doc>().all().await.unwrap()), vec![id(1), id(3)]);
        assert_eq!(read.find::<Doc>().count().await.unwrap(), 2);
        assert!(!read.find::<Doc>().filter(Doc::ID.eq(id(2))).exists().await.unwrap());
        assert!(read.find::<Doc>().filter(Doc::ID.eq(id(2))).one().await.unwrap().is_none());
        let page = PageRequest::try_from(PageQuery::default()).unwrap();
        let listed = read.find::<Doc>().page(Doc::ID, &page).await.unwrap();
        assert_eq!(ids(&listed.data), vec![id(1), id(3)]);
        let titles: Vec<(String,)> = read.find::<Doc>().select((Doc::TITLE,)).all().await.unwrap();
        assert_eq!(titles.len(), 2);
        // Gọi `only_deleted` sau `filter` cũng được: điều kiện thùng rác chỉ thêm lúc chạy.
        let trash = read
            .find::<Doc>()
            .filter(Doc::TITLE.eq("b".into()))
            .only_deleted()
            .all()
            .await
            .unwrap();
        assert_eq!(ids(&trash), vec![id(2)]);
        let trash_page = read.find::<Doc>().only_deleted().page(Doc::ID, &page).await.unwrap();
        assert_eq!(ids(&trash_page.data), vec![id(2)]);
        assert_eq!(read.find::<Doc>().with_deleted().count().await.unwrap(), 3);
        // Khách B không bị đụng: tài liệu cùng ID vẫn sống.
        assert_eq!(b.db().read().find::<Doc>().count().await.unwrap(), 1);

        // Bảng nối và câu con chỉ thấy dòng sống của bảng có thùng rác.
        let joined: Vec<(Uuid,)> = read
            .find::<Tag>()
            .join(Tag::DOC_ID.eq_col(Doc::ID))
            .select((Tag::ID,))
            .all()
            .await
            .unwrap();
        assert_eq!(joined, vec![(id(11),)]);
        let left: Vec<(Uuid, Option<String>)> = read
            .find::<Tag>()
            .left_join(Tag::DOC_ID.eq_col(Doc::ID))
            .select((Tag::ID, Doc::TITLE.left_joined()))
            .order_asc(Tag::ID)
            .all()
            .await
            .unwrap();
        assert_eq!(left, vec![(id(11), Some("a".to_owned())), (id(12), None)]);
        let tagged =
            read.find::<Tag>().filter(Tag::DOC_ID.in_sub(read.sub(Doc::ID))).count().await.unwrap();
        assert_eq!(tagged, 1);

        let tx = a.db().begin_write().await.unwrap();
        // `update` mặc định không đổi dòng ở thùng rác; `with_deleted` thì đổi.
        let renamed =
            tx.update::<Doc>().set(Doc::TITLE, "x".into()).filter(Doc::ID.eq(id(2))).exec();
        assert_eq!(renamed.await.unwrap(), 0);
        let renamed = tx
            .update::<Doc>()
            .set(Doc::TITLE, "b2".into())
            .filter(Doc::ID.eq(id(2)))
            .with_deleted()
            .exec();
        assert_eq!(renamed.await.unwrap(), 1);
        // Khôi phục dòng sống: không khớp; khôi phục dòng ở thùng rác: xoá hai cột.
        assert_eq!(tx.restore::<Doc>().filter(Doc::ID.eq(id(1))).exec().await.unwrap(), 0);
        let restored = tx.restore::<Doc>().filter(Doc::ID.eq(id(2))).returning().await.unwrap();
        assert_eq!((restored[0].deleted_at, restored[0].deleted_by), (None, None));
        // Xoá vĩnh viễn chỉ dòng ở thùng rác.
        assert_eq!(tx.purge::<Doc>().filter(Doc::ID.eq(id(3))).exec().await.unwrap(), 0);
        tx.trash::<Doc>(None).filter(Doc::ID.eq(id(3))).exec().await.unwrap();
        assert_eq!(tx.purge::<Doc>().filter(Doc::ID.eq(id(3))).exec().await.unwrap(), 1);
        // Khách B gọi trên ID của khách A: không chạm gì của khách A.
        tx.commit().await.unwrap();
        let tx = b.db().begin_write().await.unwrap();
        assert_eq!(tx.trash::<Doc>(None).filter(Doc::ID.eq(id(2))).exec().await.unwrap(), 0);
        tx.commit().await.unwrap();
        assert_eq!(
            ids(&read.find::<Doc>().with_deleted().all().await.unwrap()),
            vec![id(1), id(2)]
        );
    })
    .await
    .unwrap();
}

// `delete` xoá mọi dòng khớp, kể cả dòng ở thùng rác (xoá dữ liệu cá nhân phải dọn cả thùng rác).
#[tokio::test]
async fn delete_xoa_ca_dong_o_thung_rac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let tx = a.db().begin_write().await.unwrap();
        tx.trash::<Doc>(None).filter(Doc::ID.eq(id(1))).exec().await.unwrap();
        assert_eq!(tx.delete::<Doc>().exec().await.unwrap(), 3);
        tx.commit().await.unwrap();
        assert_eq!(a.db().read().find::<Doc>().with_deleted().count().await.unwrap(), 0);
        assert_eq!(b.db().read().find::<Doc>().count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

// Unique chỉ trên dòng sống: dòng ở thùng rác không giữ tên; khôi phục khi tên đã bị dòng sống khác lấy thì là vi phạm
// unique (module báo lỗi riêng của nó).
#[tokio::test]
async fn ten_duy_nhat_khong_bi_dong_o_thung_rac_giu() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let tx = a.db().begin_write().await.unwrap();
        assert!(is_unique_violation(&tx.insert(doc(&a, 4, "a")).exec().await.unwrap_err()));
        tx.rollback().await.unwrap();
        let tx = a.db().begin_write().await.unwrap();
        tx.trash::<Doc>(None).filter(Doc::ID.eq(id(1))).exec().await.unwrap();
        tx.insert(doc(&a, 4, "a")).exec().await.unwrap();
        // Hai dòng cùng tên trong thùng rác cũng được.
        tx.trash::<Doc>(None).filter(Doc::ID.eq(id(4))).exec().await.unwrap();
        tx.insert(doc(&a, 5, "a")).exec().await.unwrap();
        tx.commit().await.unwrap();
        let tx = a.db().begin_write().await.unwrap();
        let error = tx.restore::<Doc>().filter(Doc::ID.eq(id(1))).exec().await.unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        tx.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

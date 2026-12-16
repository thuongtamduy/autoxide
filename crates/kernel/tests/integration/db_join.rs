//! Lớp `db`, phần nối bảng: `Find::left_join` giữ dòng không có dòng nối, bộ lọc khách
//! của bảng nối nằm trong `ON` (dòng của khách khác không bao giờ khớp), chọn cột của bảng nối (`joined()` /
//! `left_joined()`), đọc cả dòng kèm cột thêm (`with`), và `ends_with_verbatim`, câu con tương quan `exists_in` — giống nhau trên SQLite và Postgres.

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Expr, Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

/// Người (bảng gốc của câu).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_person", scope = tenant)]
struct Person {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    nickname: Option<String>,
}

/// Một người ở một nhóm (không bắt buộc: người không ở nhóm nào vẫn phải ra một dòng).
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_membership", scope = tenant)]
struct Membership {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    person_id: Uuid,
    club_id: Uuid,
    note: Option<String>,
}

/// Nhóm.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_club", scope = tenant)]
struct Club {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    title: String,
    open: bool,
}

/// Một dòng của câu "người kèm nhóm": người, nhóm, tên nhóm, nhóm mở.
type MemberRow = (Uuid, Option<Uuid>, Option<String>, Option<bool>);

const DDL: &[&str] = &[
    "CREATE TABLE kernel_t_person (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name text NOT NULL, nickname text NULL)",
    "CREATE TABLE kernel_t_membership (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, person_id uuid NOT NULL, club_id uuid NOT NULL, note text NULL)",
    "CREATE TABLE kernel_t_club (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, title text NOT NULL, open boolean NOT NULL)",
];

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_person", "kernel_t_membership", "kernel_t_club"]);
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

// Câu bị từ chối với đúng lý do (không chỉ "có lỗi": lỗi SQL hay lỗi khác cũng là `Err`).
fn assert_refused<T: std::fmt::Debug>(
    result: Result<T, autoxide_kernel::error::Error>,
    reason: &str,
) {
    let error = result.expect_err("câu phải bị từ chối");
    let text = format!("{error:?}");
    assert!(text.contains(reason), "lỗi `{text}` không nêu `{reason}`");
}

/// Khách A: Ada ở nhóm "Chess" (mở, ID 10), Bob không ở nhóm nào. Khách B: hai dòng thành viên trỏ đúng ID của Bob và
/// của Ada, vào nhóm "Secret" của khách B (ID 11) — dòng của khách khác không được lọt vào câu của khách A.
async fn seed(a: &TenantContext, b: &TenantContext) {
    let (ka, kb) = (TenantKey::new(a.id()), TenantKey::new(b.id()));
    let tx = a.db().begin_write().await.unwrap();
    let people = [
        Person { id: id(1), tenant_id: ka, name: "Ada".into(), nickname: Some("ada_100%".into()) },
        Person { id: id(2), tenant_id: ka, name: "Bob".into(), nickname: None },
    ];
    tx.insert_many(people).exec().await.unwrap();
    tx.insert(Club { id: id(10), tenant_id: ka, title: "Chess".into(), open: true })
        .exec()
        .await
        .unwrap();
    tx.insert(Membership {
        id: id(20),
        tenant_id: ka,
        person_id: id(1),
        club_id: id(10),
        note: None,
    })
    .exec()
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let tx = b.db().begin_write().await.unwrap();
    tx.insert(Club { id: id(11), tenant_id: kb, title: "Secret".into(), open: false })
        .exec()
        .await
        .unwrap();
    for (n, person) in [(21, 2), (22, 1)] {
        let forged = Membership {
            id: id(n),
            tenant_id: kb,
            person_id: id(person),
            club_id: id(11),
            note: Some("b".into()),
        };
        tx.insert(forged).exec().await.unwrap();
    }
    tx.commit().await.unwrap();
}

// Câu nóng kiểu "người dùng kèm các role của họ": một câu, người không có dòng nối vẫn ra một dòng (cột nối NULL), dòng
// nối của khách khác (cùng ID) không bao giờ khớp — bộ lọc khách nằm trong `ON`, không trong `WHERE`.
#[tokio::test]
async fn left_join_giu_dong_va_khong_lot_dong_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let mut rows: Vec<MemberRow> = read
            .find::<Person>()
            .left_join(Person::ID.eq_col(Membership::PERSON_ID))
            .left_join(Membership::CLUB_ID.eq_col(Club::ID))
            .select((
                Person::ID,
                Membership::CLUB_ID.left_joined(),
                Club::TITLE.left_joined(),
                Club::OPEN.left_joined(),
            ))
            .all()
            .await
            .unwrap();
        rows.sort();
        assert_eq!(
            rows,
            vec![
                (id(1), Some(id(10)), Some("Chess".to_owned()), Some(true)),
                (id(2), None, None, None),
            ]
        );

        // Cả dòng kèm cột thêm (`with`): bản ghi đọc như `find` thường, cột nối nullable vẫn là `Option`.
        let mut rows = read
            .find::<Person>()
            .left_join(Person::ID.eq_col(Membership::PERSON_ID))
            .with((Membership::NOTE.left_joined(), Membership::ID.left_joined()))
            .order_asc(Person::ID)
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        let (bob, (note, membership)) = rows.pop().unwrap();
        assert_eq!((bob.name.as_str(), note, membership), ("Bob", None, None));
        let (ada, (note, membership)) = rows.pop().unwrap();
        assert_eq!(
            (ada.nickname.as_deref(), note, membership),
            (Some("ada_100%"), None, Some(id(20)))
        );

        // Khách B (không có người nào): không thấy gì của khách A.
        let none = b
            .db()
            .read()
            .find::<Person>()
            .left_join(Person::ID.eq_col(Membership::PERSON_ID))
            .select((Person::ID, Membership::ID.left_joined()))
            .all()
            .await
            .unwrap();
        assert!(none.is_empty());

        // Nối thường (`join`) đọc cột không `Option`; nối trái tiếp theo, trên bảng đã nối.
        let rows: Vec<(String, Option<String>)> = read
            .find::<Membership>()
            .join(Membership::CLUB_ID.eq_col(Club::ID))
            .left_join(Membership::PERSON_ID.eq_col(Person::ID))
            .select((Club::TITLE.joined(), Person::NAME.left_joined()))
            .all()
            .await
            .unwrap();
        assert_eq!(rows, vec![("Chess".to_owned(), Some("Ada".to_owned()))]);
    })
    .await
    .unwrap();
}

// Chọn cột của bảng chưa nối, đọc cột của bảng nối trái như thể luôn có dòng, hay nối trên một bảng không có trong câu:
// lỗi lúc chạy, không phải câu SQL sai hay dữ liệu thiếu im lặng.
#[tokio::test]
async fn cot_noi_sai_cach_bi_tu_choi_luc_chay() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let not_joined =
            read.find::<Person>().select((Person::ID, Club::TITLE.left_joined())).all().await;
        assert_refused(not_joined, "is selected but not joined");
        let left_as_inner = read
            .find::<Person>()
            .left_join(Person::ID.eq_col(Membership::PERSON_ID))
            .select((Person::ID, Membership::CLUB_ID.joined()))
            .all()
            .await;
        assert_refused(left_as_inner, "is left-joined: select its columns with `left_joined()`");
        let unknown_side = read
            .find::<Person>()
            .left_join(Membership::CLUB_ID.eq_col(Club::ID))
            .select((Person::ID, Club::ID.left_joined()))
            .all()
            .await;
        assert_refused(unknown_side, "which is not in the query");
        // Biểu thức chọn kèm cột nối vẫn qua phép kiểm subquery của khách (subquery của khách B bị từ chối).
        let read_b = b.db().read();
        let foreign = Expr::case_when(
            Person::ID.in_sub(read_b.sub(Membership::PERSON_ID)),
            Expr::value(1_i64),
            Expr::value(0_i64),
        );
        let refused = read
            .find::<Person>()
            .left_join(Person::ID.eq_col(Membership::PERSON_ID))
            .with((Membership::ID.left_joined(), foreign))
            .all()
            .await;
        assert_refused(refused, "a subquery built from another handle");
    })
    .await
    .unwrap();
}

// Handle mọi khách (việc nền, `EveryTenant`) không có khách để lọc bảng nối: dòng nối chỉ khớp dòng cùng khách với bảng
// nó nối vào (`S.tenant_id = A.tenant_id` trong `ON`), dù dòng của khách khác trỏ đúng ID — với `join` lẫn `left_join`.
#[tokio::test]
async fn handle_moi_khach_chi_noi_dong_cung_khach() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let every = all_tenants(&database);
        let read = every.read();
        let mut rows: Vec<MemberRow> = read
            .find::<Person>()
            .left_join(Person::ID.eq_col(Membership::PERSON_ID))
            .left_join(Membership::CLUB_ID.eq_col(Club::ID))
            .select((
                Person::ID,
                Membership::CLUB_ID.left_joined(),
                Club::TITLE.left_joined(),
                Club::OPEN.left_joined(),
            ))
            .all()
            .await
            .unwrap();
        rows.sort();
        // Không có dòng (Ada, Secret) hay (Bob, Secret): thành viên của khách B không nối vào người của khách A.
        assert_eq!(
            rows,
            vec![
                (id(1), Some(id(10)), Some("Chess".to_owned()), Some(true)),
                (id(2), None, None, None),
            ]
        );
        let mut rows: Vec<(Uuid, String)> = read
            .find::<Membership>()
            .join(Membership::CLUB_ID.eq_col(Club::ID))
            .join(Membership::PERSON_ID.eq_col(Person::ID))
            .select((Membership::ID, Club::TITLE.joined()))
            .all()
            .await
            .unwrap();
        rows.sort();
        // Hai dòng thành viên của khách B trỏ ID người của khách A: `join` với `Person` loại chúng.
        assert_eq!(rows, vec![(id(20), "Chess".to_owned())]);
    })
    .await
    .unwrap();
}

// Đuôi chuỗi nguyên văn (phân biệt hoa thường, `%` `_` là ký tự thường), trên cột NOT NULL và cột cho phép NULL.
#[tokio::test]
async fn ket_thuc_bang_nguyen_van_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let names = async |suffix: &str| -> Vec<String> {
            let mut found: Vec<String> = read
                .find::<Person>()
                .filter(Person::NAME.ends_with_verbatim(suffix))
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|person| person.name)
                .collect();
            found.sort();
            found
        };
        assert_eq!(names("da").await, ["Ada"]);
        assert!(names("DA").await.is_empty());
        assert_eq!(names("").await, ["Ada", "Bob"]);
        assert!(names("x Ada").await.is_empty());
        let nicknames = async |suffix: &str| -> usize {
            read.find::<Person>()
                .filter(Person::NICKNAME.ends_with_verbatim(suffix))
                .all()
                .await
                .unwrap()
                .len()
        };
        assert_eq!(nicknames("100%").await, 1);
        assert_eq!(nicknames("_100%").await, 1);
        assert_eq!(nicknames("a100%").await, 0, "`_` không khớp mọi ký tự");
        assert_eq!(nicknames("0").await, 0, "`%` cuối là ký tự thường");
        // Cột cho phép NULL nhận cả hai tìm nguyên văn khác.
        let starts = read
            .find::<Person>()
            .filter(Person::NICKNAME.starts_with_verbatim("ada_"))
            .count()
            .await
            .unwrap();
        let contains = read
            .find::<Person>()
            .filter(Person::NICKNAME.contains_verbatim("_10"))
            .count()
            .await
            .unwrap();
        assert_eq!((starts, contains), (1, 1));
    })
    .await
    .unwrap();
}

// `exists_in`: câu con tương quan ra đúng các dòng như `in_sub`, câu con mang lọc khách của handle (dòng thành viên của
// khách B trỏ đúng ID người của khách A không làm ai khớp), câu con của handle khác và câu con cùng bảng bị từ chối;
// dùng được trong trang keyset.
#[tokio::test]
async fn exists_in_nhu_in_sub_va_giu_loc_khach() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();
        let ids = |rows: Vec<Person>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
        let members = read
            .find::<Person>()
            .filter(Person::ID.exists_in(read.sub(Membership::ID), Membership::PERSON_ID))
            .order_asc(Person::ID)
            .all()
            .await
            .unwrap();
        let via_in = read
            .find::<Person>()
            .filter(Person::ID.in_sub(read.sub(Membership::PERSON_ID)))
            .order_asc(Person::ID)
            .all()
            .await
            .unwrap();
        // Bob chỉ có dòng thành viên ở khách B: không khớp.
        assert_eq!(ids(members), vec![id(1)]);
        assert_eq!(ids(via_in), vec![id(1)]);
        // Điều kiện của câu con giữ nguyên; nhóm của khách B không thấy từ khách A.
        for (club, expected) in [(10, vec![id(1)]), (11, vec![])] {
            let sub = read.sub(Membership::ID).filter(Membership::CLUB_ID.eq(id(club)));
            let found = read
                .find::<Person>()
                .filter(Person::ID.exists_in(sub, Membership::PERSON_ID))
                .all()
                .await
                .unwrap();
            assert_eq!(ids(found), expected, "club {club}");
        }
        // Phủ định: người không ở nhóm nào của khách A.
        let outside = read
            .find::<Person>()
            .filter(!Person::ID.exists_in(read.sub(Membership::ID), Membership::PERSON_ID))
            .all()
            .await
            .unwrap();
        assert_eq!(ids(outside), vec![id(2)]);
        // Trang keyset.
        let page = read
            .find::<Person>()
            .filter(Person::ID.exists_in(read.sub(Membership::ID), Membership::PERSON_ID))
            .page(
                Person::ID,
                &autoxide_kernel::pagination::PageRequest::first(
                    10,
                    autoxide_kernel::pagination::Order::Asc,
                )
                .counted(),
            )
            .await
            .unwrap();
        assert_eq!(page.data.iter().map(|row| row.id).collect::<Vec<_>>(), vec![id(1)]);
        assert_eq!(page.pagination.total, Some(1));
        // Khách B đọc bằng handle của mình: không có người nào (người là của khách A).
        let read_b = b.db().read();
        let in_b = read_b
            .find::<Person>()
            .filter(Person::ID.exists_in(read_b.sub(Membership::ID), Membership::PERSON_ID))
            .all()
            .await
            .unwrap();
        assert!(in_b.is_empty());
        // Câu con dựng từ handle của khách B, dùng trong câu của khách A: từ chối.
        let foreign = read
            .find::<Person>()
            .filter(Person::ID.exists_in(read_b.sub(Membership::ID), Membership::PERSON_ID))
            .all()
            .await;
        assert_refused(foreign, "a subquery built from another handle");
        // Câu con trên chính bảng của câu ngoài: không tương quan được, từ chối.
        let same = read
            .find::<Person>()
            .filter(Person::ID.exists_in(read.sub(Person::NAME), Person::ID))
            .all()
            .await;
        assert_refused(same, "with a subquery on the same table");
    })
    .await
    .unwrap();
}

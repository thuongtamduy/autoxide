//! Chỉ mục từ của bản công khai (PT-15): khớp theo từ và tiền tố, chỉ mục theo kịp khi
//! đăng lại / gỡ / xoá, chỉ trong khách của người gọi, chỉ bài người đọc thấy được trên website của họ — lọc ngay
//! trong câu chạm chỉ mục, nên trần số bài khớp không bị bài của website khác lấp. Trần thời gian của câu do kernel
//! lo và có test riêng (`crates/kernel/tests/integration/db_within.rs`).

use super::*;
use crate::entity::entry_author::EntryAuthorRow;
use crate::entity::entry_term::EntryTermRow;
use crate::publishing::Published;
use crate::publishing::reading::PostFilter;
use crate::publishing::words::{self, MATCH_CAP, Matching, WordQuery};
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::Site;

/// Bản công khai của mục `id`.
async fn published_row(tenant: &TenantContext, id: Uuid) -> Published {
    let db = tenant.db();
    let read = db.read();
    read.find::<Published>().filter(Published::ENTRY_ID.eq(id)).one().await.unwrap().unwrap()
}

/// Chép thẳng các bản công khai vào bảng (nhanh, như đã đăng).
async fn insert_published(tenant: &TenantContext, rows: &[Published]) {
    let transaction = tenant.db().begin_write().await.unwrap();
    for chunk in rows.chunks(200) {
        transaction.insert_many(chunk.to_vec()).exec().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

fn titles(page: &autoxide_kernel::pagination::Page<crate::publishing::Published>) -> Vec<&str> {
    page.data.iter().map(|row| row.title.as_str()).collect()
}

/// Mọi nút của khách, mọi loại, kể cả `noindex`.
fn anywhere(locale: &str) -> Matching<'_> {
    Matching { locale, kind: None, site: None, indexable_only: false, term: None, author: None }
}

#[tokio::test]
async fn tim_cong_khai_theo_tu_qua_chi_muc() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let dalat = content.create(&tenant, &ada, post("Đà Lạt mùa hoa")).await.unwrap();
        let hue = content.create(&tenant, &ada, post("Huế mộng mơ")).await.unwrap();
        for id in [dalat.id, hue.id] {
            content.publish(&tenant, &ada, id, None, None, false).await.unwrap();
        }
        let first = PageRequest::first(10, Order::Desc);
        let filter = PostFilter {
            locale: "en".into(),
            site: Site::whole(&tenant).lineage_ids(),
            ..Default::default()
        };
        let find = |q: &str| PostFilter { search: Some(q.into()), ..filter.clone() };

        // Theo từ, không dấu, tiền tố từ 3 ký tự; mọi từ phải có.
        for q in ["đà lạt", "DA LAT", "lat", "mùa hoa", "lạt, đà!"] {
            let page = content.public_posts(&tenant, &find(q), &first).await.unwrap();
            assert_eq!(titles(&page), ["Đà Lạt mùa hoa"], "{q}");
        }
        for q in ["alat", "la", "mua ho", "lat hue", "%", "\"*"] {
            let page = content.public_posts(&tenant, &find(q), &first).await.unwrap();
            assert!(page.data.is_empty(), "{q}");
        }

        // Đăng lại với tiêu đề mới: từ cũ hết khớp, từ mới khớp.
        content
            .update(&tenant, &ada, dalat.id, fields("Sa Pa mây trắng"), false, None)
            .await
            .unwrap();
        content.publish(&tenant, &ada, dalat.id, None, None, false).await.unwrap();
        assert!(content.public_posts(&tenant, &find("lat"), &first).await.unwrap().data.is_empty());
        let page = content.public_posts(&tenant, &find("sapa"), &first).await.unwrap();
        assert!(page.data.is_empty(), "two words are not one");
        let page = content.public_posts(&tenant, &find("sa pa"), &first).await.unwrap();
        assert_eq!(titles(&page), ["Sa Pa mây trắng"]);

        // Gỡ: không còn trong chỉ mục.
        content.unpublish(&tenant, &ada, hue.id, None).await.unwrap();
        assert!(content.public_posts(&tenant, &find("hue"), &first).await.unwrap().data.is_empty());

        // Theo loại: không có trang nào mang các từ này.
        let query = WordQuery::parse("sa pa");
        let pages = Matching { kind: Some("page"), ..anywhere("en") };
        assert!(words::matching_ids(&tenant, pages, &query).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Cùng chữ ở hai khách trên cùng database: mỗi khách chỉ thấy bài của mình (chỉ mục đảo có `tenant_id`, handle của
/// kernel lọc cả câu ngoài lẫn subquery của từng từ).
#[tokio::test]
async fn moi_khach_chi_thay_bai_cua_minh() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let a = TenantContext::default_on(database.clone());
        let b = TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "b".to_owned(),
            "B".to_owned(),
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            database.clone(),
        );
        let ada = editor();
        let mut ids = Vec::new();
        for tenant in [&a, &b] {
            let who = ada.clone().in_tenant(tenant.id());
            let entry = content.create(tenant, &who, post("Phở bò Hà Nội")).await.unwrap();
            content.publish(tenant, &who, entry.id, None, None, false).await.unwrap();
            ids.push(entry.id);
        }
        let query = WordQuery::parse("pho ha noi");
        assert_eq!(words::matching_ids(&a, anywhere("en"), &query).await.unwrap(), [ids[0]]);
        assert_eq!(words::matching_ids(&b, anywhere("en"), &query).await.unwrap(), [ids[1]]);
        // Từ chỉ khách B có: khách A không thấy gì.
        let who = ada.clone().in_tenant(b.id());
        let only_b = content.create(&b, &who, post("Bánh xèo miền Tây")).await.unwrap();
        content.publish(&b, &who, only_b.id, None, None, false).await.unwrap();
        let query = WordQuery::parse("banh xeo");
        assert!(words::matching_ids(&a, anywhere("en"), &query).await.unwrap().is_empty());
        assert_eq!(words::matching_ids(&b, anywhere("en"), &query).await.unwrap(), [only_b.id]);
    })
    .await
    .unwrap();
}

/// Bài nháp (chưa đăng) và bài bị ẩn không khớp; `noindex` chỉ bị bỏ khi bên gọi xin (gợi ý tìm kiếm).
#[tokio::test]
async fn nhap_va_bai_bi_an_khong_khop() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        content.create(&tenant, &ada, post("Bún chả nháp")).await.unwrap();
        let hidden = content.create(&tenant, &ada, post("Bún chả bị ẩn")).await.unwrap();
        let quiet = content.create(&tenant, &ada, post("Bún chả noindex")).await.unwrap();
        for id in [hidden.id, quiet.id] {
            content.publish(&tenant, &ada, id, None, None, false).await.unwrap();
        }
        let now = autoxide_kernel::time::Timestamp::now();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Published>()
            .set(Published::RESTRICTED_AT, Some(now))
            .filter(Published::ENTRY_ID.eq(hidden.id))
            .exec()
            .await
            .unwrap();
        transaction
            .update::<Published>()
            .set(Published::NOINDEX, true)
            .filter(Published::ENTRY_ID.eq(quiet.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let query = WordQuery::parse("bun cha");
        assert_eq!(words::matching_ids(&tenant, anywhere("en"), &query).await.unwrap(), [quiet.id]);
        let indexable = Matching { indexable_only: true, ..anywhere("en") };
        assert!(words::matching_ids(&tenant, indexable, &query).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Website lọc ngay trong câu chạm chỉ mục: website A có một bài khớp cũ, website B (nhánh khác) có nhiều hơn
/// [`MATCH_CAP`] bài khớp mới hơn — A vẫn thấy bài của mình (lọc sau khi cắt trần thì A không thấy gì).
#[tokio::test]
async fn website_khac_nhieu_bai_khop_khong_lap_ket_qua() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let root = Site::whole(&tenant).lineage_ids();
        let (shop_a, shop_b) = (Uuid::now_v7(), Uuid::now_v7());
        let mine = content.create(&tenant, &ada, post("Phở gà cũ")).await.unwrap();
        content.publish(&tenant, &ada, mine.id, None, None, false).await.unwrap();
        // Bài của A ở nút A.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Published>()
            .set(Published::ORG_ID, Some(shop_a))
            .filter(Published::ENTRY_ID.eq(mine.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let template = published_row(&tenant, mine.id).await;
        // Hơn `MATCH_CAP` bài khớp mới hơn ở nút B (chép thẳng vào bảng: nhanh, như đã đăng).
        let newer = template.published_at + autoxide_kernel::time::Duration::from_hours(1);
        let rows: Vec<Published> = (0..MATCH_CAP + 50)
            .map(|n| Published {
                entry_id: Uuid::now_v7(),
                org_id: Some(shop_b),
                path: format!("/b/{n}"),
                slug: format!("b-{n}"),
                title: format!("Phở gà {n}"),
                published_at: newer,
                ..template.clone()
            })
            .collect();
        insert_published(&tenant, &rows).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        for row in &rows {
            words::write(&transaction, &tenant, row.entry_id, "en", "pho ga").await.unwrap();
        }
        transaction.commit().await.unwrap();

        let query = WordQuery::parse("pho ga");
        let site_a = [shop_a, root[0]];
        let on_a = Matching { site: Some(&site_a), ..anywhere("en") };
        assert_eq!(words::matching_ids(&tenant, on_a, &query).await.unwrap(), [mine.id]);
        let site_b = [shop_b, root[0]];
        let on_b = Matching { site: Some(&site_b), ..anywhere("en") };
        let found = words::matching_ids(&tenant, on_b, &query).await.unwrap();
        assert_eq!(found.len(), MATCH_CAP as usize);
        assert!(!found.contains(&mine.id));
    })
    .await
    .unwrap();
}

/// Tiền tố trên từ ngoài ASCII: khoảng `[w, w_next)` đúng với thứ tự byte trên cả hai database; tiền tố không khớp
/// từ khác chỉ chung vài ký tự đầu.
#[tokio::test]
async fn tien_to_voi_chu_ngoai_ascii() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let tokyo = content.create(&tenant, &ada, post("東京タワー の 夜景")).await.unwrap();
        let other = content.create(&tenant, &ada, post("東西 の 道")).await.unwrap();
        let late = content.create(&tenant, &ada, post("latte lau")).await.unwrap();
        for id in [tokyo.id, other.id, late.id] {
            content.publish(&tenant, &ada, id, None, None, false).await.unwrap();
        }
        let find = async |q: &str| {
            words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse(q)).await.unwrap()
        };
        assert_eq!(find("東京タ").await, [tokyo.id]);
        assert_eq!(find("lat").await, [late.id], "`lau` is not under the prefix `lat`");
        assert_eq!(find("lau").await, [late.id]);
        assert!(find("東京タワー夜").await.is_empty());
    })
    .await
    .unwrap();
}

/// Gấp dấu tiếng Việt: "ca phe" tìm thấy "Cà phê", và ngược lại; "đ" là "d".
#[tokio::test]
async fn tim_khong_dau_tieng_viet() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let coffee = content.create(&tenant, &ada, post("Cà phê trứng Hà Nội")).await.unwrap();
        let road = content.create(&tenant, &ada, post("Đường lên Đà Lạt")).await.unwrap();
        for id in [coffee.id, road.id] {
            content.publish(&tenant, &ada, id, None, None, false).await.unwrap();
        }
        for (q, expected) in [
            ("ca phe", coffee.id),
            ("CÀ PHÊ", coffee.id),
            ("cà phe trung", coffee.id),
            ("duong len da lat", road.id),
            ("đường", road.id),
        ] {
            let found =
                words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse(q)).await.unwrap();
            assert_eq!(found, [expected], "{q}");
        }
    })
    .await
    .unwrap();
}

/// Bài rất dài vẫn đăng được (chỉ mục có trần số từ và số byte mỗi bài) và vẫn
/// tìm được theo từ ở đầu bài.
#[tokio::test]
async fn bai_rat_dai_van_dang_va_tim_duoc() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        // Sát trần thân bài (512 KB JSON): chừng 10 000 từ khác nhau, dài — quá trần số từ và số byte của chỉ mục.
        let body: Vec<String> =
            (0..10_000).map(|n| format!("tu{n:0>5}{}", "y".repeat(38))).collect();
        let mut input = post("Bách khoa toàn thư");
        input.fields.body = Some(paragraph(&body.join(" ")));
        let entry = content.create(&tenant, &ada, input).await.unwrap();
        content.publish(&tenant, &ada, entry.id, None, None, false).await.unwrap();
        let found = words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse("bach khoa"))
            .await
            .unwrap();
        assert_eq!(found, [entry.id]);
    })
    .await
    .unwrap();
}

/// Lùi migration của `content` về ngay trước `m0036_word_index` rồi chạy lại tới cuối: `up` của nó chạy trên dữ liệu
/// đang có. `leftover`: trước khi chạy lại, để sót một bảng `content_published_words` (lần chạy cũ hỏng giữa chừng).
async fn rerun_word_index(database: &autoxide_kernel::database::Database, leftover: bool) {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    let all = crate::migration::all();
    let at = all.iter().position(|migration| migration.name() == "m0036_word_index").unwrap();
    let steps = u32::try_from(all.len() - at).unwrap();
    let migrator = Migrator::new(vec![ModuleMigrations::new("content", all)]).unwrap();
    migrator.down(database, "content", steps).await.unwrap();
    if leftover {
        let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        transaction
            .sql("CREATE TABLE content_published_words (tenant_id VARCHAR(36))")
            .execute()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }
    migrator.up(database).await.unwrap();
}

/// Migration `m0036_word_index` trên database đã có bài đăng: `down` rồi `up` (lần đầu chạy trên dữ liệu cũ) nạp lại
/// từ của mọi bài theo lô; chạy lại vẫn đúng.
#[tokio::test]
async fn migration_nap_lai_tu_cho_bai_cu() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let mut ids = Vec::new();
        for title in ["Phở bò tái", "Bún chả Hà Nội", "Bánh mì Hội An"] {
            let entry = content.create(&tenant, &ada, post(title)).await.unwrap();
            content.publish(&tenant, &ada, entry.id, None, None, false).await.unwrap();
            ids.push(entry.id);
        }
        let find = async |q: &str| {
            words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse(q)).await.unwrap()
        };
        for _ in 0..2 {
            rerun_word_index(&database, false).await;
            assert_eq!(find("ha noi").await, [ids[1]]);
            assert_eq!(find("hoi an").await, [ids[2]]);
        }
        // `up` trên bảng còn sót (một lần chạy cũ hỏng giữa chừng): dựng lại, không vấp "table already exists".
        rerun_word_index(&database, true).await;
        assert_eq!(find("ha noi").await, [ids[1]]);
        // Bài đăng sau migration vẫn vào chỉ mục (ghi cùng transaction với bản đăng).
        let late = content.create(&tenant, &ada, post("Cơm tấm Sài Gòn")).await.unwrap();
        content.publish(&tenant, &ada, late.id, None, None, false).await.unwrap();
        assert_eq!(find("com tam").await, [late.id]);
    })
    .await
    .unwrap();
}

/// Backfill trên nhiều bài nhiều từ: hơn một lô bài (200) và tổng tham số bind vượt xa trần của cả hai database nếu
/// dồn vào một câu (210 bài × 120 từ × 4 tham số ≈ 100 000).
#[tokio::test]
async fn migration_nap_nhieu_bai_nhieu_tu() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let mut last = None;
        for n in 0..210 {
            let body: Vec<String> = (0..120).map(|w| format!("bai{n}tu{w}")).collect();
            let mut input = post(&format!("Bai so {n}"));
            input.fields.body = Some(paragraph(&body.join(" ")));
            let entry = content.create(&tenant, &ada, input).await.unwrap();
            content.publish(&tenant, &ada, entry.id, None, None, false).await.unwrap();
            last = Some(entry.id);
        }
        rerun_word_index(&database, false).await;
        let found = words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse("bai209tu119"))
            .await
            .unwrap();
        assert_eq!(found, [last.unwrap()]);
        let all =
            words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse("so")).await.unwrap();
        assert_eq!(all.len(), 210, "every entry of every batch is indexed");
    })
    .await
    .unwrap();
}

/// Từ phổ biến (hơn [`TERM_ROWS_MAX`](words::TERM_ROWS_MAX) bài; test dùng trần nhỏ) không làm một câu đọc hết chỉ
/// mục, và kết quả vẫn là các bài mới nhất khớp mọi từ, qua cả ba đường đi: ít ứng viên (từ hiếm), nhiều ứng viên
/// (hơn `DIRECT_MAX`, duyệt bài mới nhất và kiểm trong bộ nhớ), mọi từ đều phổ biến nhưng chỉ cùng có ở bài cũ (duyệt
/// tới khi đủ, không cắt theo số bài đã duyệt). Lọc chuyên mục / tác giả trước khi cắt trần: bài cũ của tác giả vẫn
/// ra dù nhiều bài khớp mới hơn.
#[tokio::test]
async fn tu_pho_bien_khong_quet_het_chi_muc() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let seed = content.create(&tenant, &ada, post("Mẫu")).await.unwrap();
        content.publish(&tenant, &ada, seed.id, None, None, false).await.unwrap();
        let template = published_row(&tenant, seed.id).await;
        // Chép thẳng vào các bảng (nhanh, như đã đăng): mỗi bài một giây, bài sau mới hơn.
        let total = usize::try_from(words::TERM_ROWS_MAX).unwrap() + 20;
        let old = total - 10; // `pho` chỉ ở các bài cũ nhất này — vẫn là từ phổ biến.
        let ids: Vec<Uuid> = (0..total).map(|_| Uuid::now_v7()).collect();
        let rows: Vec<Published> = ids
            .iter()
            .enumerate()
            .map(|(n, id)| Published {
                entry_id: *id,
                path: format!("/p/{n}"),
                slug: format!("p-{n}"),
                title: format!("Bài {n}"),
                published_at: template.published_at
                    + autoxide_kernel::time::Duration::from_secs(i64::try_from(n).unwrap() + 1),
                ..template.clone()
            })
            .collect();
        insert_published(&tenant, &rows).await;
        // `ga` ở mọi bài, `pho` ở các bài cũ, `bun` ở các bài cũ nhất (nhiều hơn `DIRECT_MAX`), `hiem` ở ba bài.
        let rare = [ids[3], ids[1_000], ids[1_500]];
        let bun = words::DIRECT_MAX + 50;
        let mut index: Vec<words::IndexedWord> = Vec::new();
        for (n, id) in ids.iter().enumerate() {
            let mut row_words = vec!["ga"];
            if n < old {
                row_words.push("pho");
            }
            if n < bun {
                row_words.push("bun");
            }
            if rare.contains(id) {
                row_words.push("hiem");
            }
            for word in row_words {
                index.push(words::IndexedWord {
                    tenant_id: TenantKey::new(tenant.id()),
                    entry_id: *id,
                    word: word.to_owned(),
                    locale: "en".to_owned(),
                });
            }
        }
        let transaction = tenant.db().begin_write().await.unwrap();
        for chunk in index.chunks(words::INSERT_ROWS) {
            transaction.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let find = async |q: &str| {
            words::matching_ids(&tenant, anywhere("en"), &WordQuery::parse(q)).await.unwrap()
        };
        let cap = usize::try_from(MATCH_CAP).unwrap();

        // Từ hiếm cùng từ phổ biến: đúng ba bài, mới nhất trước.
        assert_eq!(find("pho hiem").await, [rare[2], rare[1], rare[0]]);
        assert_eq!(find("hiem ga pho").await, [rare[2], rare[1], rare[0]]);
        // Một từ phổ biến: `MATCH_CAP` bài mới nhất.
        let newest: Vec<Uuid> = ids.iter().rev().take(cap).copied().collect();
        assert_eq!(find("ga").await, newest);
        // Hai từ phổ biến chỉ cùng có ở bài cũ: vẫn là `MATCH_CAP` bài mới nhất khớp cả hai.
        let both: Vec<Uuid> = ids[..old].iter().rev().take(cap).copied().collect();
        assert_eq!(find("ga pho").await, both);
        // Nhiều ứng viên (`bun`, hơn `DIRECT_MAX`) cùng từ phổ biến: mọi bài có `bun`, mới nhất trước.
        let with_bun: Vec<Uuid> = ids[..bun].iter().rev().copied().collect();
        assert_eq!(find("ga bun").await, with_bun);
        assert_eq!(find("bun").await, with_bun);
        // Từ phổ biến cùng một từ không có ở bài nào: không có kết quả.
        assert!(find("pho khongco").await.is_empty());

        // Chuyên mục / tác giả lọc trước khi cắt trần: một bài cũ (ngoài `MATCH_CAP` bài mới nhất có `ga`).
        let (term, author) = (Uuid::now_v7(), Uuid::now_v7());
        let tagged = ids[5];
        let transaction = tenant.db().begin_write().await.unwrap();
        let key = TenantKey::new(tenant.id());
        let link = EntryTermRow { tenant_id: key, entry_id: tagged, term_id: term, sort_order: 0 };
        transaction.insert(link).exec().await.unwrap();
        let link =
            EntryAuthorRow { tenant_id: key, entry_id: tagged, author_id: author, sort_order: 0 };
        transaction.insert(link).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let filter = PostFilter {
            locale: "en".into(),
            site: Site::whole(&tenant).lineage_ids(),
            search: Some("ga".into()),
            ..Default::default()
        };
        let first = PageRequest::first(10, Order::Desc);
        for filter in [
            PostFilter { term_id: Some(term), ..filter.clone() },
            PostFilter { author_id: Some(author), ..filter.clone() },
        ] {
            let page = content.public_posts(&tenant, &filter, &first).await.unwrap();
            let found: Vec<Uuid> = page.data.iter().map(|row| row.entry_id).collect();
            assert_eq!(found, [tagged]);
        }
    })
    .await
    .unwrap();
}

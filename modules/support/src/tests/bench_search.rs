//! Đo ô tìm `q` của danh sách phiếu (chạy tay: `cargo test -p autoxide-support --lib
//! do_tim_phieu -- --ignored --nocapture`, thêm `TEST_DATABASE_URL` để đo Postgres).

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::tickets::TicketFilter;

/// Từ vựng ~3 000 âm tiết tiếng Việt, tần suất Zipf (như bài đo trong kernel).
fn vocabulary(next: &mut impl FnMut() -> u64) -> Vec<String> {
    const ONSETS: [&str; 22] = [
        "", "b", "c", "ch", "d", "đ", "g", "gi", "h", "kh", "l", "m", "n", "ng", "nh", "ph", "qu",
        "s", "t", "th", "tr", "v",
    ];
    const VOWELS: [[&str; 6]; 9] = [
        ["a", "à", "á", "ả", "ã", "ạ"],
        ["ă", "ằ", "ắ", "ẳ", "ẵ", "ặ"],
        ["ơ", "ờ", "ớ", "ở", "ỡ", "ợ"],
        ["ô", "ồ", "ố", "ổ", "ỗ", "ộ"],
        ["ư", "ừ", "ứ", "ử", "ữ", "ự"],
        ["i", "ì", "í", "ỉ", "ĩ", "ị"],
        ["ê", "ề", "ế", "ể", "ễ", "ệ"],
        ["u", "ù", "ú", "ủ", "ũ", "ụ"],
        ["o", "ò", "ó", "ỏ", "õ", "ọ"],
    ];
    const CODAS: [&str; 6] = ["", "n", "ng", "c", "t", "m"];
    let mut words = Vec::new();
    for onset in ONSETS {
        for vowel in VOWELS {
            for toned in vowel {
                for coda in CODAS {
                    words.push(format!("{onset}{toned}{coda}"));
                }
            }
        }
    }
    for index in (1..words.len()).rev() {
        let other = usize::try_from(next()).unwrap() % (index + 1);
        words.swap(index, other);
    }
    words.truncate(3000);
    words
}

/// Số phiếu nạp (đã đo 5 000 và 50 000: sửa hằng số này).
const ROWS: usize = 5000;

#[tokio::test]
#[ignore = "đo hiệu năng, chạy tay"]
async fn do_tim_phieu() {
    let rows = ROWS;
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let service = super::service_of(&app);
        let mut seed = 7u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed >> 33
        };
        let words = vocabulary(&mut next);
        let mut cumulative = Vec::new();
        let mut total = 0.0f64;
        for rank in 1..=words.len() {
            total += 1.0 / rank as f64;
            cumulative.push(total);
        }
        let mut word = || {
            let target = (next() as f64 / (1u64 << 31) as f64) * total;
            words[cumulative.partition_point(|value| *value < target).min(words.len() - 1)].clone()
        };
        let now = Timestamp::now();
        let started = std::time::Instant::now();
        let mut batch = Vec::new();
        for row in 0..rows {
            let subject: Vec<String> = (0..8).map(|_| word()).collect();
            let subject = subject.join(" ");
            let number = format!("T-{:06}", row + 1);
            batch.push(crate::entity::ticket::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: tenant.id().as_uuid(),
                search_key: crate::tickets::search_key(&number, &subject),
                number,
                requester_user_id: None,
                requester_email: Some("ada@example.com".into()),
                requester_phone: None,
                requester_name: "Ada".into(),
                locale: None,
                verified_at: None,
                token_hash: None,
                otp_hash: None,
                otp_expires_at: None,
                otp_attempts: 0,
                category: "question".into(),
                priority: "normal".into(),
                status: "open".into(),
                resolution: None,
                subject,
                channel: "web".into(),
                assignee_user_id: None,
                team_id: None,
                first_response_due_at: None,
                resolve_due_at: None,
                first_responded_at: None,
                sla_paused_at: None,
                sla_paused_minutes: 0,
                solved_at: None,
                closed_at: None,
                breached: false,
                case_id: None,
                dispute_id: None,
                follow_up_of: None,
                escalated_to_platform: false,
                satisfaction: None,
                satisfaction_note: None,
                auto_reply_paused: false,
                auto_replies_in_row: 0,
                last_message_at: now,
                reference: None,
                created_at: now,
                updated_at: now,
            });
            if batch.len() == 500 || row + 1 == rows {
                let transaction = tenant.db().begin_write().await.unwrap();
                transaction.insert_many(std::mem::take(&mut batch)).exec().await.unwrap();
                transaction.commit().await.unwrap();
            }
        }
        println!("nạp {rows}: {:?}", started.elapsed());
        {
            let sql = if test.url().starts_with("postgres") {
                "ANALYZE support_tickets"
            } else {
                "ANALYZE"
            };
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            write.sql(sql).execute().await.unwrap();
            write.commit().await.unwrap();
        }
        let agent = Principal::with_grants(
            Uuid::from_u128(1),
            [(
                "support.tickets.read".to_owned(),
                Grant::new(root_of(DEFAULT_TENANT), Scope::Tenant),
            )],
        );
        let queries = [
            ("2 từ phổ biến", format!("{} {}", words[0], words[1])),
            ("1 từ phổ biến", words[3].clone()),
            ("từ hạng 150", words[150].clone()),
            ("từ hiếm (2900)", words[2900].clone()),
            ("số phiếu", format!("T-{:06}", rows / 2)),
            ("không có", "zzzqqq".to_owned()),
        ];
        for (label, text) in queries {
            let filter = TicketFilter { q: Some(text.clone()), ..TicketFilter::default() };
            let page = PageRequest::first(20, Order::Desc);
            for _ in 0..6 {
                service.list(&tenant, &agent, &filter, &page).await.unwrap();
            }
            let mut times = Vec::new();
            let mut found = 0;
            for _ in 0..9 {
                let started = std::time::Instant::now();
                found = service.list(&tenant, &agent, &filter, &page).await.unwrap().data.len();
                times.push(started.elapsed());
            }
            times.sort();
            println!("{label:>16} {text:>14}: {found:>2} kết quả, trung vị {:?}", times[4]);
        }
    })
    .await
    .unwrap();
}

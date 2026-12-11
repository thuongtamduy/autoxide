// Đọc event theo lô (không giữ cả đợt trong bộ nhớ) và luật người nhận của event `to_recipient`, trên database thật
// (SQLite và Postgres).

use super::read::Window;
use super::*;
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::migration::{HelperTable, Migration, Migrator, ModuleMigrations, Plan, helper_tables};
use autoxide_testkit::TestDatabase;

#[test]
fn id_nho_nhat_cua_mot_thoi_diem() {
    let now = Timestamp::now();
    let id = Uuid::now_v7();
    let floor = lowest_id_at(now - SignedDuration::from_secs(1));
    assert!(floor < id);
    assert!(lowest_id_at(now + SignedDuration::from_secs(1)) > id);
    let at = time_of(id).unwrap();
    assert!((at - now).as_secs().abs() < 2);
}

#[test]
fn quen_id_cu_nhat_khi_vuot_tran() {
    let ids: Vec<Uuid> = (0..5u128).map(Uuid::from_u128).collect();
    let mut set: BTreeSet<Uuid> = ids.iter().copied().collect();
    forget_oldest(&mut set, 3);
    assert_eq!(set.into_iter().collect::<Vec<_>>(), ids[2..]);
}

// Mô tả dùng lại câu đã có bản dịch (`xtask check` đòi bản dịch cho mọi câu, kể cả ở file test riêng).
const READ: Permission = Permission::new("alpha.read", "Read notes.");

// Bảng event của một module test.
struct EventsTable(&'static str);

impl Migration for EventsTable {
    fn name(&self) -> &'static str {
        "m0001_events"
    }

    fn up(&self, plan: &mut Plan) {
        helper_tables(plan, self.0, &[HelperTable::Events]);
    }

    fn down(&self, _plan: &mut Plan) {}
}

// Database có bảng event của `alpha` và `beta`, cùng hub cho các event của chúng.
async fn setup(test: &TestDatabase) -> (TenantContext, StreamHub) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    let modules = ["alpha", "beta"]
        .map(|module| ModuleMigrations::new(module, vec![Box::new(EventsTable(module))]));
    Migrator::new(modules.into()).unwrap().up(&database).await.unwrap();
    let catalog = super::super::EventCatalog::new(vec![
        (
            "alpha",
            vec![
                super::super::EventInfo::new("alpha.created", "No action.").streamable(READ),
                super::super::EventInfo::new("alpha.for_you", "No action.").to_recipient(),
            ],
        ),
        ("beta", vec![super::super::EventInfo::new("beta.created", "No action.").streamable(READ)]),
    ])
    .unwrap();
    (TenantContext::default_on(database), StreamHub::new(StreamConfig::default(), &catalog))
}

// Một dòng event để chèn thẳng: (module, id, tên, cột người nhận, payload).
type Row = (&'static str, Uuid, &'static str, Option<Uuid>, serde_json::Value);

// Chèn các dòng (theo lô nhiều dòng một câu) vào bảng event của module mỗi dòng.
async fn insert(tenant: &TenantContext, rows: Vec<Row>) {
    let now = Timestamp::now();
    for module in ["alpha", "beta"] {
        let rows: Vec<&Row> = rows.iter().filter(|row| row.0 == module).collect();
        for chunk in rows.chunks(1000) {
            let mut insert = Query::insert();
            insert.into_table(Alias::new(table_name(module))).columns([
                "tenant_id",
                "id",
                "name",
                "recipient_user_id",
                "payload",
                "occurred_at",
                "attempts",
                "next_attempt_at",
            ]);
            for (_, id, name, recipient, payload) in chunk {
                insert
                    .values([
                        tenant.id().as_uuid().into(),
                        (*id).into(),
                        (*name).into(),
                        (*recipient).into(),
                        payload.to_string().into(),
                        now.into(),
                        0i32.into(),
                        now.into(),
                    ])
                    .unwrap();
            }
            tenant.database().write().execute(&insert).await.unwrap();
        }
    }
}

// `count` event, xen kẽ hai bảng (cứ ba event thì một của `beta`), ID tăng dần.
fn burst(count: usize) -> Vec<Row> {
    (0..count)
        .map(|index| {
            let (module, name) =
                if index % 3 == 2 { ("beta", "beta.created") } else { ("alpha", "alpha.created") };
            (module, Uuid::now_v7(), name, None, serde_json::json!({ "index": index }))
        })
        .collect()
}

// Mỗi lô đọc tối đa `PAGE` dòng mỗi bảng; nối các lô lại thì đủ mọi event của cả hai bảng, đúng thứ tự ID, không
// trùng - kể cả khi một bảng còn dòng mà bảng kia đã hết.
#[tokio::test]
async fn doc_theo_lo_du_va_dung_thu_tu() {
    TestDatabase::run(async |test| {
        let (tenant, hub) = setup(test).await;
        let rows = burst(2_100);
        let expected: Vec<Uuid> = rows.iter().map(|row| row.1).collect();
        insert(&tenant, rows).await;
        let names = hub.all_names();
        let window = Window {
            tenant: Some(tenant.id().as_uuid()),
            names: &names,
            from: Timestamp::now() - SignedDuration::from_mins(1),
            after: None,
            recipient: None,
        };
        let mut seen = Vec::new();
        let mut cursor = None;
        let mut batches = 0;
        loop {
            let batch = hub.read_batch(tenant.database(), &window, cursor).await.unwrap();
            batches += 1;
            assert!(batch.events.len() <= 2 * PAGE as usize, "{}", batch.events.len());
            seen.extend(batch.events.iter().map(|event| event.id));
            match batch.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(seen, expected);
        assert!(batches >= 3, "{batches}");
    })
    .await
    .unwrap();
}

// Số event phát ra (kể cả phần bộ nhận đã bị vượt: `Lagged(n)`), rồi xả bộ nhận.
fn drain(receiver: &mut broadcast::Receiver<Arc<StreamedEvent>>) -> (usize, Vec<Uuid>) {
    let mut count = 0;
    let mut ids = Vec::new();
    loop {
        match receiver.try_recv() {
            Ok(event) => {
                count += 1;
                ids.push(event.id);
            }
            Err(broadcast::error::TryRecvError::Lagged(skipped)) => count += skipped as usize,
            Err(_) => return (count, ids),
        }
    }
}

// Một đợt lớn hơn `POLL_MAX`: mỗi lượt hỏi vòng đọc tối đa `POLL_MAX` event (bộ nhớ không theo cỡ đợt), báo còn việc,
// lượt sau đọc tiếp đúng chỗ; cộng lại đủ cả đợt, không event nào phát hai lần, và lượt đọc lại khoảng `GRACE` không
// phát lại gì.
#[tokio::test]
async fn hoi_vong_doc_dot_lon_tung_phan() {
    TestDatabase::run(async |test| {
        let (tenant, hub) = setup(test).await;
        let _source = hub.attach(&tenant);
        let mut receiver = hub.0.sender.subscribe();
        assert!(!hub.poll_once().await.unwrap());
        let total = 2 * POLL_MAX + 1_500;
        let rows = burst(total);
        let last = rows.last().unwrap().1;
        insert(&tenant, rows).await;

        let mut rounds = Vec::new();
        let mut last_seen = None;
        loop {
            let more = hub.poll_once().await.unwrap();
            let (count, ids) = drain(&mut receiver);
            // Dừng sau lô chạm `POLL_MAX`: vượt tối đa một lô (`PAGE` mỗi bảng, ở đây hai bảng).
            assert!(count <= POLL_MAX + 2 * PAGE as usize, "one round sent {count}");
            rounds.push(count);
            last_seen = ids.last().copied().or(last_seen);
            assert!(lock(&hub.0.sources).values().all(|source| source.seen.len() <= SEEN_MAX));
            if !more {
                break;
            }
        }
        assert_eq!(rounds.iter().sum::<usize>(), total, "{rounds:?}");
        assert!(rounds.len() >= 3, "{rounds:?}");
        assert!(rounds[..rounds.len() - 1].iter().all(|count| *count >= POLL_MAX), "{rounds:?}");
        assert_eq!(last_seen, Some(last));
        // Lượt sau đọc lại khoảng `GRACE` (cả đợt vừa ghi): không phát lại.
        while hub.poll_once().await.unwrap() {}
        assert_eq!(drain(&mut receiver).0, 0);
        // Event mới sau đợt vẫn tới.
        let after = burst(1);
        let id = after[0].1;
        insert(&tenant, after).await;
        while hub.poll_once().await.unwrap() {}
        assert_eq!(drain(&mut receiver).1, [id]);
    })
    .await
    .unwrap();
}

// Event `to_recipient`: chỉ tới người được nêu khi cột `recipient_user_id` và `recipient` của payload trùng nhau; cột
// NULL (dòng cũ, chèn không qua Outbox) hay hai bên vênh nhau thì không ai nhận - cả bản phát (đọc mọi dòng) lẫn bản
// đọc bù (lọc theo cột).
#[tokio::test]
async fn nguoi_nhan_phai_khop_cot_va_payload() {
    TestDatabase::run(async |test| {
        let (tenant, hub) = setup(test).await;
        let (ada, bob) = (Uuid::from_u128(0xada), Uuid::from_u128(0xb0b));
        let for_ada = serde_json::json!({ "recipient": ada.to_string() });
        let rows: Vec<Row> = vec![
            ("alpha", Uuid::now_v7(), "alpha.for_you", None, for_ada.clone()),
            ("alpha", Uuid::now_v7(), "alpha.for_you", Some(bob), for_ada.clone()),
            ("alpha", Uuid::now_v7(), "alpha.for_you", Some(ada), serde_json::json!({})),
            ("alpha", Uuid::now_v7(), "alpha.for_you", Some(ada), for_ada),
        ];
        let good = rows[3].1;
        insert(&tenant, rows).await;
        let names = ["alpha.for_you"];
        let read = async |recipient| {
            let window = Window {
                tenant: Some(tenant.id().as_uuid()),
                names: &names,
                from: Timestamp::now() - SignedDuration::from_mins(1),
                after: None,
                recipient,
            };
            hub.read_batch(tenant.database(), &window, None).await.unwrap().events
        };
        // Bản phát: đọc mọi dòng, chỉ dòng khớp có người nhận.
        let all = read(None).await;
        assert_eq!(all.len(), 4);
        for event in &all {
            let expected = if event.id == good { vec![ada] } else { Vec::new() };
            assert_eq!(event.audience, expected, "{}", event.id);
            assert!(event.payload.get("recipient").is_none());
        }
        // Đọc bù của ada: lọc theo cột, vẫn bỏ dòng vênh.
        let theirs: Vec<(Uuid, Vec<Uuid>)> =
            read(Some(ada)).await.into_iter().map(|event| (event.id, event.audience)).collect();
        assert_eq!(theirs.len(), 2);
        assert!(theirs.contains(&(good, vec![ada])));
        assert!(theirs.iter().all(|(id, audience)| *id == good || audience.is_empty()));
        // Đọc bù của bob: dòng có cột là bob nhưng payload nêu ada - không tới bob.
        let bobs = read(Some(bob)).await;
        assert_eq!(bobs.len(), 1);
        assert!(bobs[0].audience.is_empty());
    })
    .await
    .unwrap();
}

// Event commit muộn trong lúc đọc dở một đợt lớn (con trỏ đã vượt chỗ của nó): tới ngay ở lượt kế, không phải đợi
// đọc xong cả đợt - client nối lại sau các event mới hơn vẫn không lỡ nó.
#[tokio::test]
async fn event_commit_muon_giua_dot_lon_toi_o_luot_ke() {
    TestDatabase::run(async |test| {
        let (tenant, hub) = setup(test).await;
        let _source = hub.attach(&tenant);
        // Đồng hồ giả: lượt hỏi vòng cách nhau 1 giây dù chèn dữ liệu trên máy chậm lâu bao nhiêu.
        let start = Timestamp::now();
        assert!(!hub.poll_at(start).await.unwrap());
        let broadcast = |id| lock(&hub.0.sources).values().any(|source| source.seen.contains(&id));
        // ID của event muộn có trước cả đợt (ghi trước), nhưng commit sau lượt đầu.
        let late = burst(1);
        let late_id = late[0].1;
        insert(&tenant, burst(3 * POLL_MAX)).await;
        let first = start + SignedDuration::from_secs(1);
        assert!(hub.poll_at(first).await.unwrap(), "the first round stops at the cap");
        insert(&tenant, late).await;
        assert!(!broadcast(late_id));
        // Bộ phát chỉ giữ 4096 event gần nhất: xem ID đã phát ở danh sách `seen` của hub.
        let second = first + SignedDuration::from_secs(1);
        assert!(hub.poll_at(second).await.unwrap(), "the burst is not read through yet");
        assert!(broadcast(late_id), "the late event comes in the next round");
    })
    .await
    .unwrap();
}

// UUIDv7 ở thời điểm `at` (đồng hồ giả của test).
fn id_at(at: Timestamp) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap();
    let (seconds, nanos) = (millis / 1000, u32::try_from(millis % 1000).unwrap() * 1_000_000);
    Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, nanos))
}

// Đồng hồ giả, không ngủ: chèn một đợt `total` event (ID ngay sau `start`), rồi chạy các lượt hỏi vòng - lượt thứ i
// muộn hơn lượt trước `steps[i].0` giây (âm: đồng hồ máy lùi) và báo còn việc đúng `steps[i].1` (đúng đường đọc định
// thử). Mỗi event của đợt phát đúng một lần; event mới sau đó tới đúng một lần, kể cả qua một lượt chậm.
async fn hoi_vong_theo_nhip(test: &TestDatabase, total: usize, steps: &[(i64, bool)]) {
    let (tenant, hub) = setup(test).await;
    let _source = hub.attach(&tenant);
    let mut receiver = hub.0.sender.subscribe();
    let start = Timestamp::now();
    assert!(!hub.poll_at(start).await.unwrap());
    insert(&tenant, burst(total)).await;
    let (mut at, mut latest) = (start, start);
    let mut sent = 0;
    for (round, (step, more)) in steps.iter().enumerate() {
        at = at + SignedDuration::from_secs(*step);
        latest = Ord::max(latest, at);
        assert_eq!(hub.poll_at(at).await.unwrap(), *more, "round {round} of {steps:?}");
        sent += drain(&mut receiver).0;
    }
    assert_eq!(sent, total, "{steps:?}");
    let id = id_at(latest);
    insert(&tenant, vec![("alpha", id, "alpha.created", None, serde_json::json!({}))]).await;
    for step in [1, 7, 1] {
        at = at + SignedDuration::from_secs(step);
        assert!(!hub.poll_at(at).await.unwrap());
    }
    assert_eq!(drain(&mut receiver).1, [id], "{steps:?}");
}

// Lỗi CI cũ: đọc hết đợt, lượt đọc lại khoảng `GRACE` chạm trần, rồi một lượt chậm hơn `GRACE` - bản cũ phát lại phần
// còn lại của đợt.
#[tokio::test]
async fn hoi_vong_cham_sau_khi_doc_het_dot_khong_phat_trung() {
    TestDatabase::run(async |test| {
        let steps =
            [(1, true), (1, true), (1, false), (1, false), (7, false), (1, false), (1, false)];
        hoi_vong_theo_nhip(test, 2 * POLL_MAX + 1_500, &steps).await;
    })
    .await
    .unwrap();
}

// Đợt dài đọc qua nhiều lượt chậm: lượt còn chạm trần khi mốc đã đọc nằm dưới sàn `GRACE` (đọc tiếp sau mốc).
#[tokio::test]
async fn hoi_vong_cham_giua_dot_dai_khong_sot_khong_trung() {
    TestDatabase::run(async |test| {
        let steps =
            [(1, true), (7, true), (7, true), (7, false), (1, false), (2, false), (6, false)];
        hoi_vong_theo_nhip(test, 3 * POLL_MAX + 1_500, &steps).await;
    })
    .await
    .unwrap();
}

// Đồng hồ máy lùi sau khi `seen` đã dọn: sàn đọc lại không tụt theo, không phát lại.
#[tokio::test]
async fn dong_ho_lui_khong_phat_lai() {
    TestDatabase::run(async |test| {
        let steps =
            [(1, true), (1, true), (1, false), (7, false), (-6, false), (1, false), (1, false)];
        hoi_vong_theo_nhip(test, 2 * POLL_MAX + 1_500, &steps).await;
    })
    .await
    .unwrap();
}

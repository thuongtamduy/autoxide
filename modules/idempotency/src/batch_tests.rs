//! Test của `batch.rs`: nhiều việc chung một transaction vẫn trả đúng kết quả cho từng người, lô hỏng thì làm lại từng
//! việc, key giữ cho người đã đi thì được bỏ. Chạy trên cả hai database.

use std::sync::Arc;

use super::*;
use crate::store::Store;
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore};
use autoxide_testkit::{TestApp, TestDatabase};

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test).module(crate::module()).build().await.unwrap()
}

fn soon() -> Timestamp {
    Timestamp::now() + autoxide_kernel::time::Duration::from_secs(60)
}

fn begin(key: &str) -> Work {
    Work::Begin {
        scope: "s".to_owned(),
        key: key.to_owned(),
        fingerprint: "f".to_owned(),
        locked_until: soon(),
    }
}

/// Dựng một lô có người chờ từng việc; trả lô và các đầu nhận kết quả.
#[allow(clippy::type_complexity)]
fn jobs(
    tenant: &TenantContext,
    works: Vec<Work>,
) -> (Vec<Job>, Vec<oneshot::Receiver<Result<Done, Error>>>) {
    works
        .into_iter()
        .map(|work| {
            let (reply, answer) = oneshot::channel();
            (Job { tenant: tenant.clone(), work, reply: Some(reply) }, answer)
        })
        .unzip()
}

async fn answers(answers: Vec<oneshot::Receiver<Result<Done, Error>>>) -> Vec<Result<Done, Error>> {
    let mut results = Vec::new();
    for answer in answers {
        results.push(answer.await.unwrap());
    }
    results
}

/// Một lô (một transaction) có hai việc cùng key: việc sau thấy dòng việc trước vừa chèn, như hai transaction nối
/// tiếp; kết quả về đúng người dù thứ tự ghi trong lô khác thứ tự xếp hàng.
#[tokio::test]
async fn mot_lo_cung_key_viec_sau_thay_viec_truoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (batch, receivers) =
            jobs(&tenant, vec![begin("b"), begin("a"), begin("b"), begin("c")]);
        assert!(run(batch).await.is_empty());
        let results = answers(receivers).await;
        let ids: Vec<Option<Uuid>> = results
            .iter()
            .map(|result| match result {
                Ok(Done::Begin(Claim::Started(id))) => Some(*id),
                Ok(Done::Begin(Claim::InProgress)) => None,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        // Mỗi key một lần chạy; việc thứ hai của "b" nhận "đang chạy".
        assert!(ids[0].is_some() && ids[1].is_some() && ids[3].is_some(), "{ids:?}");
        assert!(ids[2].is_none(), "{ids:?}");

        // Lưu kết quả của "a" và "b" trong cùng một lô với một lần giữ chỗ "a" nữa: mỗi người nhận đúng phần mình.
        let (Some(b), Some(a)) = (ids[0], ids[1]) else { unreachable!() };
        let response = |body: &str| StoredResponse::new(201, vec![], body.as_bytes().to_vec());
        let (batch, receivers) = jobs(
            &tenant,
            vec![
                Work::Complete { id: b, response: response("b") },
                Work::Abandon { id: ids[3].unwrap() },
                Work::Complete { id: a, response: response("a") },
            ],
        );
        run(batch).await;
        for result in answers(receivers).await {
            assert!(matches!(result, Ok(Done::Changed(true))), "{result:?}");
        }
        let store = Store::default();
        for key in ["a", "b"] {
            let replay = store.begin(&tenant, "s", key, "f", soon()).await.unwrap();
            assert_eq!(replay, Begin::Replay(response(key)));
        }
        // "c" đã bỏ: gửi lại là chạy.
        assert!(matches!(
            store.begin(&tenant, "s", "c", "f", soon()).await.unwrap(),
            Begin::Started { .. }
        ));
    })
    .await
    .unwrap();
}

/// Một việc làm hỏng transaction của lô: lô rollback, mọi việc khác được làm lại riêng và vẫn thành công; việc hỏng
/// nhận lỗi của chính nó.
#[tokio::test]
async fn lo_hong_thi_lam_lai_tung_viec() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (batch, receivers) =
            jobs(&tenant, vec![begin("x"), Work::Fail, begin("x"), begin("y")]);
        run(batch).await;
        let results = answers(receivers).await;
        assert!(matches!(results[0], Ok(Done::Begin(Claim::Started(_)))), "{results:?}");
        assert!(results[1].is_err(), "{results:?}");
        assert!(matches!(results[2], Ok(Done::Begin(Claim::InProgress))), "{results:?}");
        assert!(matches!(results[3], Ok(Done::Begin(Claim::Started(_)))), "{results:?}");
        // Mỗi key đúng một dòng: lần ghi của lô hỏng không còn lại gì.
        let rows = tenant.db().read().find::<Row>().all().await.unwrap();
        assert_eq!(rows.len(), 2);
    })
    .await
    .unwrap();
}

/// Người gửi `begin` đã đi (client ngắt kết nối) khi key được giữ cho họ: task tự bỏ key, gửi lại không bị 409 tới
/// hết khoá.
#[tokio::test]
async fn nguoi_gui_da_di_thi_bo_key() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let batcher = Batcher::default();
        batcher.enqueue_orphan(&tenant, begin("gone"));
        for _ in 0..500 {
            if batcher.idle() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(batcher.idle());
        assert!(tenant.db().read().find::<Row>().all().await.unwrap().is_empty());
        let again = Store::default().begin(&tenant, "s", "gone", "f", soon()).await.unwrap();
        assert!(matches!(again, Begin::Started { .. }), "{again:?}");
    })
    .await
    .unwrap();
}

/// Nhiều request đồng thời qua một kho (nhiều việc chung lô): mỗi key đúng một lần chạy, mọi lần gửi trùng nhận "đang
/// chạy", rồi mỗi key phát lại đúng kết quả của chính nó.
#[tokio::test]
async fn dong_thoi_nhieu_key_moi_key_dung_ket_qua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let store = Arc::new(Store::default());
        let keys: Vec<String> = (0..24).map(|index| format!("k{index}")).collect();
        // Mỗi key gửi hai lần cùng lúc.
        let tasks: Vec<_> = keys
            .iter()
            .chain(keys.iter())
            .map(|key| {
                let (store, tenant, key) = (store.clone(), tenant.clone(), key.clone());
                tokio::spawn(async move {
                    let begin = store.begin(&tenant, "s", &key, "f", soon()).await.unwrap();
                    (key, begin)
                })
            })
            .collect();
        let mut started = Vec::new();
        for task in tasks {
            match task.await.unwrap() {
                (key, Begin::Started { id }) => started.push((key, id)),
                (_, Begin::InProgress) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        started.sort();
        let mut unique: Vec<&String> = started.iter().map(|(key, _)| key).collect();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "{started:?}");
        assert_eq!(started.len(), keys.len(), "{started:?}");

        let saves: Vec<_> = started
            .into_iter()
            .map(|(key, id)| {
                let (store, tenant) = (store.clone(), tenant.clone());
                tokio::spawn(async move {
                    let response = StoredResponse::new(201, vec![], key.into_bytes());
                    store.complete(&tenant, id, response).await.unwrap()
                })
            })
            .collect();
        for save in saves {
            assert!(save.await.unwrap());
        }
        let replays: Vec<_> = keys
            .iter()
            .map(|key| {
                let (store, tenant, key) = (store.clone(), tenant.clone(), key.clone());
                tokio::spawn(async move {
                    let replay = store.begin(&tenant, "s", &key, "f", soon()).await.unwrap();
                    (key, replay)
                })
            })
            .collect();
        for replay in replays {
            let (key, replay) = replay.await.unwrap();
            assert_eq!(replay, Begin::Replay(StoredResponse::new(201, vec![], key.into_bytes())));
        }
    })
    .await
    .unwrap();
}

/// Đặt cột thời gian `column` của mọi dòng của khách về một giây trước (giả lập quá hạn khoá / hết hạn giữ).
async fn expire(tenant: &TenantContext, column: autoxide_kernel::db::Col<Row, Timestamp>) {
    let transaction = tenant.db().begin_write().await.unwrap();
    let past = Timestamp::now() - autoxide_kernel::time::Duration::from_secs(1);
    transaction.update::<Row>().set(column, past).exec().await.unwrap();
    transaction.commit().await.unwrap();
}

fn started(result: &Result<Done, Error>) -> Option<Uuid> {
    match result {
        Ok(Done::Begin(Claim::Started(id))) => Some(*id),
        Ok(Done::Begin(Claim::InProgress)) => None,
        other => panic!("unexpected {other:?}"),
    }
}

/// Trong một lô nhiều việc: khoá hết hạn thì đúng một việc nhận lại key (với `id` mới), lần lưu muộn của lần chạy cũ
/// cùng lô không đè gì; key hết hạn giữ thì xoá rồi chèn lại trong cùng transaction, việc sau cùng key nhận "đang chạy".
#[tokio::test]
async fn mot_lo_nhan_lai_khoa_het_han_va_key_het_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (batch, receivers) = jobs(&tenant, vec![begin("k")]);
        run(batch).await;
        let old = started(&answers(receivers).await[0]).unwrap();

        expire(&tenant, Row::LOCKED_UNTIL).await;
        let late = StoredResponse::new(201, vec![], b"old".to_vec());
        let (batch, receivers) =
            jobs(&tenant, vec![begin("k"), begin("k"), Work::Complete { id: old, response: late }]);
        run(batch).await;
        let results = answers(receivers).await;
        // Lưu đứng trước giữ chỗ trong lô: lần chạy cũ lưu kịp trước khi ai nhận lại — mọi lần gửi lại nhận kết quả đó.
        assert!(matches!(results[2], Ok(Done::Changed(true))), "{results:?}");
        for result in &results[..2] {
            assert!(matches!(result, Ok(Done::Begin(Claim::Stored(_)))), "{results:?}");
        }

        // Khoá hết hạn, không lần lưu nào: một việc nhận lại với `id` mới, lần lưu muộn theo `id` cũ bị rào.
        let (batch, receivers) = jobs(&tenant, vec![begin("t")]);
        run(batch).await;
        let first = started(&answers(receivers).await[0]).unwrap();
        expire(&tenant, Row::LOCKED_UNTIL).await;
        let (batch, receivers) = jobs(&tenant, vec![begin("t"), begin("t")]);
        run(batch).await;
        let results = answers(receivers).await;
        let taken: Vec<Uuid> = results.iter().filter_map(started).collect();
        assert_eq!(taken.len(), 1, "{results:?}");
        assert_ne!(taken[0], first);
        let late = StoredResponse::new(201, vec![], b"late".to_vec());
        let (batch, receivers) = jobs(
            &tenant,
            vec![Work::Complete { id: first, response: late }, Work::Abandon { id: first }],
        );
        run(batch).await;
        for result in answers(receivers).await {
            assert!(matches!(result, Ok(Done::Changed(false))), "{result:?}");
        }

        // Hết hạn giữ: dòng cũ bị xoá và chèn lại trong cùng lô; việc thứ hai cùng key thấy dòng mới.
        expire(&tenant, Row::EXPIRES_AT).await;
        let mut other = begin("t");
        if let Work::Begin { fingerprint, .. } = &mut other {
            *fingerprint = "g".to_owned();
        }
        let (batch, receivers) = jobs(&tenant, vec![other.clone(), other]);
        run(batch).await;
        let results = answers(receivers).await;
        let fresh = started(&results[0]).unwrap();
        assert_ne!(fresh, taken[0]);
        assert!(started(&results[1]).is_none(), "{results:?}");
    })
    .await
    .unwrap();
}

/// Lời gọi `begin` bị huỷ giữa chừng (client ngắt kết nối) sau khi key đã giữ cho nó: key được bỏ.
#[tokio::test]
async fn loi_goi_bi_huy_thi_bo_key() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let batcher = Batcher::default();
        for round in 0..20 {
            let key = format!("cut{round}");
            // Huỷ ở các thời điểm khác nhau: trước khi lô chạy, trong khi chạy, sau khi kết quả đã gửi mà chưa đọc.
            let waited = std::time::Duration::from_micros(round * 250);
            let _ = tokio::time::timeout(waited, batcher.submit(&tenant, begin(&key))).await;
            for _ in 0..500 {
                if batcher.idle() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            assert!(batcher.idle());
            // Hoặc lời gọi đã xong (key thuộc nó), hoặc key đã được bỏ: không bao giờ kẹt "đang chạy" không chủ.
            let rows = tenant.db().read_latest().find::<Row>().all().await.unwrap();
            let again = Store::default().begin(&tenant, "s", &key, "f", soon()).await.unwrap();
            let kept = rows.iter().any(|row| row.key == key);
            assert!(kept || matches!(again, Begin::Started { .. }), "{again:?}");
        }
    })
    .await
    .unwrap();
}

/// Khe hẹp nhất: kết quả "đã giữ key" đã gửi tới lời gọi, rồi lời gọi bị huỷ trước khi đọc. Key vẫn được bỏ.
#[tokio::test]
async fn ket_qua_toi_roi_moi_huy_van_bo_key() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let batcher = Batcher::default();
        let (reply, answer) = oneshot::channel();
        run(vec![Job { tenant: tenant.clone(), work: begin("late"), reply: Some(reply) }]).await;
        assert_eq!(tenant.db().read_latest().find::<Row>().count().await.unwrap(), 1);
        // Như future của `submit` bị huỷ đúng lúc này.
        drop(Waiting { batcher: &batcher, tenant: &tenant, answer, finished: false });
        for _ in 0..500 {
            if batcher.idle() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(tenant.db().read_latest().find::<Row>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

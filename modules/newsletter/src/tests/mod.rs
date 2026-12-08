//! Test của service `newsletter` (chạy trên SQLite và Postgres qua `TestDatabase::run`).
//!
//! - `subscribe.rs`: đăng ký công khai (chống spam hai pha, cùng câu trả lời, đồng thời), xác
//!   nhận, giới hạn mail xác nhận, event không mang email.
//! - `sending.rs`: gửi chiến dịch (không gửi trùng khi chạy lại / song song, tạm dừng rồi tiếp
//!   tục, người bị chặn không nhận, giới hạn thư quảng cáo, header `List-Unsubscribe`), huỷ một
//!   chạm, trang lựa chọn, bounce, hẹn giờ.
//! - `admin.rs`: danh sách, nhập, xuất / xoá theo email, dọn dẹp, bài mới, tài khoản bị xoá.

mod admin;
mod consents;
mod dormant;
mod sending;
mod subscribe;
mod sweep;

use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::net::IpAddr;

use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use serde_json::Value;
use uuid::Uuid;

use crate::audience::lists::{List, ListInput};
use crate::audience::subscribers::{ImportInput, ImportPerson};
use crate::campaigns::sending::{PREPARE, PrepareJob, SEND, SendJob};
use crate::campaigns::{Action, Campaign, CampaignInput};
use crate::entity::{SubscriberRow, SubscriptionRow};
use crate::public::{SCOPE, SUBSCRIBE, SubscribeJob, SubscribeRequest};
use crate::testing::{FakeMailer, Harness, admin};
use crate::text::Localized;

pub(crate) fn visitor(ip: &str) -> ClientInfo {
    ClientInfo::from_ip(ip.parse::<IpAddr>().unwrap())
}

/// Tạo danh sách công khai `key`.
pub(crate) async fn list(h: &Harness, key: &str, double_opt_in: bool) -> List {
    let input = ListInput {
        key: Some(key.to_owned()),
        name: Some(Localized { en: Some(format!("{key} news")), vi: Some(format!("Tin {key}")) }),
        double_opt_in: Some(double_opt_in),
        public: Some(true),
        ..ListInput::default()
    };
    h.service.create_list(&h.tenant, &admin(), input).await.unwrap()
}

pub(crate) async fn form_token(h: &Harness) -> String {
    h.service.guard.issue(&h.tenant, SCOPE).await.unwrap().token
}

/// Đăng ký `email` vào `lists` như người lạ, với token mới.
pub(crate) async fn subscribe(
    h: &Harness,
    email: &str,
    lists: &[&str],
    ip: &str,
) -> Result<(), Error> {
    let request = SubscribeRequest {
        email: Some(email.to_owned()),
        lists: lists.iter().map(|key| (*key).to_owned()).collect(),
        consent_text: Some("Send me the newsletter.".to_owned()),
        form_token: Some(form_token(h).await),
        ..SubscribeRequest::default()
    };
    h.service.subscribe(&h.tenant, None, &visitor(ip), request).await?;
    store_subscriptions(h).await;
    Ok(())
}

/// Chạy mọi job đăng ký đang chờ (như worker), theo thứ tự xếp hàng. Trả số job đã chạy.
pub(crate) async fn store_subscriptions(h: &Harness) -> usize {
    let mut ran = 0;
    loop {
        let rows = autoxide_testkit::all_tenants(&h.database)
            .read()
            .sql(
                "SELECT id, payload FROM newsletter_jobs WHERE kind = :kind \
                 AND completed_at IS NULL ORDER BY id LIMIT 1",
            )
            .bind("kind", SUBSCRIBE.to_owned())
            .all::<(Uuid, String)>()
            .await
            .unwrap();
        let Some((id, payload)) = rows.into_iter().next() else {
            return ran;
        };
        let job: SubscribeJob = serde_json::from_str(&payload).unwrap();
        h.service.apply_subscription(&h.tenant, &job).await.unwrap();
        complete_job(&h.database, id).await;
        ran += 1;
    }
}

/// Đánh dấu job `id` đã xong.
async fn complete_job(database: &Database, id: Uuid) {
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    transaction
        .sql("UPDATE newsletter_jobs SET completed_at = :now WHERE id = :id")
        .bind("now", Timestamp::now())
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Nhập `emails` vào danh sách `list_id` (đã xác nhận).
pub(crate) async fn import(h: &Harness, list_id: Uuid, emails: &[String]) {
    let input = ImportInput {
        people: emails
            .iter()
            .map(|email| ImportPerson { email: email.clone(), ..ImportPerson::default() })
            .collect(),
        list_ids: vec![list_id],
        consent_source: Some("test".to_owned()),
        ..ImportInput::default()
    };
    h.service.import_subscribers(&h.tenant, &admin(), input).await.unwrap();
}

pub(crate) fn emails(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{prefix}{index:03}@example.com")).collect()
}

/// Chiến dịch nháp cho danh sách `list_id`.
pub(crate) async fn campaign(h: &Harness, list_id: Uuid, advertising: bool) -> Campaign {
    let input = CampaignInput {
        list_id: Some(list_id),
        subject: Some("Hello".to_owned()),
        body_text: Some("News of the week.".to_owned()),
        body_html: Some(Some("<p>News of the week.</p>".to_owned())),
        advertising: Some(advertising),
        ..CampaignInput::default()
    };
    h.service.create_campaign(&h.tenant, &admin(), input).await.unwrap()
}

/// Gửi chiến dịch `id` (phiên bản bất kỳ).
pub(crate) async fn send(h: &Harness, id: Uuid) -> Campaign {
    h.service.change_state(&h.tenant, &admin(), id, Action::Send, None).await.unwrap()
}

/// Một job chưa chạy của module (bỏ qua `run_at` nếu `any_time`).
pub(crate) async fn next_job(database: &Database, any_time: bool) -> Option<(Uuid, String, Value)> {
    let due = if any_time { "" } else { "AND run_at <= :now " };
    // Như worker thật (nhận job trong transaction ghi): thấy job vừa thêm kể cả khi bản đọc bị đóng băng.
    let all = autoxide_testkit::all_tenants(database);
    let read = all.read_latest();
    let select = read.sql(&format!(
        "SELECT id, kind, payload FROM newsletter_jobs WHERE completed_at IS NULL {due}\
         ORDER BY run_at, id LIMIT 1"
    ));
    let select = if any_time { select } else { select.bind("now", Timestamp::now()) };
    let (id, kind, payload) =
        select.all::<(Uuid, String, String)>().await.unwrap().into_iter().next()?;
    Some((id, kind, serde_json::from_str(&payload).unwrap()))
}

/// Chạy một job như worker (không có lease): theo loại, rồi đánh dấu xong.
pub(crate) async fn run_job(harness: &Harness, any_time: bool) -> Option<String> {
    let (id, kind, payload) = next_job(&harness.database, any_time).await?;
    match kind.as_str() {
        PREPARE => {
            let job: PrepareJob = serde_json::from_value(payload).unwrap();
            harness.service.prepare(&harness.tenant, &job).await.unwrap();
        }
        SEND => {
            let job: SendJob = serde_json::from_value(payload).unwrap();
            harness.service.send_batch(&harness.tenant, &job).await.unwrap();
        }
        SUBSCRIBE => {
            let job: SubscribeJob = serde_json::from_value(payload).unwrap();
            harness.service.apply_subscription(&harness.tenant, &job).await.unwrap();
        }
        _ => {}
    }
    complete_job(&harness.database, id).await;
    Some(kind)
}

/// Số job loại `kind` chưa chạy của module.
pub(crate) async fn next_jobs(database: &Database, kind: &str) -> usize {
    let rows = autoxide_testkit::all_tenants(database)
        .read_latest()
        .sql("SELECT COUNT(id) FROM newsletter_jobs WHERE kind = :kind AND completed_at IS NULL")
        .bind("kind", kind.to_owned())
        .all::<(i64,)>()
        .await
        .unwrap();
    usize::try_from(rows[0].0).unwrap()
}

/// Chạy mọi job (bỏ qua `run_at`) tới khi hết. Trả số job đã chạy.
pub(crate) async fn drain(harness: &Harness) -> usize {
    let mut ran = 0;
    while run_job(harness, true).await.is_some() {
        ran += 1;
        assert!(ran < 1000, "jobs never end");
    }
    ran
}

/// (tên, payload) của mọi event đã ghi, theo thứ tự.
pub(crate) async fn events(database: &Database) -> Vec<(String, String)> {
    autoxide_testkit::all_tenants(database)
        .read()
        .sql("SELECT name, payload FROM newsletter_events ORDER BY id")
        .all::<(String, String)>()
        .await
        .unwrap()
}

pub(crate) async fn count_events(database: &Database, name: &str) -> usize {
    events(database).await.into_iter().filter(|(event, _)| event == name).count()
}

pub(crate) async fn subscribers(database: &Database) -> u64 {
    let count = autoxide_testkit::all_tenants(database)
        .read()
        .find::<SubscriberRow>()
        .count()
        .await
        .unwrap();
    u64::try_from(count).unwrap()
}

pub(crate) async fn subscriptions(database: &Database) -> Vec<SubscriptionRow> {
    autoxide_testkit::all_tenants(database).read().find::<SubscriptionRow>().all().await.unwrap()
}

/// Token trong link của mail (`…?token=<token>`).
pub(crate) fn token_in(text: &str) -> String {
    let start = text.find("token=").unwrap() + "token=".len();
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

/// Token huỷ đăng ký trong header `List-Unsubscribe` của `mail`.
pub(crate) fn unsubscribe_token(mail: &autoxide_kernel::unstable::mail::Mail) -> String {
    let header = mail
        .headers
        .iter()
        .find(|(name, _)| name == "List-Unsubscribe")
        .map(|(_, value)| value.clone())
        .unwrap();
    token_in(&header)
}

/// Mỗi người nhận đúng một mail có `dedupe_key` (mail chiến dịch).
pub(crate) fn assert_once_each(mailer: &FakeMailer, expected: &[String]) {
    let mut recipients: Vec<String> = mailer
        .sent()
        .into_iter()
        .filter(|mail| {
            mail.dedupe_key.as_deref().is_some_and(|key| key.starts_with("newsletter.delivery:"))
        })
        .map(|mail| mail.to)
        .collect();
    recipients.sort();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(recipients, expected);
}

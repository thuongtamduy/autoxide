//! `autoxide task webhooks.bench_seed`: sinh endpoint và lịch sử gửi cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `webhooks_endpoint`,
//! `webhooks_delivery`, `webhooks_attempt` của chính module theo lô, đúng khuôn như service / bộ gửi ghi, nhưng không
//! phát event và không xếp job gửi.
//!
//! Dữ liệu là một "thế giới" không có gì để làm trong lúc đo:
//! - [`ENDPOINTS`] endpoint của cả khách, đăng ký `*`, secret thật (`whsec_…`) mã hoá như `WebhookService::create`,
//!   đã bị tắt [`DISABLED_DAYS`] ngày trước (người tắt). Tắt lâu hơn `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` (mặc định 7)
//!   nên bộ nhận event bỏ qua hẳn chúng: lệnh ghi của bài đo không sinh lần gửi nào, worker không gọi mạng. Bộ nhận
//!   vẫn đọc cả bảng endpoint mỗi event (chi phí thật).
//! - Lần gửi rải đều từ [`OLDEST_DAYS`] tới 1 ngày trước. Trước lúc tắt: đã gửi (`succeeded` / `failed`, một lần thử);
//!   sau lúc tắt: `skipped` (như bộ nhận ghi khi endpoint tắt chưa quá 7 ngày). Không lần gửi nào `pending`.
//! - Lưu giữ: lần gửi và lần thử đều mới hơn 30 ngày (hạn của job dọn) ít nhất 2 ngày; thân của lần gửi đã không cần
//!   thân hơn 6 ngày thì gieo ở dạng job dọn đã xoá (`body` rỗng, `body_kept_since` NULL) — job dọn chạy trong vòng
//!   một ngày sau khi gieo không có đợt xoá lớn.
//! - Phân bố lệch: endpoint thứ `n` nhận phần lớn khi `n` nhỏ (endpoint 0 ~17 %, endpoint cuối ~0,1 %).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use serde_json::json;
use uuid::Uuid;

use crate::delivery::{SKIPPED_ERROR, STATUS_FAILED, STATUS_SKIPPED, STATUS_SUCCEEDED};
use crate::entity::{AttemptRow, DeliveryRow, EndpointRow};

/// Khoá trong file ID: vài endpoint mẫu, nặng trước (endpoint 0 có nhiều lần gửi nhất).
pub(crate) const IDS_KEY: &str = "webhooks.endpoints";
/// Số lần gửi mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 1_000_000;
/// Số endpoint (cố định, không theo `count`).
const ENDPOINTS: u64 = 200;
/// Endpoint tắt cách đây ngần này ngày.
const DISABLED_DAYS: i64 = 8;
/// Lần gửi cũ nhất cách đây ngần này ngày (job dọn xoá lần gửi quá 30 ngày).
const OLDEST_DAYS: i64 = 28;
/// Thân của lần gửi đã không cần thân lâu hơn ngần này ngày được gieo ở dạng đã xoá (job dọn xoá sau 7 ngày).
const BODY_DAYS: i64 = 6;
/// Thứ tự endpoint ghi vào file ID.
const SAMPLE: [u64; 8] = [0, 1, 2, 5, 20, 50, 100, 199];
/// Event của module có thật, để thân và bộ lọc `event_name` trông như thật.
const EVENTS: [(&str, &str); 5] = [
    ("notes.note_created", "notes"),
    ("notes.note_updated", "notes"),
    ("notes.note_deleted", "notes"),
    ("auth.user_created", "auth"),
    ("auth.user_updated", "auth"),
];

pub(crate) fn task(registry: TenantDirectory, secrets: SecretKey) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make 200 turned-off webhook endpoints (all events, signing secrets as the API makes them) and \
             `count` finished deliveries to them (default 1000000, skewed: a few endpoints hold most of the \
             history) with one attempt per sent delivery, all inside the 30-day retention and none waiting to be \
             sent; write sample endpoint ids to the `ids` file under `webhooks.endpoints`. Refuses to run unless \
             the tenant has no endpoints and no deliveries.",
            Arc::new(Seed { registry, secrets }),
        ),
        Task::argument,
    )
}

struct Seed {
    registry: TenantDirectory,
    secrets: SecretKey,
}

/// Phần của endpoint mà lần gửi cần.
struct Target {
    id: Uuid,
    created_at: Timestamp,
    disabled_at: Timestamp,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.registry, &crate::BENCH_SEED).await?;
        let read = tenant.db().read_latest();
        let existing =
            read.find::<EndpointRow>().count().await? + read.find::<DeliveryRow>().count().await?;
        bench_seed::refuse_if_filled(u64::try_from(existing).unwrap_or(0), "webhook rows")?;
        // Người gây event: người dùng giả (có thể không có ở khách phụ) và admin; không có ai thì event của hệ thống.
        let mut actors =
            bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        actors.extend(bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default());

        let now = Timestamp::now();
        let mut random = Pseudo::new(0x00EB_400C);
        let (rows, targets) = self.endpoints(&tenant, now, &mut random).await?;
        bench_seed::insert_records(&tenant.db(), rows).await?;

        // Lần gửi và lần thử sinh theo từng lô rồi ghi ngay: không giữ hàng triệu dòng trong bộ nhớ. Lần gửi ghi trước
        // lần thử của nó (khoá ngoại `webhooks_attempt_delivery_fk`).
        let batch = bench_seed::ROWS_PER_TRANSACTION as u64;
        let (mut next, mut attempts) = (0, 0);
        while next < args.count {
            let end = (next + batch).min(args.count);
            let mut deliveries = Vec::with_capacity(bench_seed::ROWS_PER_TRANSACTION);
            let mut tries = Vec::new();
            for index in next..end {
                let (delivery, attempt) =
                    delivery(&tenant, &targets, &actors, index, now, &mut random);
                deliveries.push(delivery);
                tries.extend(attempt);
            }
            attempts += tries.len();
            bench_seed::insert_records(&tenant.db(), deliveries).await?;
            bench_seed::insert_records(&tenant.db(), tries).await?;
            next = end;
        }

        let sample: Vec<Uuid> = SAMPLE
            .iter()
            .filter_map(|&index| targets.get(usize::try_from(index).ok()?).map(|target| target.id))
            .collect();
        bench_seed::write_ids(&args.ids, IDS_KEY, &sample)?;
        Ok(format!(
            "Made {} webhook endpoints, {} deliveries and {attempts} attempts; {} sample endpoint ids written \
             to `{}`.",
            targets.len(),
            args.count,
            sample.len(),
            args.ids.display()
        ))
    }
}

impl Seed {
    /// [`ENDPOINTS`] dòng endpoint, tạo cách nhau một giờ (cái đầu 60 ngày trước), tắt [`DISABLED_DAYS`] ngày trước.
    async fn endpoints(
        &self,
        tenant: &TenantContext,
        now: Timestamp,
        random: &mut Pseudo,
    ) -> Result<(Vec<EndpointRow>, Vec<Target>), Error> {
        let sealer = self.secrets.sealer().await?;
        let disabled_at = now - Duration::from_days(DISABLED_DAYS);
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        for index in 0..ENDPOINTS {
            let hours = i64::try_from(index).unwrap_or(0);
            let created_at = now - Duration::from_days(60) + Duration::from_hours(hours);
            let id = bench_seed::id_at(created_at, random);
            // Secret thật, mã hoá theo (khách, mục đích, id endpoint) như service: bộ gửi mở được khi bật lại endpoint.
            let secret = crate::signature::new_secret()?;
            let sealed = sealer.seal(
                tenant.id(),
                crate::service::SECRET_PURPOSE,
                &id.to_string(),
                secret.as_bytes(),
            )?;
            rows.push(EndpointRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                url: format!("https://hooks.example.com/{index}"),
                description: format!("Bench endpoint {index}"),
                secret: sealed,
                events: json!([crate::service::ALL_EVENTS]).to_string(),
                disabled_at: Some(disabled_at),
                created_at,
                updated_at: disabled_at,
                // Endpoint của cả khách; không ghi người chịu trách nhiệm (như endpoint do người ngoài khách tạo).
                org_id: None,
                owner_id: None,
                owner_credential: None,
                owner_limit: None,
                paused_reason: None,
                previous_secret: None,
                previous_secret_expires_at: None,
                failing_since: None,
                header_names: "[]".to_owned(),
                headers: None,
                failures: 0,
                retry_after: None,
            });
            targets.push(Target { id, created_at, disabled_at });
        }
        Ok((rows, targets))
    }
}

/// Lần gửi thứ `index` và lần thử của nó (không có khi `skipped`).
fn delivery(
    tenant: &TenantContext,
    targets: &[Target],
    actors: &[Uuid],
    index: u64,
    now: Timestamp,
    random: &mut Pseudo,
) -> (DeliveryRow, Option<AttemptRow>) {
    // Lệch: `u³` (u trong [0, 1)) dồn về 0, nên endpoint đầu nhận phần lớn. Tính bằng số nguyên: u = k / 1000.
    let k = random.below(1_000);
    let slot = usize::try_from(k * k * k * ENDPOINTS / 1_000_000_000).unwrap_or(0);
    let target = targets.get(slot).or(targets.first());
    let (endpoint_id, endpoint_created, disabled_at) = target
        .map_or((Uuid::nil(), now, now), |target| {
            (target.id, target.created_at, target.disabled_at)
        });
    // Từ `OLDEST_DAYS` tới 1 ngày trước.
    let span = Duration::from_days(OLDEST_DAYS - 1);
    let created_at = bench_seed::moment_before(now - Duration::from_days(1), span, random);
    let id = bench_seed::id_at(created_at, random);
    let event_id = bench_seed::id_at(created_at, random);
    let (event_name, module) =
        random.pick(&EVENTS).copied().unwrap_or(("notes.note_created", "notes"));
    let tenant_id = TenantKey::new(tenant.id());
    let body_until = now - Duration::from_days(BODY_DAYS);

    if created_at >= disabled_at {
        // Endpoint đã tắt: bộ nhận ghi `skipped`, thân giữ từ lúc ghi.
        let kept = created_at >= body_until;
        let body = if kept {
            body(event_name, module, event_id, created_at, actors, index, random)
        } else {
            String::new()
        };
        let row = DeliveryRow {
            id,
            tenant_id,
            endpoint_id,
            event_id,
            event_name: event_name.to_owned(),
            body,
            status: STATUS_SKIPPED.to_owned(),
            attempts: 0,
            response_status: None,
            last_error: Some(SKIPPED_ERROR.to_owned()),
            response_body: None,
            created_at,
            last_attempt_at: None,
            delivered_at: None,
            retry_from: None,
            body_kept_since: kept.then_some(created_at),
            event_org_id: None,
            endpoint_version: Some(disabled_at),
        };
        return (row, None);
    }

    // Đã gửi một lần, vài giây sau khi ghi: phần lớn thành công, một phần nhỏ hỏng hẳn.
    let attempted_at =
        created_at + Duration::from_millis(200 + i64::try_from(random.below(4_800)).unwrap_or(0));
    let succeeded = random.below(100) < 92;
    let (status, code, error) = if succeeded {
        (STATUS_SUCCEEDED, 200, None)
    } else {
        (STATUS_FAILED, 500, Some("the endpoint answered 500 Internal Server Error".to_owned()))
    };
    let duration_ms = 20 + i32::try_from(random.below(780)).unwrap_or(0);
    let row = DeliveryRow {
        id,
        tenant_id,
        endpoint_id,
        event_id,
        event_name: event_name.to_owned(),
        // Đã xong lâu hơn `BODY_DAYS` ngày: job dọn đã xoá thân và phần đầu phản hồi.
        body: String::new(),
        status: status.to_owned(),
        attempts: 1,
        response_status: Some(code),
        last_error: error.clone(),
        response_body: None,
        created_at,
        last_attempt_at: Some(attempted_at),
        delivered_at: succeeded.then_some(attempted_at),
        retry_from: None,
        body_kept_since: None,
        event_org_id: None,
        endpoint_version: Some(endpoint_created),
    };
    let attempt = AttemptRow {
        id: bench_seed::id_at(attempted_at, random),
        tenant_id,
        delivery_id: id,
        attempt: 1,
        attempted_at,
        response_status: Some(code),
        duration_ms: Some(duration_ms),
        error,
    };
    (row, Some(attempt))
}

/// Thân như `delivery::body` dựng từ event (Standard Webhooks: `type`, `timestamp`, `sandbox`, `data`).
fn body(
    name: &str,
    module: &str,
    event_id: Uuid,
    at: Timestamp,
    actors: &[Uuid],
    index: u64,
    random: &mut Pseudo,
) -> String {
    let record = Uuid::from_u64_pair(random.next_u64(), random.next_u64());
    let actor = random.pick(actors).copied();
    let kind = if actor.is_some() { "user" } else { "system" };
    let kind_of_record = if module == "notes" { "notes.note" } else { "auth.user" };
    json!({
        "type": name,
        "timestamp": at,
        "sandbox": false,
        "data": {
            "id": event_id,
            "module": module,
            "subject": format!("{kind_of_record}:{record}"),
            "actor": {"user_id": actor, "api_key_id": null, "kind": kind},
            "payload": {"after": {"id": record, "title": format!("{} {index}", random.sentence(3))}},
        },
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    async fn sinh_lich_su_gui_doc_duoc_qua_api_roi_tu_choi_lan_hai() {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test)
                .user("admin", 1, &["webhooks.manage"])
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let secrets = app.api::<SecretKey>().unwrap();
            let task = task(
                app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
                secrets.as_ref().clone(),
            );
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 200 webhook endpoints, 1500 deliveries"), "{report}");

            let tenant = app.default_tenant();
            let read = tenant.db().read_latest();
            let deliveries = read.find::<DeliveryRow>().all().await.unwrap();
            assert_eq!(deliveries.len(), 1500);
            // Không lần gửi nào chờ gửi; mỗi lần đã gửi có đúng một lần thử.
            assert!(deliveries.iter().all(|row| row.status != crate::delivery::STATUS_PENDING));
            let sent = deliveries.iter().filter(|row| row.status != STATUS_SKIPPED).count();
            assert_eq!(
                read.find::<AttemptRow>().count().await.unwrap(),
                i64::try_from(sent).unwrap()
            );
            // Trong hạn giữ 30 ngày, còn ít nhất 2 ngày.
            let oldest = Timestamp::now() - Duration::from_days(OLDEST_DAYS);
            assert!(deliveries.iter().all(|row| row.created_at >= oldest));

            // Secret mở được như bộ gửi mở.
            let endpoint = read.find::<EndpointRow>().one().await.unwrap().unwrap();
            let sealer = secrets.sealer().await.unwrap();
            let secret = sealer
                .open(
                    tenant.id(),
                    crate::service::SECRET_PURPOSE,
                    &endpoint.id.to_string(),
                    &endpoint.secret,
                )
                .unwrap();
            assert!(String::from_utf8(secret.to_vec()).unwrap().starts_with("whsec_"));

            // Đường nóng qua REST: trang endpoint kèm lần gửi mới nhất, trang lần gửi của endpoint nặng có trang sau.
            let sample = bench_seed::read_ids(&ids, IDS_KEY).unwrap();
            assert_eq!(sample.len(), SAMPLE.len());
            let get = async |path: &str| {
                let answer = app
                    .get(&format!("/api/v1/webhooks{path}"))
                    .token("admin")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status_code().as_u16(), 200, "{path}");
                serde_json::from_slice::<Value>(answer.body()).unwrap()
            };
            let page = get("?limit=50").await;
            assert_eq!(page["data"].as_array().unwrap().len(), 50);
            assert!(page["pagination"]["next_cursor"].is_string());
            // Trang đầu là endpoint mới tạo nhất (ít lần gửi; với 1 500 dòng có cái chưa có lần nào): phần lớn vẫn có.
            let rows = page["data"].as_array().unwrap();
            assert!(rows.iter().filter(|row| row["last_delivery"].is_object()).count() > 25);
            let heavy = sample[0];
            let first = get(&format!("/{heavy}/deliveries?limit=50")).await;
            let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
            let second = get(&format!("/{heavy}/deliveries?limit=50&cursor={cursor}")).await;
            let (a, b) = (&first["data"][49]["id"], &second["data"][0]["id"]);
            assert!(a.as_str().unwrap() > b.as_str().unwrap(), "newest first across pages");
            let one = get(&format!("/{heavy}")).await;
            assert_eq!(one["data"]["id"], heavy.to_string());

            // Lần hai: đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}

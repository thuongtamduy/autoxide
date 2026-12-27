//! `autoxide task privacy.bench_seed`: sinh sổ đồng ý, yêu cầu của chủ thể và sổ sự cố cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng của chính module theo lô, đúng
//! ràng buộc như service ghi, nhưng không phát event (dữ liệu giả không cần audit hay báo module khác). Mọi dữ liệu là
//! GIẢ: chủ thể là ID trong file ID hay UUID ngẫu nhiên tất định, văn bản là câu ghép từ kho chữ, không có thông tin
//! thật của ai.
//!
//! - **Mục đích, thông báo:** 20 mục đích (2 đã tắt — lúc chạy, sau mọi lần đồng ý), mỗi mục đích 1–3 phiên bản thông
//!   báo; bản sau bản 1 đòi xin lại đồng ý (như mặc định của lệnh đăng thông báo).
//! - **Sổ đồng ý (`count`, mặc định 1 000 000 dòng):** rải đều theo thời gian trong 330 ngày trước lúc chạy, thứ tự ID
//!   đúng thứ tự thời gian. 2 % của admin (lịch sử dài), 58 % của người dùng trong file ID, còn lại của `count / 50`
//!   chủ thể không đăng nhập (nhân sự ghi thay qua giấy, cuộc gọi…). Đồng ý luôn theo phiên bản thông báo đang dùng
//!   lúc đó; lần đầu của một cặp (người, mục đích) đa số là đồng ý, về sau đổi ý một nửa số lần.
//! - **Trạng thái hiện tại (`privacy_consent_state`):** đúng lần ghi cuối của mỗi cặp — ID là ID lúc cặp được ghi lần
//!   đầu (service giữ ID khi upsert).
//! - **Yêu cầu (`count / 20`):** 99 % đã đóng trong hạn (`completed`, `rejected`, `cancelled`, `lifted`), 1 % còn mở
//!   nhận trong 12 giờ qua — hạn còn xa, job nhắc không nhắc hàng loạt.
//! - **Sự cố (100):** đã báo cơ quan (và chủ thể khi luật đòi), đã đóng hay đã khống chế; không còn hạn để nhắc.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs, id_at, moment_before};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{Breach, Consent, ConsentState, Notice, Purpose, Request};
use crate::rules::{KINDS, Rules};

/// Số dòng sổ đồng ý mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 1_000_000;
/// Số mục đích; hai mục đích cuối đã tắt.
const PURPOSES: u64 = 20;
const INACTIVE: u64 = 2;
/// Dòng của admin: một trên chừng này.
const ADMIN_EVERY: u64 = 50;
/// Yêu cầu: một trên chừng này dòng sổ đồng ý.
const REQUEST_EVERY: u64 = 20;
const BREACHES: u64 = 100;
/// Khoảng thời gian rải dữ liệu (ngày): sau ngày hiệu lực của bảng thời hạn (`rules/vn.json`, 01/01/2026) và trong một
/// năm (yêu cầu ghi trễ được tối đa một năm trước).
const SPAN_DAYS: i64 = 330;

const SELF_CHANNELS: [&str; 3] = crate::consent::SELF_CHANNELS;
const STAFF_CHANNELS: [&str; 4] = ["paper", "call", "sms", "email"];

pub(crate) fn task(databases: TenantDirectory) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make made-up privacy records for load tests: `count` consent records (default 1,000,000) with the \
             matching current consent states, 20 purposes with their notices, one data subject request per 20 \
             consent records (almost all closed) and 100 closed breaches. Subjects are the users of the `ids` \
             file (`users`, `admins`) and random ids of people without an account. Refuses to run unless the \
             tenant has no purposes and no consent records.",
            Arc::new(Seed { databases }),
        ),
        Task::argument,
    )
}

struct Seed {
    databases: TenantDirectory,
}

/// Chủ thể của các dòng: admin, người dùng, người không đăng nhập; nhân sự ghi thay.
struct Subjects {
    admins: Vec<Uuid>,
    users: Vec<Uuid>,
    guests: Vec<Uuid>,
    staff: Uuid,
}

impl Subjects {
    /// Chủ thể của dòng thứ `index`, và có tài khoản không.
    fn pick(&self, index: u64, random: &mut Pseudo) -> (Uuid, bool) {
        let roll = random.below(100);
        let chosen = if index.is_multiple_of(ADMIN_EVERY) && !self.admins.is_empty() {
            random.pick(&self.admins).map(|id| (*id, true))
        } else if roll < 60 && !self.users.is_empty() {
            random.pick(&self.users).map(|id| (*id, true))
        } else {
            random.pick(&self.guests).map(|id| (*id, false))
        };
        chosen.unwrap_or((self.staff, true))
    }
}

/// Phiên bản thông báo của một mục đích: phiên bản `k` (từ 1) đăng lúc `published[k - 1]`.
struct PurposePlan {
    purpose: Purpose,
    published: Vec<Timestamp>,
}

impl PurposePlan {
    /// Phiên bản đang dùng lúc `at`.
    fn version_at(&self, at: Timestamp) -> i32 {
        let count = self.published.iter().filter(|published| **published <= at).count();
        i32::try_from(count.max(1)).unwrap_or(1)
    }
}

/// Trạng thái hiện tại của một cặp (người, mục đích) trong lúc sinh sổ.
struct Current {
    id: Uuid,
    granted: bool,
    notice_version: i32,
    channel: &'static str,
    updated_at: Timestamp,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.databases, &crate::BENCH_SEED).await?;
        let read = tenant.db().read_latest();
        let purposes = read.find::<Purpose>().count().await?;
        bench_seed::refuse_if_filled(u64::try_from(purposes).unwrap_or(0), "privacy purposes")?;
        let consents = read.find::<Consent>().count().await?;
        bench_seed::refuse_if_filled(u64::try_from(consents).unwrap_or(0), "consent records")?;
        // Khoá còn thiếu trong file ID (khách phụ chưa có người dùng sinh ra) thì coi như rỗng.
        let admins = bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        let users = bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default();
        let mut random = Pseudo::new(0x9A1C);
        let guests =
            (0..(args.count / 50).max(10)).map(|_| random_uuid(&mut random)).collect::<Vec<_>>();
        let staff = admins.first().copied().unwrap_or_else(|| random_uuid(&mut random));
        let subjects = Subjects { admins, users, guests, staff };
        let now = Timestamp::now();
        let start = now - Duration::from_days(SPAN_DAYS);
        let plans = purposes_plan(&tenant, start, now, &mut random);
        write_purposes(&tenant, &plans, &subjects).await?;
        let states = write_consents(&tenant, &plans, &subjects, args.count, start, now).await?;
        let pairs = states.len();
        write_states(&tenant, states).await?;
        let requests = args.count / REQUEST_EVERY;
        let sample = write_requests(&tenant, &plans, &subjects, requests, start, now).await?;
        write_breaches(&tenant, staff, start, now).await?;
        let purpose_ids: Vec<Uuid> = plans.iter().map(|plan| plan.purpose.id).collect();
        bench_seed::write_ids(&args.ids, "privacy.purposes", &purpose_ids)?;
        bench_seed::write_ids(&args.ids, "privacy.requests", &sample)?;
        let guest_sample: Vec<Uuid> = subjects.guests.iter().take(100).copied().collect();
        bench_seed::write_ids(&args.ids, "privacy.subjects", &guest_sample)?;
        Ok(format!(
            "Made {} consent records ({pairs} current states), {PURPOSES} purposes, {requests} requests and \
             {BREACHES} breaches; sample ids written to `{}`.",
            args.count,
            args.ids.display()
        ))
    }
}

/// UUID ngẫu nhiên (bản 4) từ bộ sinh tất định: ID của người không có tài khoản.
fn random_uuid(random: &mut Pseudo) -> Uuid {
    let mut bytes = [0_u8; 16];
    bytes[..8].copy_from_slice(&random.next_u64().to_be_bytes());
    bytes[8..].copy_from_slice(&random.next_u64().to_be_bytes());
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}

/// 20 mục đích, tạo một ngày trước dữ liệu đầu tiên; mục đích `p` có `1 + p % 3` phiên bản thông báo rải đều.
fn purposes_plan(
    tenant: &TenantContext,
    start: Timestamp,
    now: Timestamp,
    random: &mut Pseudo,
) -> Vec<PurposePlan> {
    let created = start - Duration::from_days(1);
    (0..PURPOSES)
        .map(|index| {
            let versions = 1 + index % 3;
            let span = now.since(start).as_secs().max(1);
            let published: Vec<Timestamp> = (0..versions)
                .map(|k| {
                    let offset =
                        span * i64::try_from(k).unwrap_or(0) / i64::try_from(versions).unwrap_or(1);
                    if k == 0 { created } else { start + Duration::from_secs(offset) }
                })
                .collect();
            let version = i32::try_from(versions).unwrap_or(1);
            let active = index < PURPOSES - INACTIVE;
            let purpose = Purpose {
                id: id_at(created, random),
                tenant_id: TenantKey::new(tenant.id()),
                key: format!("bench.purpose_{index:02}"),
                name: format!("Bench purpose {index}: {}", random.sentence(3)),
                description: random.sentence(12),
                version,
                // Mọi bản sau bản 1 đòi xin lại: đồng ý chỉ tính từ bản hiện hành.
                consent_from_version: version,
                active,
                controller_id: tenant.id().as_uuid(),
                created_at: created,
                // Mục đích đã tắt: tắt lúc chạy, sau mọi lần đồng ý (đồng ý chỉ ghi được khi mục đích bật).
                updated_at: if active { published.last().copied().unwrap_or(created) } else { now },
                legal_basis: crate::rules::CONSENT_BASIS.to_owned(),
            };
            PurposePlan { purpose, published }
        })
        .collect()
}

async fn write_purposes(
    tenant: &TenantContext,
    plans: &[PurposePlan],
    subjects: &Subjects,
) -> Result<(), Error> {
    let db = tenant.db();
    bench_seed::insert_records(&db, plans.iter().map(|plan| plan.purpose.clone()).collect())
        .await?;
    let mut random = Pseudo::new(0x9071);
    let mut notices = Vec::new();
    for plan in plans {
        for (index, published) in plan.published.iter().enumerate() {
            let version = i32::try_from(index + 1).unwrap_or(1);
            notices.push(Notice {
                id: id_at(*published, &mut random),
                tenant_id: plan.purpose.tenant_id,
                purpose_id: plan.purpose.id,
                version,
                text: format!(
                    "Bench notice v{version}: {}. Controller: Example Co. You may withdraw at any time.",
                    random.sentence(20)
                ),
                data_kinds: ["email", "phone", "email,phone", "email,location"]
                    [index % 4]
                    .to_owned(),
                sensitive: false,
                reconsent: version > 1,
                created_at: *published,
                created_by: Some(subjects.staff),
                legal_basis: crate::rules::CONSENT_BASIS.to_owned(),
                basis_detail: None,
            });
        }
    }
    bench_seed::insert_records(&db, notices).await
}

/// Ghi `count` dòng sổ đồng ý; trả trạng thái cuối của mỗi cặp (người, mục đích).
async fn write_consents(
    tenant: &TenantContext,
    plans: &[PurposePlan],
    subjects: &Subjects,
    count: u64,
    start: Timestamp,
    now: Timestamp,
) -> Result<BTreeMap<(Uuid, Uuid), Current>, Error> {
    let mut states: BTreeMap<(Uuid, Uuid), Current> = BTreeMap::new();
    let mut random = Pseudo::new(0xC0C0);
    // Mili giây giữa hai dòng liên tiếp: thời gian (và ID) tăng theo thứ tự dòng, nên "lần ghi cuối" của một cặp là
    // dòng có ID lớn nhất — đúng điều service bảo đảm.
    let step = now.since(start).as_millis().max(1) / i64::try_from(count.max(1)).unwrap_or(1);
    let tenant_key = TenantKey::new(tenant.id());
    let first = plans.first().ok_or_else(|| Error::internal("bench seed: no purposes"))?;
    let jitter = u64::try_from(step).unwrap_or(1).max(1);
    bench_seed::insert_generated(&tenant.db(), count, |index| {
        let offset = step.max(1) * i64::try_from(index).unwrap_or(0)
            + i64::try_from(random.below(jitter)).unwrap_or(0);
        let at = start + Duration::from_millis(offset);
        let (subject, has_account) = subjects.pick(index, &mut random);
        let plan = random.pick(plans).unwrap_or(first);
        let previous = states.get(&(subject, plan.purpose.id));
        let granted = match previous {
            None => random.below(100) < 85,
            Some(current) => {
                if random.below(2) == 0 {
                    !current.granted
                } else {
                    current.granted
                }
            }
        };
        // Có tài khoản: đa số tự ghi (web, app, api); người không đăng nhập: nhân sự ghi thay, kèm bằng chứng.
        let by_staff = !has_account || random.below(100) < 20;
        let channel = if by_staff {
            random.pick(&STAFF_CHANNELS).copied().unwrap_or("paper")
        } else {
            random.pick(&SELF_CHANNELS).copied().unwrap_or("web")
        };
        let notice_version = plan.version_at(at);
        let id = id_at(at, &mut random);
        let state_id = previous.map_or(id, |current| current.id);
        states.insert(
            (subject, plan.purpose.id),
            Current { id: state_id, granted, notice_version, channel, updated_at: at },
        );
        Consent {
            id,
            tenant_id: tenant_key,
            user_id: subject,
            purpose_id: plan.purpose.id,
            notice_version,
            granted,
            channel: channel.to_owned(),
            recorded_by: Some(if by_staff { subjects.staff } else { subject }),
            evidence: by_staff.then(|| format!("bench-ref-{index:08}")),
            recorded_at: at,
            party: "subject".to_owned(),
            guardian_relation: None,
            guardian_name: None,
            proof_until: None,
            by_agent: false,
            agent_credential_id: None,
            approval_id: None,
            approved_by: None,
        }
    })
    .await?;
    Ok(states)
}

/// Ghi trạng thái hiện tại, từng lô (không dựng cả danh sách dòng cùng lúc).
async fn write_states(
    tenant: &TenantContext,
    states: BTreeMap<(Uuid, Uuid), Current>,
) -> Result<(), Error> {
    let tenant_key = TenantKey::new(tenant.id());
    let mut rows = states.into_iter().map(|((user_id, purpose_id), current)| ConsentState {
        id: current.id,
        tenant_id: tenant_key,
        user_id,
        purpose_id,
        granted: current.granted,
        notice_version: current.notice_version,
        channel: current.channel.to_owned(),
        updated_at: current.updated_at,
        guardian_granted: false,
        guardian_notice_version: None,
        guardian_updated_at: None,
        refused_at: None,
    });
    loop {
        let batch: Vec<ConsentState> =
            rows.by_ref().take(bench_seed::ROWS_PER_TRANSACTION).collect();
        if batch.is_empty() {
            return Ok(());
        }
        bench_seed::insert_records(&tenant.db(), batch).await?;
    }
}

/// Ghi `count` yêu cầu; trả một ít ID mẫu (yêu cầu của admin trước) cho bài đo đọc một yêu cầu.
async fn write_requests(
    tenant: &TenantContext,
    plans: &[PurposePlan],
    subjects: &Subjects,
    count: u64,
    start: Timestamp,
    now: Timestamp,
) -> Result<Vec<Uuid>, Error> {
    let rules = Rules::vietnam()?;
    let mut random = Pseudo::new(0x5E9E);
    let mut sample = Vec::new();
    let mut failed = None;
    // Yêu cầu đã đóng nhận trước lúc chạy ít nhất 30 ngày: hạn dài nhất (có bên thứ ba) đã qua và đã đóng trong hạn.
    let closed_span = Duration::from_days(SPAN_DAYS - 30);
    let tenant_key = TenantKey::new(tenant.id());
    bench_seed::insert_generated(&tenant.db(), count, |index| {
        let open = index % 100 == 1;
        let received = if open {
            moment_before(now, Duration::from_hours(12), &mut random)
        } else {
            moment_before(start + closed_span, closed_span, &mut random)
        };
        let (subject, has_account) = subjects.pick(index, &mut random);
        let kind = random.pick(&KINDS).copied().unwrap_or("access");
        let purpose_id = match kind {
            "withdraw_consent" => random.pick(plans).map(|plan| plan.purpose.id),
            "restrict" | "object" if random.below(2) == 0 => {
                random.pick(plans).map(|plan| plan.purpose.id)
            }
            _ => None,
        };
        let by_self = has_account && random.below(100) < 70;
        let channel =
            if by_self { "self" } else { random.pick(&STAFF_CHANNELS).copied().unwrap_or("paper") };
        let mut request = Request {
            id: id_at(received, &mut random),
            tenant_id: tenant_key,
            user_id: subject,
            kind: kind.to_owned(),
            status: crate::requests::RECEIVED.to_owned(),
            details: random.sentence(10),
            purpose_id,
            channel: channel.to_owned(),
            submitted_by: Some(if by_self { subject } else { subjects.staff }),
            received_at: received,
            respond_by: received,
            due_at: received,
            third_parties: false,
            extension_days: 0,
            extension_reason: None,
            responded_at: None,
            assignee_id: Some(subjects.staff),
            resolution: None,
            closed_at: None,
            closed_by: None,
            remind_at: None,
            rule_version: rules.at(received).effective_from.clone(),
            updated_at: received,
            evidence: None,
            lifted_at: None,
            lifted_by: None,
            lift_reason: None,
            subject_deleted_at: None,
            guardian_relation: None,
            guardian_name: None,
            refusal_basis: None,
            contact_email: None,
            contact_locale: None,
            contact_confirm_by: None,
            contact_confirmed_at: None,
            contact_confirmed_by: None,
            contact_confirm_reason: None,
            contact_counted_at: None,
        };
        if open {
            if random.below(2) == 0 {
                request.status = crate::requests::IN_PROGRESS.to_owned();
                request.responded_at = Some(received);
            }
        } else {
            close(&mut request, subjects.staff, &mut random);
        }
        // Hạn và lần nhắc tính đúng như service (`plan`): đã đóng thì không nhắc; còn mở thì mốc nhắc ở tương lai.
        if let Err(error) = crate::request_deadlines::plan(&mut request, rules.at(received), now) {
            failed.get_or_insert(error);
        }
        if request.closed_at.is_none() {
            let deadlines = crate::request_deadlines::pending(&request, rules.at(received));
            request.remind_at = crate::service::next_reminder(&deadlines, now);
        }
        if sample.len() < 100 && (index.is_multiple_of(ADMIN_EVERY) || sample.len() < 50) {
            sample.push(request.id);
        }
        request
    })
    .await?;
    match failed {
        Some(error) => Err(error),
        None => Ok(sample),
    }
}

/// Đóng yêu cầu như nhân sự đóng: phản hồi sau một ngày, đóng sau năm ngày (trong mọi hạn của `rules/vn.json`).
fn close(request: &mut Request, staff: Uuid, random: &mut Pseudo) {
    let responded = request.received_at + Duration::from_days(1);
    let closed = request.received_at + Duration::from_days(5);
    let restriction = matches!(request.kind.as_str(), "restrict" | "object");
    let status = match random.below(100) {
        0..80 => crate::requests::COMPLETED,
        80..90 => crate::requests::REJECTED,
        90..95 => crate::requests::CANCELLED,
        _ if restriction => crate::requests::LIFTED,
        _ => crate::requests::COMPLETED,
    };
    // Rút đồng ý hoàn tất thì service ghi thêm một dòng "rút" vào sổ đồng ý: dữ liệu giả không có dòng đó, nên yêu cầu
    // rút đồng ý chỉ ở trạng thái không đổi sổ (từ chối / huỷ) — sổ và trạng thái đồng ý vẫn khớp nhau.
    let status = if request.kind == "withdraw_consent" && status == crate::requests::COMPLETED {
        crate::requests::REJECTED
    } else {
        status
    };
    request.status = status.to_owned();
    request.responded_at = Some(responded);
    request.resolution = Some(format!("Bench resolution: {}", random.sentence(6)));
    request.closed_at = Some(closed);
    request.closed_by = Some(staff);
    request.updated_at = closed;
    if request.kind == "delete" && status == crate::requests::COMPLETED {
        request.evidence = Some(
            json!({"confirmed": {"by": staff, "checked_at": closed, "remaining": {}}}).to_string(),
        );
    }
    if status == crate::requests::LIFTED {
        let lifted = closed + Duration::from_days(10);
        request.lifted_at = Some(lifted);
        request.lifted_by = Some(staff);
        request.lift_reason = Some("Bench: the person agreed to processing again.".to_owned());
        request.updated_at = lifted;
    }
}

/// 100 sự cố đã báo cơ quan (và chủ thể khi có dữ liệu vị trí / sinh trắc học): 95 đã đóng, 5 đã khống chế.
async fn write_breaches(
    tenant: &TenantContext,
    staff: Uuid,
    start: Timestamp,
    now: Timestamp,
) -> Result<(), Error> {
    let rules = Rules::vietnam()?;
    let mut random = Pseudo::new(0xB4EA);
    let span = Duration::from_days(SPAN_DAYS - 30);
    let tenant_key = TenantKey::new(tenant.id());
    let severities = crate::breaches::SEVERITIES;
    bench_seed::insert_generated(&tenant.db(), BREACHES, |index| {
        let detected = moment_before(start + span, span, &mut random);
        let special = index.is_multiple_of(10);
        let closed = !index.is_multiple_of(20);
        let mut breach = Breach {
            id: id_at(detected, &mut random),
            tenant_id: tenant_key,
            title: format!("Bench breach {index}: {}", random.sentence(4)),
            description: random.sentence(20),
            severity: random.pick(&severities).copied().unwrap_or("low").to_owned(),
            data_kinds: if special { "email,location" } else { "email,phone" }.to_owned(),
            sensitive: special,
            special_data: special,
            subjects_affected: Some(i64::try_from(random.below(10_000)).unwrap_or(0) + 1),
            records_affected: Some(i64::try_from(random.below(100_000)).unwrap_or(0) + 1),
            occurred_at: Some(detected - Duration::from_hours(6)),
            detected_at: detected,
            consequences: random.sentence(12),
            measures: random.sentence(12),
            contact: "privacy-office@example.com".to_owned(),
            status: if closed { crate::breaches::CLOSED } else { crate::breaches::CONTAINED }
                .to_owned(),
            authority_due_at: detected,
            authority_notified_at: Some(detected + Duration::from_hours(24)),
            authority_reference: Some(format!("BENCH-{index:04}")),
            subjects_due_at: None,
            subjects_notified_at: special.then(|| detected + Duration::from_hours(36)),
            subjects_notice_method: special.then(|| "individual".to_owned()),
            subjects_individually_notified_at: special.then(|| detected + Duration::from_hours(36)),
            remind_at: None,
            rule_version: rules.at(detected).effective_from.clone(),
            created_by: Some(staff),
            created_at: detected,
            updated_at: detected + Duration::from_days(10),
            closed_at: closed.then(|| detected + Duration::from_days(10)),
            // Đóng được chỉ khi đã lập biên bản xác nhận.
            confirmation_reference: closed.then(|| format!("BB-{index:05}")),
            confirmed_at: closed.then(|| detected + Duration::from_days(9)),
        };
        // Hạn như service tính; mọi hạn đã báo xong nên không còn lần nhắc.
        crate::breaches::plan(&mut breach, rules.at(detected), now);
        breach
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::http::StatusCode;
    use serde_json::Value;

    use super::*;
    use crate::tests::{ADA, BOB, DPO, app, rest};

    #[tokio::test]
    async fn sinh_so_dong_y_va_yeu_cau_roi_tu_choi_chay_lan_hai() {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let (ada, bob, dpo) =
                (Uuid::from_u128(ADA), Uuid::from_u128(BOB), Uuid::from_u128(DPO));
            bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &[ada, bob]).unwrap();
            bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[dpo]).unwrap();
            let task = task(
                app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
            );
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 1500 consent records"), "{report}");
            let tenant = app.default_tenant();
            let read = tenant.db().read();
            assert_eq!(read.find::<Consent>().count().await.unwrap(), 1500);
            assert_eq!(read.find::<Purpose>().count().await.unwrap(), 20);
            // Mục đích `p` có `1 + p % 3` phiên bản: 7 × 1 + 7 × 2 + 6 × 3.
            assert_eq!(read.find::<Notice>().count().await.unwrap(), 39);
            assert_eq!(read.find::<Request>().count().await.unwrap(), 75);
            assert_eq!(read.find::<Breach>().count().await.unwrap(), 100);

            // Trạng thái hiện tại đúng lần ghi cuối (ID lớn nhất) của mỗi cặp, và giữ ID của lần ghi đầu.
            let consents = read.find::<Consent>().order_asc(Consent::ID).all().await.unwrap();
            let mut last: HashMap<(Uuid, Uuid), &Consent> = HashMap::new();
            let mut first: HashMap<(Uuid, Uuid), Uuid> = HashMap::new();
            for consent in &consents {
                last.insert((consent.user_id, consent.purpose_id), consent);
                first.entry((consent.user_id, consent.purpose_id)).or_insert(consent.id);
            }
            let states = read.find::<ConsentState>().all().await.unwrap();
            assert_eq!(states.len(), last.len());
            for state in &states {
                let key = (state.user_id, state.purpose_id);
                let consent = last[&key];
                assert_eq!(
                    (state.granted, state.notice_version, state.channel.as_str(), state.updated_at),
                    (
                        consent.granted,
                        consent.notice_version,
                        consent.channel.as_str(),
                        consent.recorded_at
                    )
                );
                assert_eq!(state.id, first[&key]);
            }
            // Thời gian tăng theo ID; đồng ý luôn theo phiên bản đang dùng lúc đó.
            assert!(consents.windows(2).all(|pair| pair[0].recorded_at < pair[1].recorded_at));
            let admin = consents.iter().filter(|consent| consent.user_id == dpo).count();
            assert!(admin >= 1500 / 50, "{admin}");

            // Không yêu cầu / sự cố nào tới hạn nhắc: job nhắc không chạy hàng loạt lúc đo.
            let now = Timestamp::now();
            let due = read
                .find::<Request>()
                .filter(Request::REMIND_AT.lte(Some(now)))
                .count()
                .await
                .unwrap();
            let breaches_due = read
                .find::<Breach>()
                .filter(Breach::REMIND_AT.is_not_null())
                .count()
                .await
                .unwrap();
            assert_eq!((due, breaches_due), (0, 0));

            // Đọc qua REST: lịch sử đồng ý của admin (mới trước), yêu cầu lọc trạng thái, một yêu cầu, ghi đồng ý.
            let (status, history) =
                rest(&app, "GET", &format!("/users/{dpo}/consents/history?limit=20"), "dpo", None)
                    .await;
            assert_eq!(status, StatusCode::OK, "{history}");
            let listed: Vec<&str> = history["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect();
            assert_eq!(listed.len(), 20);
            assert!(listed.windows(2).all(|pair| pair[0] > pair[1]));
            let (status, page) =
                rest(&app, "GET", "/requests?status=completed&limit=10", "dpo", None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let rows = page["data"].as_array().unwrap();
            assert!(!rows.is_empty());
            assert!(rows.iter().all(|row| row["status"] == "completed"));
            let sample = bench_seed::read_ids(&ids, "privacy.requests").unwrap();
            let (status, one) =
                rest(&app, "GET", &format!("/requests/{}", sample[0]), "dpo", None).await;
            assert_eq!(status, StatusCode::OK, "{one}");
            let (status, mine) = rest(&app, "GET", "/me/consents", "ada", None).await;
            assert_eq!(status, StatusCode::OK, "{mine}");
            let purpose = bench_seed::read_ids(&ids, "privacy.purposes").unwrap()[0];
            let (_, got) = rest(&app, "GET", &format!("/purposes/{purpose}"), "dpo", None).await;
            let version: Value = got["data"]["notice"]["version"].clone();
            let grant =
                serde_json::json!({"granted": true, "notice_version": version, "channel": "paper"});
            // Người mới (không có yêu cầu hạn chế nào): đồng ý ghi ngay có hiệu lực.
            let fresh = Uuid::now_v7();
            let (status, state) = rest(
                &app,
                "PUT",
                &format!("/users/{fresh}/consents/{purpose}"),
                "dpo",
                Some(grant),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{state}");
            assert_eq!(state["data"]["effective"], true, "{state}");

            // Lần hai: database đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}

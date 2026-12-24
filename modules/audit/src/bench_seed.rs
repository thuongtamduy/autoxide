//! `autoxide task audit.bench_seed`: sinh audit log cỡ thật cho bài đo.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `audit_entry` của chính module
//! theo lô (không qua event: dữ liệu giả không cần bên nhận nào khác), mỗi dòng NỐI ĐÚNG chuỗi băm của khách như bộ ghi
//! (`crate::recorder`): `payload_hash` tính như bộ ghi, `chain_hash` ký HMAC bằng khoá chuỗi đang hoạt động
//! (`chain::link`), rồi dời đầu chuỗi `audit_chain` (đã ký) trong một transaction khoá đầu chuỗi. Nhờ vậy kiểm chuỗi
//! (`POST` / `GET /api/v1/audit/verification`, tools `audit.verify_chain` / `audit.get_verification`, `autoxide doctor`) nhận dữ liệu gieo là nguyên vẹn,
//! và event thật ghi sau đó nối tiếp được.
//!
//! Thời gian rải đều trong [`SPAN_DAYS`] ngày trước lúc chạy, tăng dần theo số thứ tự (như chuỗi thật), nằm trong thời
//! hạn lưu tối thiểu (12 tháng × 31 ngày, `crate::retention`): job `audit.purge` không xoá dòng nào lúc đo.
//!
//! Giới hạn: đầu chuỗi chỉ dời ở bước cuối. Lệnh dừng giữa chừng (lỗi, Ctrl-C) để lại các lô đã ghi sau đầu chuỗi: event
//! thật kế tiếp đụng index unique `sequence` và ghi audit của khách đó kẹt — chỉ gieo database đo, dừng thì gieo lại
//! từ database mới. Không chạy khi có máy chủ đang ghi vào database đó.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::{TimeUnit, Timestamp};
use autoxide_kernel::unstable::security::{DataKey, DataKeys};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use serde_json::json;
use uuid::Uuid;

use crate::chain::{self, ChainKeys};
use crate::entity::{AuditEntry, ChainHead};

/// Số dòng mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 2_000_000;

/// Khoảng thời gian rải dữ liệu (ngày): dưới thời hạn lưu tối thiểu 372 ngày, chừa một tháng cho đợt đo kéo dài.
const SPAN_DAYS: i64 = 330;

/// Số dòng có sẵn vẫn cho chạy: cài mới (tạo admin, gán quyền…) đã có vài dòng audit thật. Dữ liệu gieo nối tiếp sau
/// chúng; nhiều hơn mức này thì coi như database đã dùng thật — từ chối.
const SETUP_ENTRIES: i64 = 1_000;

/// Khoá trong file ID: một ít ID dòng mẫu (đọc một dòng) và ID ghi chú làm `subject` (lọc theo bản ghi).
pub(crate) const ENTRIES_KEY: &str = "audit.entries";
pub(crate) const NOTE_SUBJECTS_KEY: &str = "audit.note_subjects";

pub(crate) fn task(databases: TenantDirectory, keys: DataKeys) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` made-up audit log entries (default 2000000) for load tests, spread over the \
             last 330 days and chained and signed like real ones, so the chain check passes. Actors \
             come from the `users` and `admins` ids (admins get at least 2%); writes sample entry \
             ids under `audit.entries`. Refuses to run when the tenant already has more than 1000 \
             entries.",
            Arc::new(Seed { databases, keys }),
        ),
        Task::argument,
    )
}

struct Seed {
    databases: TenantDirectory,
    keys: DataKeys,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.databases, &crate::BENCH_SEED).await?;
        // Quyết định ghi hay không: đọc bản vừa commit, không đọc bản sao có thể trễ.
        let existing = tenant.db().read_latest().find::<AuditEntry>().count().await?;
        if existing > SETUP_ENTRIES {
            return Err(bench_seed::refused(&format!(
                "the tenant already has {existing} audit log entries; seed only a fresh database"
            )));
        }
        // Người dùng do `auth.bench_seed` viết; file hay khoá chưa có thì coi như rỗng (khách phụ).
        let users = bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default();
        let admins = bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        // Khoá lấy trước mọi transaction (như bộ ghi): không gọi nhà cung cấp khoá khi giữ transaction ghi.
        let keys = self.keys.for_tenant(&tenant);
        let mut known = chain::keys_of(&keys).await?;
        let key = chain::signing_key(&keys, &known).await?;
        if !known.contains_key(&key.id()) {
            known = chain::keys_of(&keys).await?;
        }
        let id = TenantKey::new(tenant.id());
        let start = checked_head(&tenant, id, &known).await?;
        let mut generator = Generator::new(&tenant, key.clone(), start.clone(), args.count, &users);
        generator.admins = admins;
        bench_seed::insert_generated(&tenant.db(), args.count, |index| generator.row(index))
            .await?;
        finish(&tenant, id, &key, &known, &start, &generator.head).await?;
        bench_seed::write_ids(&args.ids, ENTRIES_KEY, &generator.samples)?;
        bench_seed::write_ids(&args.ids, NOTE_SUBJECTS_KEY, &generator.note_subjects())?;
        Ok(format!(
            "Made {} audit log entries (chain now at {}); sample ids written to `{}`.",
            args.count,
            generator.head.sequence,
            args.ids.display()
        ))
    }
}

/// Đầu chuỗi hiện tại, đã kiểm ký đúng và không có lượt xoay khoá dở (như bộ ghi kiểm trước khi nối).
async fn checked_head(
    tenant: &TenantContext,
    id: TenantKey,
    known: &ChainKeys,
) -> Result<ChainHead, Error> {
    let transaction = tenant.db().begin_write().await?;
    let head = chain::lock_head(&transaction, id).await?;
    let state = chain::head_state(&head, id, known);
    if !matches!(state, chain::HeadState::Signed(_)) {
        transaction.rollback().await?;
        return Err(chain::head_refused(state));
    }
    if crate::forgotten::handover_pending(&transaction, id, &head, known).await? {
        transaction.rollback().await?;
        return Err(crate::forgotten::rotation_unfinished(id));
    }
    transaction.rollback().await?;
    Ok(head)
}

/// Dời đầu chuỗi tới dòng cuối đã gieo: khoá đầu chuỗi, kiểm nó vẫn là đầu lúc bắt đầu (không event thật nào chen
/// vào giữa), ký lại — một transaction.
async fn finish(
    tenant: &TenantContext,
    id: TenantKey,
    key: &DataKey,
    known: &ChainKeys,
    start: &ChainHead,
    last: &ChainHead,
) -> Result<(), Error> {
    if last.sequence == start.sequence {
        return Ok(());
    }
    let transaction = tenant.db().begin_write().await?;
    let head = chain::lock_head(&transaction, id).await?;
    if head.sequence != start.sequence || head.hash != start.hash {
        transaction.rollback().await?;
        return Err(Error::internal(
            "the audit chain moved while seeding (a real event was recorded); seed a database \
             no one is using",
        ));
    }
    chain::advance(&transaction, id, key, known, &head, last.sequence, &last.hash).await?;
    transaction.commit().await
}

/// Loại bản ghi làm `subject` của một hành động.
#[derive(Clone, Copy)]
enum Subject {
    /// Một người dùng bất kỳ (`auth.user:<id>`).
    User,
    /// Chính người làm (đăng nhập, đổi mật khẩu, tuỳ chọn thông báo).
    Actor,
    /// Bản ghi của một kho ID giả: tên loại, mã kho, cỡ kho tính theo `count` (chia cho số này).
    Pool(&'static str, u64, u64),
}

/// Hành động như event thật của các module nền: tên event, trọng số (phần nghìn), loại subject. Không có
/// `auth.user_deleted` (sẽ khiến bộ ghi coi các dòng về tài khoản đó là đã xoá dữ liệu) hay event mang email.
const ACTIONS: &[(&str, u64, Subject)] = &[
    ("auth.signed_in", 200, Subject::Actor),
    ("auth.signed_out", 50, Subject::Actor),
    ("auth.user_updated", 60, Subject::User),
    ("auth.user_created", 10, Subject::User),
    ("auth.password_changed", 10, Subject::Actor),
    ("auth.user_roles_changed", 10, Subject::User),
    ("auth.api_key_created", 10, Subject::Pool("auth.api_key", 1, 2_000)),
    ("auth.role_updated", 5, Subject::Pool("auth.role", 2, 100_000)),
    ("notes.note_created", 150, Subject::Pool("notes.note", 3, 8)),
    ("notes.note_updated", 150, Subject::Pool("notes.note", 3, 8)),
    ("notes.note_deleted", 20, Subject::Pool("notes.note", 3, 8)),
    ("files.file_uploaded", 100, Subject::Pool("files.file", 4, 10)),
    ("files.file_updated", 30, Subject::Pool("files.file", 4, 10)),
    ("files.file_deleted", 10, Subject::Pool("files.file", 4, 10)),
    ("organizations.unit_updated", 20, Subject::Pool("organizations.unit", 5, 100_000)),
    ("organizations.group_members_changed", 15, Subject::Pool("organizations.group", 6, 50_000)),
    ("webhooks.endpoint_updated", 10, Subject::Pool("webhooks.endpoint", 7, 100_000)),
    ("privacy.consent_recorded", 40, Subject::Pool("privacy.purpose", 8, 200_000)),
    ("notifications.preferences_updated", 30, Subject::Actor),
    ("notifications.template_updated", 10, Subject::Pool("notifications.template", 9, 100_000)),
    ("auth.sessions_revoked", 60, Subject::Actor),
];

/// Loại bên làm, phần nghìn: phần lớn là người, còn lại agent, service account, hệ thống, khách vãng lai.
const KINDS: &[(&str, u64)] =
    &[("user", 850), ("agent", 50), ("service", 30), ("system", 50), ("public", 20)];

/// Sinh từng dòng theo thứ tự chuỗi, giữ đầu chuỗi đang dời (dòng sau băm nối dòng trước).
struct Generator {
    tenant: TenantKey,
    root: Uuid,
    key: DataKey,
    head: ChainHead,
    random: Pseudo,
    users: Vec<Uuid>,
    admins: Vec<Uuid>,
    /// Phần nghìn số dòng do admin làm: ít nhất 2 %, và đủ ~3000 dòng khi `count` nhỏ (tối đa một nửa).
    admin_share: u64,
    count: u64,
    /// Mốc đầu và độ dài khoảng thời gian (micro giây).
    start_us: i64,
    span_us: i64,
    samples: Vec<Uuid>,
    sample_every: u64,
}

impl Generator {
    fn new(
        tenant: &TenantContext,
        key: DataKey,
        head: ChainHead,
        count: u64,
        users: &[Uuid],
    ) -> Self {
        let now = Timestamp::now().as_unix_micros();
        let span_us = SPAN_DAYS * 86_400 * 1_000_000;
        // Kết thúc một phút trước lúc chạy: `recorded_at` cộng thêm vài trăm mili giây vẫn ở quá khứ.
        let start_us = now - 60_000_000 - span_us;
        // Không có người dùng gieo sẵn: một kho người giả, để lọc theo `actor_user_id` vẫn có ý nghĩa.
        let users = if users.is_empty() {
            (0..1_000).map(|index| pool_id(0, index, start_us)).collect()
        } else {
            users.to_vec()
        };
        let admin_share = (3_000_000 / count.max(1)).clamp(20, 500);
        Generator {
            tenant: TenantKey::new(tenant.id()),
            root: root_of(tenant.id()).as_uuid(),
            key,
            head,
            random: Pseudo::new(0xA0D1_7000),
            users,
            admins: Vec::new(),
            admin_share,
            count,
            start_us,
            span_us,
            samples: Vec::new(),
            sample_every: (count / 200).max(1),
        }
    }

    /// Người làm: admin theo [`admin_share`](Self::admin_share) (khi có), còn lại người dùng bất kỳ.
    fn person(&mut self) -> Uuid {
        if !self.admins.is_empty() && self.random.below(1_000) < self.admin_share {
            return any(&mut self.random, &self.admins);
        }
        any(&mut self.random, &self.users)
    }

    /// ID thứ `index` của kho `tag` (cỡ `count / per`, ít nhất 20).
    fn pooled(&mut self, tag: u64, per: u64) -> Uuid {
        let size = (self.count / per).max(20);
        pool_id(tag, self.random.below(size), self.start_us)
    }

    /// Vài ID ghi chú đầu kho (bài đo lọc `subject=notes.note:<id>`).
    fn note_subjects(&self) -> Vec<Uuid> {
        (0..20).map(|index| pool_id(3, index, self.start_us)).collect()
    }

    /// Dòng thứ `index`, đã nối vào chuỗi sau dòng trước.
    fn row(&mut self, index: u64) -> AuditEntry {
        let (action, _, subject_kind) = pick(&mut self.random, ACTIONS, |item| item.1).unwrap_or((
            "auth.signed_in",
            1,
            Subject::Actor,
        ));
        let module = action.split('.').next().unwrap_or(action);
        // Đăng nhập / đăng xuất / đổi mật khẩu luôn do chính người đó; còn lại theo phân bố loại bên làm.
        let kind = if matches!(subject_kind, Subject::Actor) {
            "user"
        } else {
            pick(&mut self.random, KINDS, |item| item.1).map_or("user", |item| item.0)
        };
        let (user, api_key) = match kind {
            "user" => (Some(self.person()), None),
            "agent" => {
                (Some(self.person()), Some(pool_id(1, self.random.below(2_000), self.start_us)))
            }
            "service" => (
                Some(pool_id(10, self.random.below(10), self.start_us)),
                Some(pool_id(1, self.random.below(2_000), self.start_us)),
            ),
            _ => (None, None),
        };
        let (subject, org_id) = match subject_kind {
            Subject::Actor => (user.map(|id| format!("auth.user:{id}")), self.root),
            Subject::User => {
                let id = self.person();
                (Some(format!("auth.user:{id}")), self.root)
            }
            Subject::Pool(name, tag, per) => {
                let id = self.pooled(tag, per);
                // Một phần nhỏ bản ghi thuộc nút con của cây tổ chức: sự kiện về đơn vị nằm ở chính đơn vị đó, 5 % bản
                // ghi khác ở một trong các đơn vị đó (kho 20 đơn vị, cùng kho với subject `organizations.unit`).
                let org = if tag == 5 {
                    id
                } else if self.random.below(100) < 5 {
                    self.pooled(5, 100_000)
                } else {
                    self.root
                };
                (Some(format!("{name}:{id}")), org)
            }
        };
        let (before, after, details) = payload(action, &mut self.random, index);
        let payload_hash =
            chain::payload_hash(before.as_deref(), after.as_deref(), details.as_deref());
        // Thời gian tăng theo số thứ tự (rải đều, lệch ngẫu nhiên trong một bước), lưu ở micro giây như bộ ghi.
        let step = (self.span_us / i64::try_from(self.count.max(1)).unwrap_or(i64::MAX)).max(1);
        let offset = i128::from(self.span_us) * i128::from(index) / i128::from(self.count.max(1));
        let jitter =
            i64::try_from(self.random.below(u64::try_from(step).unwrap_or(1))).unwrap_or(0);
        let occurred_us = self.start_us + i64::try_from(offset).unwrap_or(0) + jitter;
        let occurred = micros(occurred_us);
        let recorded =
            micros(occurred_us + 50_000 + i64::try_from(self.random.below(400_000)).unwrap_or(0));
        let row = AuditEntry {
            id: bench_seed::id_at(occurred, &mut self.random),
            tenant_id: self.tenant,
            module: module.to_owned(),
            action: action.to_owned(),
            actor_user_id: user,
            actor_api_key_id: api_key,
            actor_kind: Some(kind.to_owned()),
            subject,
            org_id,
            before,
            after,
            details,
            occurred_at: occurred,
            recorded_at: recorded,
            sequence: None,
            payload_hash: Some(payload_hash),
            chain_hash: None,
            chain_key_id: None,
            request_id: None,
            client_ip: None,
            client_port: None,
            origin_mac: None,
        };
        let linked = chain::link(&self.key, self.tenant, &self.head, &row);
        self.head.sequence = linked.sequence.unwrap_or(self.head.sequence + 1);
        self.head.hash = linked.chain_hash.clone().unwrap_or_default();
        if index.is_multiple_of(self.sample_every) {
            self.samples.push(linked.id);
        }
        linked
    }
}

/// Phần tử chọn theo trọng số `weight` của `items`; `None` khi `items` rỗng.
fn pick<T: Copy>(random: &mut Pseudo, items: &[T], weight: fn(&T) -> u64) -> Option<T> {
    let total: u64 = items.iter().map(weight).sum();
    let mut left = random.below(total);
    for item in items {
        if left < weight(item) {
            return Some(*item);
        }
        left -= weight(item);
    }
    items.first().copied()
}

/// Một ID bất kỳ của `ids` (rỗng: ID rỗng — không xảy ra, kho người dùng luôn có người).
fn any(random: &mut Pseudo, ids: &[Uuid]) -> Uuid {
    let index = usize::try_from(random.below(ids.len() as u64)).unwrap_or(0);
    ids.get(index).copied().unwrap_or_default()
}

/// ID thứ `index` của kho `tag`: tất định (cùng `tag`, `index` cho cùng ID ở mọi dòng), dạng UUIDv7 như ID thật.
fn pool_id(tag: u64, index: u64, start_us: i64) -> Uuid {
    let mut random = Pseudo::new((tag << 40) ^ index ^ 0x5EED);
    let millis = start_us / 1_000 - i64::try_from(index).unwrap_or(0);
    bench_seed::id_at(micros(millis * 1_000), &mut random)
}

/// Thời điểm `us` micro giây sau mốc Unix (ngoài khoảng hợp lệ: lúc này — không xảy ra với khoảng đã tính).
fn micros(us: i64) -> Timestamp {
    Timestamp::from_unix_micros(us)
        .unwrap_or_else(Timestamp::now)
        .truncate_to(TimeUnit::Microsecond)
}

/// `before` / `after` / `details` dạng JSON chữ như bộ ghi tách từ payload event (không mang email hay bí mật).
fn payload(
    action: &str,
    random: &mut Pseudo,
    index: u64,
) -> (Option<String>, Option<String>, Option<String>) {
    let text = |value: serde_json::Value| Some(value.to_string());
    match action {
        "auth.signed_in" => {
            let method = if random.below(4) == 0 { "passkey" } else { "password" };
            (None, None, text(json!({ "method": method })))
        }
        "auth.signed_out" | "auth.password_changed" | "auth.sessions_revoked" => (None, None, None),
        "auth.user_created" | "auth.user_updated" => {
            let (old, new) = (random.sentence(2), random.sentence(2));
            let before =
                (action == "auth.user_updated").then(|| json!({ "name": old }).to_string());
            (before, text(json!({ "name": new })), None)
        }
        "notes.note_created" => (None, text(json!({ "title": random.sentence(4) })), None),
        "notes.note_updated" => (
            text(json!({ "title": random.sentence(4) })),
            text(json!({ "title": random.sentence(4), "body_length": random.below(4_000) })),
            None,
        ),
        "files.file_uploaded" => (
            None,
            text(json!({
                "name": format!("{}-{index}.pdf", random.sentence(1)),
                "size": 1_000 + random.below(5_000_000),
                "content_type": "application/pdf",
            })),
            None,
        ),
        "organizations.unit_updated" | "notifications.template_updated" => (
            text(json!({ "name": random.sentence(2) })),
            text(json!({ "name": random.sentence(2) })),
            None,
        ),
        "auth.user_roles_changed" | "organizations.group_members_changed" => {
            (None, None, text(json!({ "added": random.below(5), "removed": random.below(3) })))
        }
        "privacy.consent_recorded" => {
            (None, text(json!({ "granted": random.below(10) != 0, "version": 1 })), None)
        }
        _ => (None, None, text(json!({ "reason": random.sentence(3) }))),
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::unstable::security::DataKeys;
    use autoxide_testkit::bench_seed::{ADMINS_KEY, CONFIRM, USERS_KEY};
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::Value;

    use super::*;

    async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
        let answer = app.get(uri).token("auditor").send().await.unwrap();
        (answer.status_code(), serde_json::from_slice(answer.body()).unwrap())
    }

    #[tokio::test]
    async fn sinh_chuoi_hop_le_roi_tu_choi_chay_lan_hai() {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test)
                .user("auditor", 9, &["audit.read", "audit.verify"])
                .module(crate::declared_events::Declared("notes", &["notes.note_updated"]))
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let admin = Uuid::from_u128(9);
            let users: Vec<Uuid> = (0..50).map(|_| Uuid::now_v7()).collect();
            bench_seed::write_ids(&ids, USERS_KEY, &users).unwrap();
            bench_seed::write_ids(&ids, ADMINS_KEY, &[admin]).unwrap();
            let keys = (*app.api::<DataKeys>().unwrap()).clone();
            let task = task(
                app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
                keys.clone(),
            );
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 1500 audit log entries"), "{report}");
            assert!(!bench_seed::read_ids(&ids, ENTRIES_KEY).unwrap().is_empty());
            let tenant = app.default_tenant();
            let rows = tenant.db().read().find::<AuditEntry>().count().await.unwrap();
            assert_eq!(rows, 1500);

            // Chuỗi băm nhận dữ liệu gieo: kiểm qua API như người vận hành.
            let verified = crate::query_tests::verified(&app, "auditor").await;
            assert_eq!(verified["data"]["status"], "intact", "{verified}");
            assert_eq!(verified["data"]["entries"], 1500);

            // Event thật ghi sau đó nối tiếp được, chuỗi vẫn nguyên.
            let recorder = crate::recorder::Recorder::new(keys);
            let event = autoxide_kernel::event::Delivered::new(
                tenant.clone(),
                "notes",
                "notes.note_created".to_owned(),
                json!({"after": {"title": "x"}}),
            )
            .actor(autoxide_kernel::event::Actor::user(admin))
            .occurred_at(Timestamp::now());
            autoxide_kernel::event::EventHandler::handle(&recorder, &event).await.unwrap();
            let verified = crate::query_tests::verified(&app, "auditor").await;
            assert_eq!(verified["data"]["status"], "intact", "{verified}");
            assert_eq!(verified["data"]["entries"], 1501);

            // Mọi dòng trong thời hạn lưu: job dọn không xoá gì lúc đo.
            let cutoff =
                crate::retention::cutoff(Timestamp::now(), crate::retention::MINIMUM_MONTHS);
            let expired = tenant
                .db()
                .read()
                .find::<AuditEntry>()
                .filter(AuditEntry::RECORDED_AT.lt(cutoff))
                .count()
                .await
                .unwrap();
            assert_eq!(expired, 0);

            // Danh sách: mới nhất trước, lọc theo người làm (admin có phần lớn khi `count` nhỏ), trang sau bằng cursor.
            let (status, page) =
                get(&app, &format!("/api/v1/audit?actor_user_id={admin}&limit=50")).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let data = page["data"].as_array().unwrap();
            assert_eq!(data.len(), 50);
            assert!(data.windows(2).all(|pair| pair[0]["id"].as_str() > pair[1]["id"].as_str()));
            assert!(data.iter().all(|entry| entry["actor_user_id"] == json!(admin)));
            let cursor = page["pagination"]["next_cursor"].as_str().unwrap().to_owned();
            let (status, next) =
                get(&app, &format!("/api/v1/audit?actor_user_id={admin}&limit=50&cursor={cursor}"))
                    .await;
            assert_eq!(status, StatusCode::OK, "{next}");
            assert!(next["data"][0]["id"].as_str() < data[49]["id"].as_str());
            let (_, notes) = get(&app, "/api/v1/audit?action=notes.note_updated&limit=5").await;
            assert_eq!(notes["data"].as_array().unwrap().len(), 5, "{notes}");
            assert!(notes["data"][0]["before"]["title"].is_string(), "{notes}");

            // Lần hai: khách đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn tron_so_trong_so_hanh_dong_la_mot_nghin() {
        assert_eq!(ACTIONS.iter().map(|item| item.1).sum::<u64>(), 1_000);
        assert_eq!(KINDS.iter().map(|item| item.1).sum::<u64>(), 1_000);
    }
}

//! Neo chuỗi audit ra ngoài: mỗi 15 phút, với mỗi khách có dòng mới, job
//! `audit.anchor` ký một checkpoint `{khách, số thứ tự, mã băm, lúc}` bằng khoá Ed25519 của khách (khoá `sign`, bọc
//! bằng khoá bản cài) và gửi qua `AuditAnchor` tới nơi người ghi được database không sửa được. Xoá đuôi chuỗi, đặt lại
//! đầu chuỗi đã ký cũ, hay dựng lại cả chuỗi trước một checkpoint đều lộ: doctor so checkpoint mới nhất, task
//! `audit.verify_anchors` so mọi checkpoint.
//!
//! Nơi lưu: module bộ nối công bố `dyn AuditAnchor` (S3 Object Lock, webhook tới hệ thống của khách, dịch vụ đóng dấu
//! thời gian; khai `Manifest::provides::<dyn AuditAnchor>()`, audit dùng nó nếu có qua `Manifest::optional`), hay thư
//! mục có sẵn `AUTOXIDE_AUDIT_ANCHOR_DIR` (ổ gắn ngoài, ghi một lần). Có cả hai là lỗi khởi động (như máy quét virus
//! của `files`): không âm thầm bỏ một nơi lưu người vận hành đã cấu hình. Không có thì tắt — không có nơi ngoài nào
//! chắc chắn có sẵn.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::db::{Handle, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::security::{
    AuditAnchor, Checkpoint, DataKey, DataKeys, DataKeysOn, KeyKind,
};
use autoxide_kernel::unstable::tenancy::TenantDirectory;

use crate::chain::{self, HEAD};
use crate::entity::{AuditEntry, ChainHead};

/// Purpose của khoá ký checkpoint (`kernel_data_keys`, loại `sign`).
pub(crate) const SIGN_PURPOSE: &str = "kernel.audit_anchor";
/// Loại job (và tên lịch) ký checkpoint.
pub(crate) const ANCHOR_JOB: &str = "audit.anchor";
/// Chu kỳ ký checkpoint.
pub(crate) const EVERY: Duration = Duration::from_secs(15 * 60);
/// Dòng audit quá tuổi này mà chưa có checkpoint thì doctor báo (ba chu kỳ: chịu được một lượt trễ, một lượt lỗi).
pub(crate) const LATE: autoxide_kernel::time::Duration =
    autoxide_kernel::time::Duration::from_mins(45);
/// Hạn cho khách đang dời / đang khởi tạo (job bỏ qua khách đó cho tới khi xong).
pub(crate) const LATE_WHILE_MOVING: autoxide_kernel::time::Duration =
    autoxide_kernel::time::Duration::from_hours(24);

pub(crate) const ANCHOR_DIR: Setting = Setting::new(
    "AUTOXIDE_AUDIT_ANCHOR_DIR",
    "Directory where signed checkpoints of every tenant's audit chain are written every 15 \
     minutes (absolute path): put it on storage that whoever can write to the database cannot \
     rewrite (another machine, a write-once mount). Unset: no checkpoint, unless a connector \
     module provides another store; setting both is a startup error.",
)
.with_example("/mnt/audit-anchors");

/// Đọc `AUTOXIDE_AUDIT_ANCHOR_DIR` (tuỳ chọn): đường dẫn tuyệt đối.
pub(crate) fn read_dir(reader: &mut ConfigReader<'_>) -> Result<Option<PathBuf>, Invalid> {
    reader.optional_with(&ANCHOR_DIR, |raw| {
        let path = PathBuf::from(raw.trim());
        if path.is_absolute() { Ok(path) } else { Err("must be an absolute path".to_owned()) }
    })
}

/// Lịch ký checkpoint.
pub(crate) fn schedule() -> Schedule {
    Schedule::new(ANCHOR_JOB, ANCHOR_JOB, EVERY)
}

/// Nơi lưu checkpoint đang dùng, chọn một lần ở `start` (`choose`).
#[derive(Clone)]
pub(crate) struct Anchors {
    pub store: Option<Arc<dyn AuditAnchor>>,
}

impl Anchors {
    /// Nơi lưu của module bộ nối (`connector`, công bố `dyn AuditAnchor`) hay thư mục `AUTOXIDE_AUDIT_ANCHOR_DIR`;
    /// có cả hai là lỗi: người vận hành phải bỏ một bên, không để kernel âm thầm chọn.
    pub(crate) fn choose(
        connector: Option<Arc<dyn AuditAnchor>>,
        directory: Option<PathBuf>,
    ) -> Result<Self, Error> {
        let store = match (connector, directory) {
            (Some(connector), Some(_)) => {
                return Err(Error::internal(format!(
                    "a module provides an audit checkpoint store ({}) and {} is set too; unset {}, or \
                     leave the connector module out of AUTOXIDE_MODULES",
                    connector.name(),
                    ANCHOR_DIR.name,
                    ANCHOR_DIR.name
                )));
            }
            (Some(connector), None) => Some(connector),
            (None, Some(dir)) => Some(Arc::new(DirectoryAnchor { dir }) as Arc<dyn AuditAnchor>),
            (None, None) => None,
        };
        Ok(Anchors { store })
    }

    pub(crate) fn get(&self) -> Option<Arc<dyn AuditAnchor>> {
        self.store.clone()
    }
}

/// Nơi lưu có sẵn: `<thư mục>/<khách>/<số thứ tự 20 chữ số>.json`, mỗi file tạo một lần, không bao giờ ghi đè.
#[derive(Debug)]
pub(crate) struct DirectoryAnchor {
    pub dir: PathBuf,
}

#[autoxide_kernel::async_trait]
impl AuditAnchor for DirectoryAnchor {
    fn name(&self) -> &'static str {
        "directory"
    }

    async fn publish(&self, checkpoint: &Checkpoint) -> Result<(), Error> {
        let dir = self.dir.join(checkpoint.tenant.as_uuid().to_string());
        let path = dir.join(format!("{:020}.json", checkpoint.sequence));
        let content = serde_json::to_vec_pretty(checkpoint).map_err(Error::internal)?;
        let wanted = checkpoint.clone();
        blocking(move || {
            use std::io::Write as _;
            if !dir.exists() {
                std::fs::create_dir_all(&dir)?;
                // Thư mục mới của khách phải bền trên đĩa cùng checkpoint đầu tiên.
                #[cfg(unix)]
                if let Some(parent) = dir.parent() {
                    std::fs::File::open(parent)?.sync_all()?;
                }
            }
            // File tạm (tạo riêng), ghi đủ, `fsync`, rồi `hard_link` sang tên thật: không bao giờ ghi đè, không ai thấy
            // file ghi dở. Tên thật đã có (máy chủ khác vừa ghi) thì chỉ nhận khi cùng nội dung chuỗi.
            let temporary = dir.join(format!(".{}.tmp", uuid::Uuid::now_v7()));
            let mut file =
                std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
            file.write_all(&content)?;
            file.sync_all()?;
            drop(file);
            let linked = std::fs::hard_link(&temporary, &path);
            std::fs::remove_file(&temporary)?;
            #[cfg(unix)]
            std::fs::File::open(&dir)?.sync_all()?;
            match linked {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let existing: Checkpoint =
                        serde_json::from_slice(&std::fs::read(&path)?).map_err(invalid)?;
                    if existing.chain_hash == wanted.chain_hash {
                        Ok(())
                    } else {
                        Err(invalid("a different checkpoint already exists for this sequence"))
                    }
                }
                Err(error) => Err(error),
            }
        })
        .await
    }

    async fn tenants(&self) -> Result<Vec<TenantId>, Error> {
        let dir = self.dir.clone();
        blocking(move || {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(error),
            };
            let mut found = Vec::new();
            for entry in entries {
                let name = entry?.file_name();
                if let Ok(id) = uuid::Uuid::parse_str(&name.to_string_lossy()) {
                    found.push(TenantId::from_uuid(id));
                }
            }
            Ok(found)
        })
        .await
    }

    async fn latest(&self, tenant: TenantId) -> Result<Option<Checkpoint>, Error> {
        // Tên file là số thứ tự 20 chữ số: file lớn nhất theo tên là checkpoint mới nhất, chỉ đọc file đó.
        let dir = self.dir.join(tenant.as_uuid().to_string());
        blocking(move || {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            let mut newest: Option<String> = None;
            for entry in entries {
                let name = entry?.file_name().to_string_lossy().into_owned();
                if numbered(&name) && newest.as_ref().is_none_or(|current| name > *current) {
                    newest = Some(name);
                }
            }
            match newest {
                Some(name) => serde_json::from_slice(&std::fs::read(dir.join(name))?)
                    .map(Some)
                    .map_err(invalid),
                None => Ok(None),
            }
        })
        .await
    }

    async fn checkpoints(&self, tenant: TenantId) -> Result<Vec<Checkpoint>, Error> {
        let dir = self.dir.join(tenant.as_uuid().to_string());
        let mut found: Vec<Checkpoint> = blocking(move || {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(error),
            };
            let mut found = Vec::new();
            for entry in entries {
                let path = entry?.path();
                // Cùng bộ lọc với `latest`: chỉ file `<số thứ tự 20 chữ số>.json` (bỏ file tạm của lần ghi đang dở).
                if path.file_name().is_some_and(|name| numbered(&name.to_string_lossy())) {
                    let checkpoint: Checkpoint =
                        serde_json::from_slice(&std::fs::read(&path)?).map_err(invalid)?;
                    found.push(checkpoint);
                }
            }
            Ok(found)
        })
        .await?;
        found.sort_by_key(|checkpoint| checkpoint.sequence);
        Ok(found)
    }
}

/// Tên file checkpoint: số thứ tự 20 chữ số + `.json`.
fn numbered(name: &str) -> bool {
    name.len() == 25
        && name.ends_with(".json")
        && name.bytes().take(20).all(|byte| byte.is_ascii_digit())
}

/// Nội dung thư mục checkpoint không hợp lệ (xem [`blocking`]).
fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, error)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Error::internal(format!("audit anchor task: {error}")))?
        .map_err(|error| {
            // Nội dung thư mục sai (file checkpoint hỏng, checkpoint khác cùng số thứ tự): dấu hiệu bị sửa / rẽ nhánh,
            // không phải nơi lưu hỏng.
            if error.kind() == std::io::ErrorKind::InvalidData {
                chain_broken(format!("audit anchor directory: {error}"))
            } else {
                Error::internal(format!("audit anchor directory: {error}"))
            }
        })
}

/// Job `audit.anchor` của một database: ký checkpoint cho mọi khách có dòng mới từ checkpoint trước.
pub(crate) struct AnchorJob {
    pub anchors: Anchors,
    pub keys: DataKeys,
    /// Cửa sang khách của từng chuỗi tìm được (lý do `audit.anchor_checkpoints`).
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for AnchorJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(anchor) = self.anchors.get() else { return Ok(()) };
        // Lịch chạy một lần cho cả database, chỉ để biết khách nào có chuỗi; mỗi khách sau đó đọc đầu chuỗi qua
        // `tenant.db()` (đúng placement hiện tại — bản sao cũ để lại sau khi dời khách bị bỏ qua). Danh sách quyết khách
        // nào được ký: đọc bản đã commit mới nhất (bản sao trễ bỏ sót chuỗi vừa có dòng đầu tiên tới lượt sau).
        let tenants: Vec<(TenantKey,)> = job
            .sweep_all_tenants(&crate::cross_tenant::ANCHOR_CHECKPOINTS)?
            .read_latest()
            .find::<ChainHead>()
            .filter(ChainHead::NAME.eq(HEAD.to_owned()))
            .filter(ChainHead::SEQUENCE.gt(0))
            .select((ChainHead::TENANT_ID,))
            .all()
            .await?;
        // Một khách hỏng không chặn khách khác: ghi log, làm tiếp, báo lỗi ở cuối để job thử lại.
        let mut failed = 0;
        for (key,) in tenants {
            let id = TenantId::from_uuid(key.as_uuid());
            let tenant = match self
                .tenants
                .open_other_tenant(id, &crate::cross_tenant::ANCHOR_CHECKPOINTS)
                .await
            {
                // Khách đang dời / chưa xong khởi tạo: để lượt sau (khoá ký đầu tiên không được tạo trên bản
                // sắp bỏ). Khách đã xoá / gộp: không còn chuỗi để neo.
                Ok(tenant) => match tenant.status() {
                    autoxide_kernel::unstable::tenancy::TenantStatus::Active
                    | autoxide_kernel::unstable::tenancy::TenantStatus::Suspended
                    | autoxide_kernel::unstable::tenancy::TenantStatus::Maintenance => tenant,
                    _ => continue,
                },
                Err(error) => {
                    failed += 1;
                    tracing::error!(tenant_id = %id, code = error.code(), "audit anchor cannot open a tenant");
                    continue;
                }
            };
            // Checkpoint ký đầu chuỗi mới nhất đã commit (bản sao đọc trễ sẽ ký đầu chuỗi cũ, dòng mới chờ lượt sau).
            let keys = self.keys.for_tenant(&tenant);
            let outcome = checkpoint(anchor.as_ref(), &keys, &tenant.db().read_latest()).await;
            if let Err(error) = outcome {
                failed += 1;
                tracing::error!(tenant_id = %id, %error, "audit anchor failed for a tenant");
            }
        }
        if failed > 0 {
            return Err(Error::internal(format!(
                "audit checkpoints failed for {failed} tenant(s); see the log"
            )));
        }
        Ok(())
    }
}

/// Ký và gửi checkpoint cho chuỗi của khách mà `keys` gắn với (đọc qua `handle`) nếu có dòng mới từ checkpoint trước; `true`
/// khi đã gửi. Trước khi ký: đầu chuỗi phải ký đúng VÀ checkpoint trước phải còn khớp chuỗi — ký tiếp lên chuỗi đã bị
/// cắt đuôi (đặt lại đầu chuỗi cũ rồi ghi tiếp) là "rửa" nó.
pub(crate) async fn checkpoint<H: Handle>(
    anchor: &dyn AuditAnchor,
    keys: &DataKeysOn,
    handle: &H,
) -> Result<bool, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    let id = keys.tenant();
    let tenant = TenantKey::new(id);
    let Some(head) = handle
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .one()
        .await?
    else {
        return Ok(false);
    };
    let known = chain::keys_of(keys).await?;
    let state = chain::head_state(&head, tenant, &known);
    if !matches!(state, chain::HeadState::Signed(_)) {
        return Err(chain_broken(format!(
            "the audit chain head is not validly signed ({state:?})"
        )));
    }
    if let Some(latest) = anchor.latest(id).await.map_err(|error| unavailable(anchor, error))? {
        let sign_keys = sign_keys(keys).await?;
        if let Some(reason) = check(handle, tenant, &latest, &sign_keys).await? {
            return Err(chain_broken(format!(
                "the audit chain does not match checkpoint #{}: {reason}",
                latest.sequence
            )));
        }
        if latest.sequence >= head.sequence {
            return Ok(false);
        }
    }
    let key = keys.active(SIGN_PURPOSE, KeyKind::Sign).await?;
    let checkpoint = Checkpoint::sign(id, head.sequence, &head.hash, Timestamp::now(), &key)?;
    anchor.publish(&checkpoint).await.map_err(|error| unavailable(anchor, error))?;
    Ok(true)
}

/// Chuỗi audit của khách không kiểm được (đầu chuỗi ký sai, chuỗi không khớp checkpoint ngoài): không ký checkpoint
/// mới — ký lên chuỗi đã bị sửa là "rửa" nó. Lỗi trạng thái (409, mã ổn định), không phải lỗi máy chủ: người vận hành
/// phải tìm nguyên nhân; xoá hẳn khách dừng ở đây (`erase_seal.rs`) cho tới khi chuỗi kiểm lại được. `detail` chỉ vào
/// log.
pub(crate) fn chain_broken(detail: String) -> Error {
    // Lỗi 4xx không được lớp HTTP ghi kèm nguyên nhân: ghi chi tiết (dòng / checkpoint hỏng) ngay đây cho người vận hành.
    tracing::error!(detail = %detail, "the audit chain does not verify; no checkpoint signed");
    Error::conflict(
        "audit.chain_broken",
        "The tenant's audit log does not verify against its signed chain head or its last outside checkpoint, so \
         no new checkpoint is signed (and the tenant cannot be erased: nothing was deleted). Run the audit \
         verification (`POST /api/v1/audit/verification` as the tenant, or `{program} doctor`) to find the first \
         broken entry; if a rollback was left half done, run it again, then `{program} migrate up`; if the checkpoint \
         store was changed, restore it. A log that was tampered with is evidence: keep it and investigate before \
         trying again.",
    )
    .with_source(detail)
}

/// Nơi lưu checkpoint trả lỗi máy chủ (thư mục không ghi / đọc được, dịch vụ ngoài lỗi): 503 có mã ổn định để người gọi
/// (lượt xoá khách) biết thử lại sau khi sửa nơi lưu. Lỗi đã có mã riêng của module bộ nối thì giữ nguyên.
fn unavailable(anchor: &dyn AuditAnchor, error: Error) -> Error {
    if error.kind() != autoxide_kernel::error::ErrorKind::Internal {
        return error;
    }
    Error::unavailable(
        "audit.anchor_unavailable",
        "The audit checkpoint store `{store}` cannot be read or written; nothing was deleted. Fix the store \
         (`AUTOXIDE_AUDIT_ANCHOR_DIR` or the connector module that provides it), then try again.",
    )
    .with_param("store", anchor.name())
    .with_source(error)
}

/// Mọi khoá ký checkpoint của khách mà `keys` gắn với (kể cả khoá đã nghỉ).
pub(crate) async fn sign_keys(keys: &DataKeysOn) -> Result<Vec<DataKey>, Error> {
    keys.all(SIGN_PURPOSE, KeyKind::Sign).await
}

/// [`sign_keys`] cho bước kiểm: khoá ký bị sửa tay thành `Err(lý do)` để báo chuỗi hỏng
/// ([`crate::chain::unless_tampered`]).
pub(crate) async fn sign_keys_to_verify(
    keys: &DataKeysOn,
) -> Result<std::result::Result<Vec<DataKey>, &'static str>, Error> {
    crate::chain::unless_tampered(sign_keys(keys).await, crate::chain::SIGN_KEY_TAMPERED)
}

/// Kiểm `checkpoint` với chuỗi của khách `tenant` đọc qua `handle`: ký bởi một khoá ký của khách, và chuỗi còn đúng dòng
/// đó với đúng mã băm. `None` khi khớp; không thì lý do.
pub(crate) async fn check<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    checkpoint: &Checkpoint,
    sign_keys: &[DataKey],
) -> Result<Option<&'static str>, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    if checkpoint.tenant.as_uuid() != tenant.as_uuid()
        || !sign_keys.iter().any(|key| checkpoint.is_signed_by(key))
    {
        return Ok(Some(
            "a checkpoint does not verify with this tenant's checkpoint keys (the checkpoint or the \
             key rows were changed)",
        ));
    }
    if checkpoint.sequence == 0 {
        return Ok(None);
    }
    let row = handle
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::SEQUENCE.eq(Some(checkpoint.sequence)))
        .one()
        .await?;
    // Dòng không còn: hợp lệ chỉ khi nằm trong đoạn đã xoá theo thời hạn lưu (mốc neo ở đầu chuỗi, trong chữ ký của nó
    // — kiểm chuỗi báo đầu chuỗi bị sửa); đúng dòng mốc thì mã băm phải khớp.
    if row.is_none() {
        let head = handle
            .find::<ChainHead>()
            .filter(ChainHead::TENANT_ID.eq(tenant))
            .filter(ChainHead::NAME.eq(HEAD.to_owned()))
            .one()
            .await?;
        if let Some(Ok(Some(pruned))) = head.as_ref().map(chain::pruned_of) {
            if checkpoint.sequence < pruned.sequence {
                return Ok(None);
            }
            if checkpoint.sequence == pruned.sequence {
                return Ok((pruned.hash != checkpoint.chain_hash).then_some(
                    "the chain differs from a checkpoint (it was rebuilt or rolled back)",
                ));
            }
        }
    }
    Ok(match row {
        None => Some("an entry covered by a checkpoint is missing (the chain was cut back)"),
        Some(row) if row.chain_hash.as_deref() != Some(checkpoint.chain_hash.as_str()) => {
            Some("the chain differs from a checkpoint (it was rebuilt or rolled back)")
        }
        Some(_) => None,
    })
}

#[cfg(test)]
#[path = "anchor_tests.rs"]
mod tests;

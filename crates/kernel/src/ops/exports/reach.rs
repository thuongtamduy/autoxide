//! What a file was allowed to hold, and whether it may still be handed out. The file holds what the person could see
//! while it was made; since then they may have lost a permission, a role, a unit or a record shared with them, or come
//! back with an API key that reaches less.
//
// Vì sao so toàn bộ quyền chứ không chỉ permission của exporter: hàm đọc của module có thể mở thêm cột theo một permission khác
// (vd không che số điện thoại); kernel không biết permission nào đã dùng, nên thiếu bất kỳ cái nào thì không giao file
// cũ — người đó xuất lại là có file đúng quyền hiện tại.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::access::share::ShareRow;
use crate::access::{Principal, PrincipalSnapshot, Recheck, ShareSubject};
use crate::db::{Cond, Queries as _};
use crate::error::Error;
use crate::tenancy::{OrgId, OrgTree, TenantContext};
use crate::time::{Duration, Timestamp};

/// How far before the start of the file an ended share still counts: its time is written before its transaction commits,
/// and servers' clocks differ a little.
const SETTLE: Duration = Duration::from_secs(10);

/// The reach of the person when the file was started, kept with the run (JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Reach {
    principal: PrincipalSnapshot,
    /// When it was taken, before the first row was read.
    since: Timestamp,
    /// The units of each branch the person reached: moving a unit out of the branch changes no grant.
    branches: Vec<(Uuid, Vec<Uuid>)>,
}

impl Reach {
    /// What `principal` reaches from `since` (a moment just before they were checked).
    pub(super) async fn of(
        tenant: &TenantContext,
        principal: &Principal,
        since: Timestamp,
    ) -> Result<Self, Error> {
        let mut branches = Vec::new();
        for branch in principal.branches() {
            branches.push((branch.as_uuid(), units(tenant, branch).await?));
        }
        Ok(Reach { principal: principal.snapshot(), since, branches })
    }

    /// When it was taken.
    pub(super) fn since(&self) -> Timestamp {
        self.since
    }

    /// Whether a unit joined one of the branches: rows read from now on would hold something this does not know of.
    pub(super) async fn gained_units(&self, tenant: &TenantContext) -> Result<bool, Error> {
        for (branch, then) in &self.branches {
            let now = units(tenant, OrgId::from_uuid(*branch)).await?;
            if now.iter().any(|unit| then.binary_search(unit).is_err()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `Ok` when `now` still reaches everything; otherwise 403 `export_access_narrowed`.
    pub(super) async fn check(
        &self,
        recheck: &Recheck,
        tenant: &TenantContext,
        now: &Principal,
    ) -> Result<(), Error> {
        let then = self.principal.restore();
        if recheck.keeps_reach(tenant, &then, now).await?
            && !self.lost_units(tenant).await?
            && !self.lost_shares(tenant, &then).await?
        {
            return Ok(());
        }
        Err(Error::forbidden(
            "export_access_narrowed",
            "What you may see with this sign-in or API key is narrower than when this export was made. Start the \
             export again to get a file of what you may see now.",
        ))
    }

    /// Whether a unit left one of the branches.
    async fn lost_units(&self, tenant: &TenantContext) -> Result<bool, Error> {
        for (branch, then) in &self.branches {
            let now = units(tenant, OrgId::from_uuid(*branch)).await?;
            if then.iter().any(|unit| now.binary_search(unit).is_err()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a record share the person had (their own, of a role, of a unit, of the API key) ended since.
    //
    // Hỏi "có chia sẻ nào đã kết thúc từ lúc đó" thay vì giữ danh sách: bắt được cả chia sẻ có thêm rồi mất giữa lúc đang đọc.
    // Dòng đã kết thúc còn nằm lại `AUTOXIDE_SYNC_RETENTION_DAYS`; hạn giữ file không bao giờ dài hơn (`ExportSettings`).
    async fn lost_shares(&self, tenant: &TenantContext, then: &Principal) -> Result<bool, Error> {
        let from = self.since - SETTLE;
        let mut subjects = then.share_subjects();
        subjects.extend(then.api_key_id().map(ShareSubject::ApiKey));
        // Theo khúc: dưới trần tham số của SQLite và Postgres dù người đó có bao nhiêu role, nút.
        for chunk in subjects.chunks(200) {
            let mut mine = Cond::any();
            for subject in chunk {
                mine = mine.with(
                    Cond::all()
                        .with(ShareRow::SUBJECT_KIND.eq(subject.kind().to_owned()))
                        .with(ShareRow::SUBJECT_ID.eq(subject.id())),
                );
            }
            // Chỉ tính chia sẻ CÒN hiệu lực lúc bắt đầu: dọn một chia sẻ đã hết hạn từ trước không làm mất gì.
            let was_live = Cond::any()
                .with(ShareRow::EXPIRES_AT.is_null())
                .with(ShareRow::EXPIRES_AT.gte(Some(from)));
            let ended = Cond::any()
                .with(ShareRow::ENDED_AT.gte(Some(from)))
                .with(ShareRow::EXPIRES_AT.lte(Some(Timestamp::now())));
            let lost = tenant
                .db()
                .read_latest()
                .find::<ShareRow>()
                .filter(mine)
                .filter(was_live)
                .filter(ended)
                .exists()
                .await?;
            if lost {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The units of the branch of `branch`, sorted.
async fn units(tenant: &TenantContext, branch: OrgId) -> Result<Vec<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let mut units: Vec<Uuid> = OrgTree::descendants(&read, tenant.id(), &[branch])
        .await?
        .iter()
        .map(OrgId::as_uuid)
        .collect();
    units.sort_unstable();
    Ok(units)
}

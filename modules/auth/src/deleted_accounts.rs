//! Dấu "tài khoản này đã bị xoá" (`auth_deleted_account`, chỉ ID), và lần xoá nào tính cho khách nào.
//!
//! Một ID người có ba trạng thái: còn tài khoản; đã xoá tài khoản (có dòng ở đây); không biết — ID chưa từng là tài khoản, khách giữ tài
//! khoản đã bị xoá hẳn, database khôi phục từ bản cũ, tài khoản xoá trước khi có bảng này. Không thấy tài khoản KHÔNG phải là đã xoá: chỉ
//! trạng thái thứ hai mới cho phép dọn dữ liệu của người đó (`presence.rs`).
//!
//! Dọn dữ liệu của ai ở một khách cần đủ ba điều: một lần xoá TÍNH CHO khách đó (bên dưới), và sau lần ấy họ không thể vào làm ở đó bằng tài khoản
//! khác ([`counting_for`]); không còn tài khoản ở đâu; và họ mất tài khoản cuối cùng vì chính họ bỏ nó ([`Found::departed`]). Sau một lượt tách, một
//! người có thể có tài khoản ở hai khách; xoá một cái không phải là rời đi, và cái kia có thể mất vì khách của nó bị xoá hẳn chứ không vì họ xin.
//!
//! Lần xoá là yêu cầu gửi tới MỘT khách (bên kiểm soát), nên chỉ tính cho dữ liệu khách đó giữ lúc ấy:
//!
//! - **chính khách đó**, tới khi nó nhận dữ liệu của khách khác trong một lượt gộp ([`after_merge`]): dữ liệu vừa sang không phải thứ người đó
//!   đã xin xoá. Tách thì dấu có từ trước được chép cho khách mới: nó nói về đúng phần dữ liệu đi theo;
//! - **khách mà nhân sự của nó vào làm** ([`Realm::Staff`](autoxide_kernel::access::Realm)): khách con, sandbox, mọi khách với nhân sự nền
//!   tảng. Ở đó họ chỉ là người của khách nhà. Trừ khi dữ liệu hai khách từng ở chung một chỗ (khách này tách từ khách kia, hay cả hai có
//!   phần của một khách thứ ba, vd. khách cũ đã gộp vào khách nhà bây giờ): từ lúc tách, hai bên là hai bên kiểm soát, dữ liệu về người đó
//!   có thể sang bằng lượt tách chứ không do họ vào làm. Tài khoản tạo sau lượt cuối đưa dữ liệu tới đây (và sau lượt đưa tài khoản từ
//!   đây sang khách nhà, nếu có) thì chắc chắn do vào làm. Cũng chỉ cho thứ khách đó giữ lúc ấy: một lượt gộp vào sau lần xoá thì hết tính.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::{TenantHomes, TenantSources, TenantStatus};
use uuid::Uuid;

use crate::cross_tenant::{HOME_TENANT, PLATFORM};
use crate::role::entity::RoleRow;
use crate::user::entity::UserRow;

/// Một người đã xoá tài khoản ở đây, hay đã xin khách này xoá dữ liệu của họ (`auth_deleted_account`). Khoá chính (`tenant_id`, `user_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_deleted_account", scope = tenant)]
pub(crate) struct DeletedAccountRow {
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// Tài khoản nhân sự: người vào được khách khác bằng nó.
    pub staff: bool,
    /// Lần xoá tài khoản tính cho dữ liệu của chính khách này.
    pub applies_here: bool,
    /// Đã xác nhận: lúc đó không khách nào khác có tài khoản của người này ([`confirm_last`]).
    pub last_account: bool,
    /// Lần xoá tài khoản ở khách này. `None`: chỉ có lời xin xoá.
    pub account_deleted_at: Option<Timestamp>,
    /// Người không có tài khoản ở đâu xin khách này xoá dữ liệu của họ. Lời xin chỉ nói về khách này.
    pub erasure_requested_at: Option<Timestamp>,
}

/// Lượt tách / gộp và lúc tạo tài khoản do hai máy ghi giờ: chỉ coi là "tạo sau" khi cách nhau hơn chừng này.
const CLOCK_MARGIN: Duration = Duration::from_hours(24);

/// Lệch giờ giữa máy xoá tài khoản và máy xoá hẳn một khách: gần nhau hơn chừng này thì coi như khách mất sau.
const CLOCK_SKEW: Duration = Duration::from_mins(5);

/// Lần xoá tài khoản để ghi dấu.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deletion {
    /// Tài khoản nhân sự.
    pub staff: bool,
    /// Xem [`DeletedAccountRow::last_account`]. Chưa biết thì là `false`.
    pub last_account: bool,
}

/// Ghi trong `transaction` xoá tài khoản `user_id` của `tenant`. Dấu cũ (tài khoản trở lại qua một lượt gộp rồi bị xoá lần nữa) thành dấu mới; lời
/// xin xoá đã có thì ở lại.
pub(crate) async fn record(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    deletion: Deletion,
) -> Result<(), Error> {
    let row = DeletedAccountRow {
        tenant_id: TenantKey::new(tenant.id()),
        user_id,
        staff: deletion.staff,
        applies_here: true,
        last_account: deletion.last_account,
        account_deleted_at: Some(Timestamp::now()),
        erasure_requested_at: None,
    };
    let key = [DeletedAccountRow::TENANT_ID.key(), DeletedAccountRow::USER_ID.key()];
    let staff = DeletedAccountRow::STAFF.updated();
    let applies = DeletedAccountRow::APPLIES_HERE.updated();
    let last = DeletedAccountRow::LAST_ACCOUNT.updated();
    let at = DeletedAccountRow::ACCOUNT_DELETED_AT.updated();
    transaction.insert(row).on_conflict_update(key, [staff, applies, last, at]).exec().await?;
    Ok(())
}

/// Ghi trong `transaction` lời xin `tenant` xoá dữ liệu của `user_id`, người không còn tài khoản ở đâu. Dấu của lần xoá tài khoản giữ nguyên: lời xin
/// này không nói gì về các khách khác.
pub(crate) async fn record_request(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    let row = DeletedAccountRow {
        tenant_id: TenantKey::new(tenant.id()),
        user_id,
        staff: false,
        applies_here: false,
        last_account: false,
        account_deleted_at: None,
        erasure_requested_at: Some(Timestamp::now()),
    };
    let key = [DeletedAccountRow::TENANT_ID.key(), DeletedAccountRow::USER_ID.key()];
    let at = DeletedAccountRow::ERASURE_REQUESTED_AT.updated();
    transaction.insert(row).on_conflict_update(key, [at]).exec().await?;
    Ok(())
}

/// Tài khoản `id` của `tenant` chắc chắn là tài khoản duy nhất của người đó, chỉ theo sổ của kernel: chỉ lượt tách / gộp để một tài khoản ở hai khách,
/// nên hầu hết khách không phải hỏi database nào khác. `false`: phải hỏi ([`confirm_last`]).
pub(crate) async fn is_only_account(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<bool, Error> {
    let sources = tenants.tenant_sources(tenant.id()).await?;
    Ok(sources.last_relocation.is_none() || created_after(id, sources.last_relocation))
}

/// Ngay SAU khi xoá tài khoản `id` ở `tenant`: không khách nào khác có tài khoản của họ thì ghi rằng đó là tài khoản cuối cùng. Hỏi sau chứ không trước, nên
/// hai khách cùng xoá một lúc thì bên xong sau vẫn thấy đúng. Không hỏi được hết (một khách đang dời, một database không mở được) thì trả lỗi
/// và dấu ở lại "chưa xác nhận": lượt quét đêm hỏi lại ([`Found::departed`]). Ghi lại để một khách họ hàng bị xoá hẳn về sau không làm nó hết
/// chắc.
pub(crate) async fn confirm_last(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<(), Error> {
    let homes = tenants.tenant_homes(&HOME_TENANT).await?;
    if Found::among(homes, vec![id]).await?.departed(tenants).await?.is_empty() {
        return Ok(());
    }
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<DeletedAccountRow>()
        .set(DeletedAccountRow::LAST_ACCOUNT, true)
        .filter(DeletedAccountRow::USER_ID.eq(id))
        .filter(DeletedAccountRow::ACCOUNT_DELETED_AT.is_not_null())
        .exec()
        .await?;
    transaction.commit().await
}

/// Câu trả lời của mọi khách về một nhóm người.
#[derive(Debug)]
pub(crate) struct Found {
    /// Không khách nào có tài khoản của họ.
    pub without_account: Vec<Uuid>,
    /// Ai có dấu đã xác nhận xoá tài khoản cuối cùng, ở bất kỳ khách nào.
    left: BTreeSet<Uuid>,
    /// Lần xoá tài khoản muộn nhất của từng người: lúc nào, ở khách nào.
    latest: HashMap<Uuid, (Timestamp, TenantId)>,
}

impl Found {
    /// Hỏi `homes`, mọi nơi có khách, về `people`. Trả lời sai ở đây là xoá dữ liệu của người còn tài khoản: chỉ kết luận khi `finish` nói đã
    /// hỏi hết và không khách nào dời giữa chừng.
    pub(crate) async fn among(
        mut homes: TenantHomes,
        mut people: Vec<Uuid>,
    ) -> Result<Self, Error> {
        let mut left = BTreeSet::new();
        let mut latest: HashMap<Uuid, (Timestamp, TenantId)> = HashMap::new();
        while let Some(place) = homes.next().await? {
            let read = place.all_tenants().read_latest();
            // tenant-scope: tài khoản của người này có thể ở bất kỳ khách nào; chỉ lấy ID.
            let accounts = read.find::<UserRow>().filter(UserRow::ID.is_in(people.clone()));
            let accounts = accounts.select((UserRow::ID, UserRow::TENANT_ID)).all().await?;
            // tenant-scope: dấu xoá tài khoản ở bất kỳ khách nào; chỉ lấy ID và giờ.
            let proofs = read
                .find::<DeletedAccountRow>()
                .filter(DeletedAccountRow::USER_ID.is_in(people.clone()))
                .select((
                    DeletedAccountRow::USER_ID,
                    DeletedAccountRow::TENANT_ID,
                    DeletedAccountRow::LAST_ACCOUNT,
                    DeletedAccountRow::ACCOUNT_DELETED_AT,
                ))
                .all()
                .await?;
            // Bản sao ở nơi khách đã rời đi không phải tài khoản còn dùng, cũng không phải dấu còn giá trị.
            let named = accounts.iter().map(|(_, tenant)| tenant.as_uuid());
            let named = named.chain(proofs.iter().map(|(_, tenant, _, _)| tenant.as_uuid()));
            let named: BTreeSet<Uuid> = named.collect();
            let living = homes.living(&place, named).await?;
            let lives = |tenant: &TenantKey| living.contains(&tenant.as_uuid());
            for (id, tenant, last, deleted_at) in &proofs {
                let Some(at) = deleted_at.filter(|_| lives(tenant)) else { continue };
                if *last {
                    left.insert(*id);
                }
                let here = (at, TenantId::from_uuid(tenant.as_uuid()));
                let known = latest.entry(*id).or_insert(here);
                if known.0 < at {
                    *known = here;
                }
            }
            people
                .retain(|id| !accounts.iter().any(|(found, tenant)| found == id && lives(tenant)));
            if people.is_empty() {
                return Ok(Found { without_account: people, left, latest });
            }
        }
        homes.finish().await?;
        Ok(Found { without_account: people, left, latest })
    }

    /// Những người không còn tài khoản vì chính họ đã bỏ cái cuối cùng: có dấu đã xác nhận; hay từ lần xoá muộn nhất của họ tới nay không khách nào
    /// có thể từng giữ tài khoản của họ bị xoá hẳn. Tài khoản chỉ có ở hai khách do lượt tách / gộp, nên chỉ xét khách họ hàng của khách đó.
    pub(crate) async fn departed(self, tenants: &TenantDirectory) -> Result<Vec<Uuid>, Error> {
        let Found { without_account, left, latest } = self;
        let mut lost: HashMap<TenantId, Lost> = HashMap::new();
        let mut departed = Vec::new();
        for id in without_account {
            if left.contains(&id) {
                departed.push(id);
                continue;
            }
            let Some((at, tenant)) = latest.get(&id) else { continue };
            let lost = match lost.entry(*tenant) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(unknown) => unknown.insert(Lost::near(tenants, *tenant).await?),
            };
            if lost.nothing_since(*at) {
                departed.push(id);
            }
        }
        Ok(departed)
    }
}

/// Khách họ hàng (từng tách / gộp) đã mất cùng tài khoản nó giữ. Hỏi SAU khi đã tìm tài khoản ở mọi khách.
struct Lost {
    last_erased: Option<Timestamp>,
    /// Một khách đang bị xoá hẳn: tài khoản đã mất, bia mộ chưa có.
    being_erased: bool,
}

impl Lost {
    async fn near(tenants: &TenantDirectory, tenant: TenantId) -> Result<Self, Error> {
        let relatives = tenants.tenant_relatives(tenant).await?;
        let mut being_erased = false;
        for id in relatives.suspended {
            let relative = tenants.open_other_tenant(id, &HOME_TENANT).await?;
            // Dòng của khách bị xoá trong một transaction, nên còn dòng nào là chưa bắt đầu. Khách nào cũng có role quản trị (gieo lúc dựng, chép
            // theo lượt tách), kể cả khách chưa từng có tài khoản.
            let read = relative.db().read_latest();
            being_erased |=
                !read.find::<RoleRow>().exists().await? && !read.find::<UserRow>().exists().await?;
        }
        Ok(Lost { last_erased: relatives.last_erased, being_erased })
    }

    fn nothing_since(&self, at: Timestamp) -> bool {
        !self.being_erased && self.last_erased.is_none_or(|erased| erased + CLOCK_SKEW < at)
    }
}

/// Số dấu mỗi lô khi gộp.
const BATCH: u64 = 500;

/// Khách `receiving` vừa nhận dữ liệu của khách bị gộp, trong transaction chép: mọi lần xoá có tới lúc này, của cả hai bên, không nói gì về
/// dữ liệu bên kia. Lượt quét ngay trước khi hai khách đóng băng (`RelocationCheck::before_freeze` của `privacy`) đã dọn thứ chúng tính cho. Module
/// này tắt lúc gộp thì không ai gọi hàm này: [`counting_for`] tự bỏ dấu có từ trước lượt gộp, theo sổ của kernel. Vẫn cần cả hai: sổ ghi giờ của
/// máy khác.
///
/// Người có dấu ở cả hai bên: dòng của khách nhận ở lại, thêm điều dòng ở `merged` nói (tài khoản nhân sự, tài khoản cuối cùng, lần xoá muộn hơn).
pub(crate) async fn after_merge(
    merged: &TenantLatest<'_>,
    receiving: &TenantTx,
) -> Result<(), Error> {
    receiving
        .update::<DeletedAccountRow>()
        .set(DeletedAccountRow::APPLIES_HERE, false)
        .set(DeletedAccountRow::ERASURE_REQUESTED_AT, None::<Timestamp>)
        .exec()
        .await?;
    let mut after = Uuid::nil();
    loop {
        let theirs = merged
            .find::<DeletedAccountRow>()
            .filter(DeletedAccountRow::ACCOUNT_DELETED_AT.is_not_null())
            .filter(DeletedAccountRow::USER_ID.gt(after))
            .order_asc(DeletedAccountRow::USER_ID)
            .limit(BATCH)
            .all()
            .await?;
        let Some(last) = theirs.last() else { return Ok(()) };
        after = last.user_id;
        let ours = receiving
            .find::<DeletedAccountRow>()
            .filter(DeletedAccountRow::USER_ID.is_in(theirs.iter().map(|row| row.user_id)))
            .all()
            .await?;
        let ours: HashMap<Uuid, DeletedAccountRow> =
            ours.into_iter().map(|row| (row.user_id, row)).collect();
        for theirs in theirs {
            let Some(ours) = ours.get(&theirs.user_id) else { continue };
            let staff = ours.staff || theirs.staff;
            let last = ours.last_account || theirs.last_account;
            let at = ours.account_deleted_at.max(theirs.account_deleted_at);
            // Dòng vừa sang thì giống hệt: chỉ người có dấu ở cả hai bên mới phải ghi.
            if (staff, last, at) == (ours.staff, ours.last_account, ours.account_deleted_at) {
                continue;
            }
            receiving
                .update::<DeletedAccountRow>()
                .set(DeletedAccountRow::STAFF, staff)
                .set(DeletedAccountRow::LAST_ACCOUNT, last)
                .set(DeletedAccountRow::ACCOUNT_DELETED_AT, at)
                .filter(DeletedAccountRow::USER_ID.eq(theirs.user_id))
                .exec()
                .await?;
        }
    }
}

/// Những ai có thể dọn ở một khách, chưa xét họ còn tài khoản hay không ([`Found`]).
#[derive(Debug, Default)]
pub(crate) struct Counting {
    /// Đã xoá tài khoản bằng một lần xoá tính cho dữ liệu của khách. Còn phải biết đó có phải tài khoản cuối cùng.
    deleted: BTreeSet<Uuid>,
    /// Đã xin chính khách này xoá: đủ, miễn họ không có tài khoản ở đâu.
    asked: BTreeSet<Uuid>,
}

impl Counting {
    pub(crate) fn is_empty(&self) -> bool {
        self.deleted.is_empty() && self.asked.is_empty()
    }

    fn contains(&self, id: &Uuid) -> bool {
        self.deleted.contains(id) || self.asked.contains(id)
    }

    /// Ai trong số này đã rời đi, theo câu trả lời của `homes`; theo thứ tự của `user_ids`.
    pub(crate) async fn gone(
        &self,
        tenants: &TenantDirectory,
        homes: TenantHomes,
        user_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error> {
        let people = user_ids.iter().copied().filter(|id| self.contains(id)).collect();
        let mut found = Found::among(homes, people).await?;
        let asked = |id: &Uuid| self.asked.contains(id);
        let mut gone: BTreeSet<Uuid> =
            found.without_account.iter().copied().filter(asked).collect();
        found.without_account.retain(|id| !asked(id));
        gone.extend(found.departed(tenants).await?);
        Ok(user_ids.iter().copied().filter(|id| gone.contains(id)).collect())
    }
}

/// Điều cuối cùng xảy ra với tài khoản mà một người vào `tenant` bằng nó.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// Một lần xoá không tính cho `tenant`: tới lúc đó họ còn vào được đây, và thứ họ làm không ai xin xoá.
    Elsewhere,
    Counts,
    Asked,
}

/// Ai trong `user_ids` có lần xoá tính cho dữ liệu của `tenant` (xem đầu file). Chỉ lần muộn nhất, trong các nơi mà một tài khoản vào được `tenant`,
/// quyết: người có tài khoản ở đây và ở khách cha, bỏ cái ở đây rồi vẫn vào làm bằng cái kia, thì lần bỏ đầu không nói gì về thứ họ làm sau
/// đó. Đọc bản vừa commit.
pub(crate) async fn counting_for(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    user_ids: &[Uuid],
) -> Result<Counting, Error> {
    let mut latest: HashMap<Uuid, (Timestamp, Ended)> = HashMap::new();
    let mut note = |id: Uuid, at: Timestamp, ended: Ended| {
        let known = latest.entry(id).or_insert((at, ended));
        // Cùng lúc là cùng một lần xoá, chép sang đây theo lượt tách: dấu ở đây được xét trước, nên nó quyết.
        if known.0 < at {
            *known = (at, ended);
        }
    };
    // Khách nhà đã xoá hẳn: dấu mất cùng khách, nên không biết ai từng vào đây từ nó tới lúc nào.
    let (homes, mut lost_home) = homes_of(tenants, tenant).await?;
    let mut opened = Vec::new();
    for home in homes {
        let home = tenants.open_other_tenant(home, &HOME_TENANT).await?;
        // Vừa bị xoá hẳn, sau khi hỏi sổ.
        lost_home |= home.status() == TenantStatus::Deleted;
        opened.push(home);
    }
    opened.push(tenants.platform_tenant(&PLATFORM)?);
    // Khi đó lần xoá chỉ tính nếu chính nó đã xác nhận là bỏ tài khoản cuối cùng.
    let certain = |row: &DeletedAccountRow| !lost_home || row.last_account;
    let counted = |counts: bool| if counts { Ended::Counts } else { Ended::Elsewhere };
    let here = tenant
        .db()
        .read_latest()
        .find::<DeletedAccountRow>()
        .filter(DeletedAccountRow::USER_ID.is_in(user_ids.iter().copied()))
        .all()
        .await?;
    // Một lượt gộp đưa dữ liệu tới đây sau lần xoá thì lần đó không nói gì về thứ vừa sang, dù nó ở khách này hay ở khách nhà.
    let since_merge = |sources: &TenantSources, at: Timestamp| {
        sources.last_merge.is_none_or(|merged| at > merged)
    };
    // Hỏi khi đã có dấu: hầu hết lần gọi không có dấu nào.
    let mut sources = None;
    if !here.is_empty() {
        let sources = sources.insert(tenants.tenant_sources(tenant.id()).await?);
        for row in &here {
            if let Some(at) = row.account_deleted_at {
                let counts = row.applies_here && since_merge(sources, at) && certain(row);
                note(row.user_id, at, counted(counts));
            }
            if let Some(at) = row.erasure_requested_at.filter(|at| since_merge(sources, *at)) {
                note(row.user_id, at, Ended::Asked);
            }
        }
    }
    for home in opened.iter().filter(|home| home.id() != tenant.id()) {
        let found = home
            .db()
            .read_latest()
            .find::<DeletedAccountRow>()
            .filter(DeletedAccountRow::USER_ID.is_in(user_ids.iter().copied()))
            .filter(DeletedAccountRow::STAFF.eq(true))
            .all()
            .await?;
        if found.is_empty() {
            continue;
        }
        let sources = match &sources {
            Some(sources) => sources,
            None => sources.insert(tenants.tenant_sources(tenant.id()).await?),
        };
        let theirs = tenants.tenant_sources(home.id()).await?;
        let shared = sources.shared_with(tenant.id(), &theirs, home.id());
        // Dữ liệu tới đây lần cuối; tài khoản rời đây sang khách nhà (lúc còn ở đây, dữ liệu của họ là của người trong nhà).
        let left = theirs.tenants.contains(&tenant.id()).then_some(theirs.last_arrival).flatten();
        let since = sources.last_arrival.max(left);
        for row in &found {
            let Some(at) = row.account_deleted_at else { continue };
            let visited = !shared || created_after(row.user_id, since);
            let counts = visited && since_merge(sources, at) && certain(row);
            note(row.user_id, at, counted(counts));
        }
    }
    let mut counting = Counting::default();
    for (id, (_, ended)) in latest {
        match ended {
            Ended::Elsewhere => false,
            Ended::Counts => counting.deleted.insert(id),
            Ended::Asked => counting.asked.insert(id),
        };
    }
    Ok(counting)
}

/// Các khách mà người có tài khoản ở đó vào `tenant` được: khách cha các cấp, khách gốc của sandbox; và có cái nào đã bị xoá hẳn. Không kể khách đã xoá hẳn: ở đó không
/// còn ai, và database của nó có thể không còn để mở.
pub(crate) async fn homes_of(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
) -> Result<(Vec<TenantId>, bool), Error> {
    let mut homes = tenants.tenant_ancestors(tenant.id()).await?;
    homes.extend(tenant.sandbox_of());
    let erased = tenants.erased_tenants(&homes).await?;
    homes.retain(|home| !erased.contains(home));
    Ok((homes, !erased.is_empty()))
}

/// Tài khoản tạo sau `since`, giờ đọc từ ID của nó. Không biết một trong hai thì coi như không.
fn created_after(user_id: Uuid, since: Option<Timestamp>) -> bool {
    created_at(user_id).zip(since).is_some_and(|(created, since)| created > since + CLOCK_MARGIN)
}

/// Lúc tạo tài khoản, đọc từ ID của nó; `None`: ID không phải UUIDv7.
fn created_at(user_id: Uuid) -> Option<Timestamp> {
    let at = (user_id.get_version_num() == 7).then(|| user_id.get_timestamp()).flatten()?;
    Timestamp::from_unix_seconds(i64::try_from(at.to_unix().0).ok()?)
}

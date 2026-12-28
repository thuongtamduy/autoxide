//! Dấu "tài khoản này đã bị xoá" (`auth_deleted_account`, chỉ ID), và lần xoá nào tính cho khách nào.
//!
//! Một ID người có ba trạng thái: còn tài khoản; đã xoá tài khoản (có dòng ở đây); không biết — ID chưa từng là tài khoản, khách giữ tài
//! khoản đã bị xoá hẳn, database khôi phục từ bản cũ, tài khoản xoá trước khi có bảng này. Không thấy tài khoản KHÔNG phải là đã xoá: chỉ
//! trạng thái thứ hai mới cho phép dọn dữ liệu của người đó (`presence.rs`).
//!
//! Dọn dữ liệu của ai ở một khách cần đủ ba điều: một lần xoá TÍNH CHO khách đó (bên dưới), và sau lần ấy họ không thể vào làm ở đó bằng tài khoản
//! khác ([`counting_for`]); không còn tài khoản ở đâu; và một lần xoá của họ đã được xác nhận, ngay lúc đó, là bỏ tài khoản cuối cùng
//! ([`Found::departed`]). Sau một lượt tách, một người có thể có tài khoản ở hai khách; xoá một cái không phải là rời đi, và cái kia có thể mất vì
//! khách của nó bị xoá hẳn chứ không vì họ xin.
//!
//! Lần xoá là yêu cầu gửi tới MỘT khách (bên kiểm soát), nên chỉ tính cho dữ liệu khách đó giữ lúc ấy:
//!
//! - **chính khách đó**, tới khi nó nhận dữ liệu của khách khác trong một lượt gộp ([`after_merge`]): dữ liệu vừa sang không phải thứ người đó
//!   đã xin xoá. Tách thì dấu có từ trước được chép cho khách mới: nó nói về đúng phần dữ liệu đi theo, miễn đó là tài khoản cuối cùng của họ
//!   (nếu không, họ có thể đã làm tiếp ở khách cũ bằng tài khoản kia, và phần đi theo có cả thứ ấy);
//! - **khách mà nhân sự của nó vào làm** ([`Realm::Staff`](autoxide_kernel::access::Realm)): khách con, sandbox, mọi khách với nhân sự nền
//!   tảng. Ở đó họ chỉ là người của khách nhà. Trừ khi dữ liệu hai khách từng ở chung một chỗ (khách này tách từ khách kia, hay cả hai có
//!   phần của một khách thứ ba, vd. khách cũ đã gộp vào khách nhà bây giờ): từ lúc tách, hai bên là hai bên kiểm soát, dữ liệu về người đó
//!   có thể sang bằng lượt tách chứ không do họ vào làm. Tài khoản tạo sau lượt cuối thì chắc chắn do vào làm.
//!
//! Ai vào được khách nào, và dữ liệu của khách nào nằm ở đâu, chỉ đổi khi tách hay gộp. Nên dấu ở khách nhà chỉ tính khi từ lần xoá đó tới nay
//! không khách nào trên đường từ khách này lên các khách nhà tách hay gộp ([`settled_since`]): khi đó cây lúc xoá đúng là cây bây giờ. Thừa thì dữ
//! liệu ở lại tới khi có người xin; không suy từng trường hợp xem lượt nào thật sự liên quan.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::{TenantHomes, TenantStatus};
use uuid::Uuid;

use crate::cross_tenant::{HOME_TENANT, PLATFORM};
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

/// Lệch giờ giữa máy xoá tài khoản và máy chạy lượt tách / gộp: gần nhau hơn chừng này thì coi như lượt đó xong sau.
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
/// và dấu ở lại "chưa xác nhận", không ai hỏi lại: sau này không thấy tài khoản kia thì không biết họ đã bỏ nó hay nó mất cùng khách.
pub(crate) async fn confirm_last(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<(), Error> {
    let homes = tenants.tenant_homes(&HOME_TENANT).await?;
    if Found::among(homes, vec![id]).await?.without_account.is_empty() {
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
}

impl Found {
    /// Hỏi `homes`, mọi nơi có khách, về `people`. Trả lời sai ở đây là xoá dữ liệu của người còn tài khoản: chỉ kết luận khi `finish` nói đã
    /// hỏi hết và không khách nào dời giữa chừng.
    pub(crate) async fn among(
        mut homes: TenantHomes,
        mut people: Vec<Uuid>,
    ) -> Result<Self, Error> {
        let mut left = BTreeSet::new();
        while let Some(place) = homes.next().await? {
            let read = place.all_tenants().read_latest();
            // tenant-scope: tài khoản của người này có thể ở bất kỳ khách nào; chỉ lấy ID.
            let accounts = read.find::<UserRow>().filter(UserRow::ID.is_in(people.clone()));
            let accounts = accounts.select((UserRow::ID, UserRow::TENANT_ID)).all().await?;
            // tenant-scope: dấu xoá tài khoản ở bất kỳ khách nào; chỉ lấy ID.
            let proofs = read
                .find::<DeletedAccountRow>()
                .filter(DeletedAccountRow::USER_ID.is_in(people.clone()))
                .filter(DeletedAccountRow::LAST_ACCOUNT.eq(true))
                .select((DeletedAccountRow::USER_ID, DeletedAccountRow::TENANT_ID))
                .all()
                .await?;
            // Bản sao ở nơi khách đã rời đi không phải tài khoản còn dùng, cũng không phải dấu còn giá trị.
            let named = accounts.iter().map(|(_, tenant)| tenant.as_uuid());
            let named = named.chain(proofs.iter().map(|(_, tenant)| tenant.as_uuid()));
            let named: BTreeSet<Uuid> = named.collect();
            let living = homes.living(&place, named).await?;
            let lives = |tenant: &TenantKey| living.contains(&tenant.as_uuid());
            left.extend(proofs.iter().filter(|(_, tenant)| lives(tenant)).map(|(id, _)| *id));
            people
                .retain(|id| !accounts.iter().any(|(found, tenant)| found == id && lives(tenant)));
            if people.is_empty() {
                return Ok(Found { without_account: people, left });
            }
        }
        homes.finish().await?;
        Ok(Found { without_account: people, left })
    }

    /// Những người không còn tài khoản vì chính họ đã bỏ cái cuối cùng. Chỉ có dấu chưa xác nhận thì chưa biết: tài khoản kia của họ có thể mất cùng
    /// khách giữ nó.
    fn departed(self) -> impl Iterator<Item = Uuid> {
        let Found { without_account, left } = self;
        without_account.into_iter().filter(move |id| left.contains(id))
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
/// Dòng ghép từ hai lần xoá không dọn ở đâu cả, vì có từ trước lượt gộp; nó chỉ còn nói rằng họ đã bỏ tài khoản cuối cùng.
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
        homes: TenantHomes,
        user_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error> {
        let people = user_ids.iter().copied().filter(|id| self.contains(id)).collect();
        let mut found = Found::among(homes, people).await?;
        let asked = |id: &Uuid| self.asked.contains(id);
        let mut gone: BTreeSet<Uuid> =
            found.without_account.iter().copied().filter(asked).collect();
        found.without_account.retain(|id| !asked(id));
        gone.extend(found.departed());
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
    let homes = Homes::of(tenants, tenant).await?;
    let mut lost_home = homes.lost();
    let mut opened = Vec::new();
    for home in &homes.living {
        let home = tenants.open_other_tenant(*home, &HOME_TENANT).await?;
        // Vừa bị xoá hẳn, sau khi hỏi sổ.
        lost_home |= home.status() == TenantStatus::Deleted;
        opened.push(home);
    }
    opened.push(tenants.platform_tenant(&PLATFORM)?);
    let asked = DeletedAccountRow::USER_ID.is_in(user_ids.iter().copied());
    let read = tenant.db().read_latest();
    let here = read.find::<DeletedAccountRow>().filter(asked.clone()).all().await?;
    let mut visitors = Vec::new();
    for home in opened.iter().filter(|home| home.id() != tenant.id()) {
        let read = home.db().read_latest();
        let staff = DeletedAccountRow::STAFF.eq(true);
        let found = read.find::<DeletedAccountRow>().filter(asked.clone()).filter(staff);
        let found = found.all().await?;
        if !found.is_empty() {
            visitors.push((home.id(), found));
        }
    }
    // Hầu hết lần gọi không có dấu nào: khi đó không hỏi sổ tách / gộp.
    if here.is_empty() && visitors.is_empty() {
        return Ok(Counting::default());
    }
    let sources = tenants.tenant_sources(tenant.id()).await?;
    let settled = settled_since(tenants, tenant.id(), &homes.all).await?;
    let after = |at: Timestamp| settled.is_none_or(|settled| at > settled + CLOCK_SKEW);
    // Một lượt gộp đưa dữ liệu tới đây sau lần xoá thì lần đó không nói gì về thứ vừa sang.
    let since_merge = |at: Timestamp| sources.last_merge.is_none_or(|merged| at > merged);

    let mut latest: HashMap<Uuid, (Timestamp, Ended)> = HashMap::new();
    let mut note = |id: Uuid, at: Timestamp, ended: Ended| {
        let known = latest.entry(id).or_insert((at, ended));
        // Cùng lúc là cùng một lần xoá, chép sang đây theo lượt tách: dấu ở đây được xét trước, nên nó quyết.
        if known.0 < at {
            *known = (at, ended);
        }
    };
    let counted = |counts: bool| if counts { Ended::Counts } else { Ended::Elsewhere };
    for row in &here {
        if let Some(at) = row.account_deleted_at {
            // Tài khoản cuối cùng: từ đó không ai vào làm bằng ID này nữa. Còn cái khác thì phải biết mọi nơi họ vào được đây.
            let certain = row.last_account || (!lost_home && after(at));
            note(row.user_id, at, counted(row.applies_here && since_merge(at) && certain));
        }
        if let Some(at) = row.erasure_requested_at.filter(|at| since_merge(*at)) {
            note(row.user_id, at, Ended::Asked);
        }
    }
    for (home, found) in &visitors {
        let theirs = tenants.tenant_sources(*home).await?;
        let shared = sources.shared_with(tenant.id(), &theirs, *home);
        for row in found {
            let Some(at) = row.account_deleted_at else { continue };
            let visited = !shared || created_after(row.user_id, settled);
            // Khách nhà đã xoá hẳn: dấu mất cùng khách, nên không biết ai từng vào đây từ nó tới lúc nào.
            let certain = row.last_account || !lost_home;
            note(row.user_id, at, counted(visited && after(at) && certain));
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

/// Lúc lượt tách / gộp cuối cùng của `tenant`, hay của một khách nhà trong `homes`, đưa dữ liệu tới nơi. `None`: chưa từng.
async fn settled_since(
    tenants: &TenantDirectory,
    tenant: TenantId,
    homes: &[TenantId],
) -> Result<Option<Timestamp>, Error> {
    let mut settled = None;
    for id in std::iter::once(&tenant).chain(homes) {
        settled = settled.max(tenants.tenant_sources(*id).await?.last_relocation);
    }
    Ok(settled)
}

/// Các khách mà người có tài khoản ở đó vào một khách được: khách cha các cấp, khách gốc của sandbox (khách nền tảng thì vào mọi khách, không kể ở
/// đây).
pub(crate) struct Homes {
    all: Vec<TenantId>,
    /// Chưa bị xoá hẳn: ở khách đã xoá hẳn không còn ai, và database của nó có thể không còn để mở.
    pub living: Vec<TenantId>,
}

impl Homes {
    pub(crate) async fn of(
        tenants: &TenantDirectory,
        tenant: &TenantContext,
    ) -> Result<Self, Error> {
        let mut all = tenants.tenant_ancestors(tenant.id()).await?;
        all.extend(tenant.sandbox_of());
        let erased = tenants.erased_tenants(&all).await?;
        let living = all.iter().copied().filter(|home| !erased.contains(home)).collect();
        Ok(Homes { all, living })
    }

    /// Có khách nhà đã bị xoá hẳn.
    fn lost(&self) -> bool {
        self.living.len() < self.all.len()
    }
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

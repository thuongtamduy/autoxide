//! Dấu "tài khoản này đã bị xoá" (`auth_deleted_account`, chỉ ID), và lần xoá nào tính cho khách nào.
//!
//! Một ID người có ba trạng thái: còn tài khoản; đã xoá tài khoản (có dòng ở đây); không biết — ID chưa từng là tài khoản, khách giữ tài
//! khoản đã bị xoá hẳn, database khôi phục từ bản cũ, tài khoản xoá trước khi có bảng này. Không thấy tài khoản KHÔNG phải là đã xoá: chỉ
//! trạng thái thứ hai mới cho phép dọn dữ liệu của người đó (`presence.rs`).
//!
//! Dọn dữ liệu của ai ở một khách cần đủ hai điều: họ không còn tài khoản ở đâu; và lần xoá MUỘN NHẤT trong các nơi mà một tài khoản vào được khách đó
//! ([`counting_for`]) tính cho nó (bên dưới) và đã được xác nhận, ngay lúc đó, là bỏ tài khoản cuối cùng ([`confirm_last`]). Sau một lượt tách, một
//! người có thể có tài khoản ở hai khách. Xoá một cái không phải là rời đi: họ có thể làm tiếp ở chính khách ấy bằng cái kia, và cái kia có thể mất vì
//! khách của nó bị xoá hẳn (hay xoá dở dang) chứ không vì họ xin. Nên lần xoá đó không bao giờ cho phép dọn, dù về sau họ bỏ nốt cái kia: event của
//! chính nó đã dọn thứ có lúc ấy, thứ ghi muộn ở lại tới khi có người xin. Không suy xem giữa hai lần họ còn vào được đâu.
//!
//! Lần xoá là yêu cầu gửi tới MỘT khách (bên kiểm soát), nên chỉ tính cho dữ liệu khách đó giữ lúc ấy:
//!
//! - **chính khách đó**, tới khi nó nhận dữ liệu của khách khác trong một lượt gộp: dữ liệu vừa sang không phải thứ người đó đã xin xoá, nên lượt
//!   gộp bỏ mọi dấu ở khách nhận ([`after_merge`]). Tách thì dấu có từ trước được chép cho khách mới: nó nói về đúng phần dữ liệu đi theo;
//! - **khách mà nhân sự của nó vào làm** ([`Realm::Staff`](autoxide_kernel::access::Realm)): khách con, sandbox, mọi khách với nhân sự nền
//!   tảng. Ở đó họ chỉ là người của khách nhà. Trừ khi dữ liệu hai khách từng ở chung một chỗ (khách này tách từ khách kia, hay cả hai có
//!   phần của một khách thứ ba, vd. khách cũ đã gộp vào khách nhà bây giờ): từ lúc tách, hai bên là hai bên kiểm soát, dữ liệu về người đó
//!   có thể sang bằng lượt tách chứ không do họ vào làm. Tài khoản tạo sau lượt cuối thì chắc chắn do vào làm.
//!
//! Ai vào được khách nào, và dữ liệu của khách nào nằm ở đâu, chỉ đổi khi tách hay gộp. Nên dấu ở khách nhà chỉ tính khi từ lần xoá đó tới nay
//! không khách nào trên đường từ khách này lên các khách nhà tách hay gộp ([`settled_since`]): khi đó cây lúc xoá đúng là cây bây giờ. Thừa thì dữ
//! liệu ở lại tới khi có người xin; không suy từng trường hợp xem lượt nào thật sự liên quan.
//!
//! Database nào cũng có thể được khôi phục từ bản cũ một mình. Database chính cũ hơn thì sổ tách / gộp thiếu những lượt gộp vừa rồi: khách nhận tự giữ
//! từng khách đã gộp vào nó, và lúc đó ([`ReceivedRow`]). Database giữ tài khoản cũ hơn thì tài khoản trở lại: dấu của họ hết giá trị ([`disprove`]).

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::{TenantHomes, TenantSources};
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
    /// Đã xác nhận: lúc đó không khách nào khác có tài khoản của người này ([`confirm_last`]).
    pub last_account: bool,
    /// Lần xoá tài khoản ở khách này. `None`: chỉ có lời xin xoá.
    pub account_deleted_at: Option<Timestamp>,
    /// Người không có tài khoản ở đâu xin khách này xoá dữ liệu của họ. Lời xin chỉ nói về khách này.
    pub erasure_requested_at: Option<Timestamp>,
}

/// Khách này giữ dữ liệu của một khách đã bị gộp (`auth_merge_received`): vào chính nó, hay vào khách mà nó tách ra từ đó, hay vào khách sau này gộp vào
/// nó. Dòng đi theo dữ liệu, một dòng mỗi khách bị gộp: chỉ giữ lượt gần nhất thì lượt sau che mất lượt mà sổ không có. Khoá chính (`tenant_id`,
/// `merged_tenant_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_merge_received", scope = tenant)]
pub(crate) struct ReceivedRow {
    pub tenant_id: TenantKey,
    pub merged_tenant_id: Uuid,
    pub received_at: Timestamp,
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
        last_account: deletion.last_account,
        account_deleted_at: Some(Timestamp::now()),
        erasure_requested_at: None,
    };
    let key = [DeletedAccountRow::TENANT_ID.key(), DeletedAccountRow::USER_ID.key()];
    let staff = DeletedAccountRow::STAFF.updated();
    let last = DeletedAccountRow::LAST_ACCOUNT.updated();
    let at = DeletedAccountRow::ACCOUNT_DELETED_AT.updated();
    transaction.insert(row).on_conflict_update(key, [staff, last, at]).exec().await?;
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
        last_account: false,
        account_deleted_at: None,
        erasure_requested_at: Some(Timestamp::now()),
    };
    let key = [DeletedAccountRow::TENANT_ID.key(), DeletedAccountRow::USER_ID.key()];
    let at = DeletedAccountRow::ERASURE_REQUESTED_AT.updated();
    transaction.insert(row).on_conflict_update(key, [at]).exec().await?;
    Ok(())
}

/// Tài khoản `id` của `tenant` chắc chắn là tài khoản duy nhất của người đó, theo sổ của kernel (không thiếu lượt gộp nào khách này nhớ): chỉ lượt tách / gộp để một tài khoản ở hai khách,
/// nên hầu hết khách không phải hỏi database nào khác. `false`: phải hỏi ([`confirm_last`]).
pub(crate) async fn is_only_account(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<bool, Error> {
    let sources = Origins::of(tenants, tenant).await?;
    let last = sources.known.last_relocation;
    Ok(!sources.incomplete && (last.is_none() || created_after(id, last)))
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
    if without_account(homes, vec![id]).await?.is_empty() {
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

/// Ai trong `people` không có tài khoản ở khách nào. Hỏi `homes`, mọi nơi có khách. Trả lời sai ở đây là xoá dữ liệu của người còn tài khoản: chỉ kết luận
/// khi `finish` nói đã hỏi hết và không khách nào dời giữa chừng.
pub(crate) async fn without_account(
    mut homes: TenantHomes,
    mut people: Vec<Uuid>,
) -> Result<Vec<Uuid>, Error> {
    while !people.is_empty()
        && let Some(place) = homes.next().await?
    {
        let read = place.all_tenants().read_latest();
        // tenant-scope: tài khoản của người này có thể ở bất kỳ khách nào; chỉ lấy ID.
        let accounts = read.find::<UserRow>().filter(UserRow::ID.is_in(people.clone()));
        let accounts = accounts.select((UserRow::ID, UserRow::TENANT_ID)).all().await?;
        // Bản sao ở nơi khách đã rời đi không phải tài khoản còn dùng.
        let named: BTreeSet<Uuid> = accounts.iter().map(|(_, tenant)| tenant.as_uuid()).collect();
        let living = homes.living(&place, named).await?;
        people.retain(|id| {
            !accounts
                .iter()
                .any(|(found, tenant)| found == id && living.contains(&tenant.as_uuid()))
        });
    }
    // Ai cũng còn tài khoản: không kết luận điều gì nên không cần hỏi hết.
    if !people.is_empty() {
        homes.finish().await?;
    }
    Ok(people)
}

/// `proofs` nói về những người vừa thấy còn tài khoản: một database khôi phục từ bản cũ đã đưa tài khoản trở lại. Dấu cũ không còn nói gì: họ làm tiếp, và về sau
/// tài khoản đó mất theo khách của nó thì không phải họ xin. Bỏ ở mọi nơi [`counting_for`] đã đọc chúng cho `tenant`. Họ xoá tài khoản lần nữa thì có dấu mới.
//
// Chỉ bỏ đúng dấu đã đọc, theo giờ ghi trong nó. So với giờ bắt đầu hỏi thì không đủ: một lần xoá thật đang chạy đã ghi giờ của nó mà chưa commit, lệnh sửa ở
// đây đợi nó xong rồi sửa luôn dấu mới.
pub(crate) async fn disprove(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    proofs: &[DeletedAccountRow],
) -> Result<(), Error> {
    for place in Homes::of(tenants, tenant).await?.open(tenants, tenant).await? {
        let key = TenantKey::new(place.id());
        let here: Vec<_> = proofs.iter().filter(|proof| proof.tenant_id == key).collect();
        if here.is_empty() {
            continue;
        }
        let transaction = place.db().begin_write().await?;
        for proof in here {
            let theirs = DeletedAccountRow::USER_ID.eq(proof.user_id);
            if let Some(at) = proof.account_deleted_at {
                transaction
                    .update::<DeletedAccountRow>()
                    .set(DeletedAccountRow::LAST_ACCOUNT, false)
                    .filter(theirs.clone())
                    .filter(DeletedAccountRow::ACCOUNT_DELETED_AT.eq(Some(at)))
                    .exec()
                    .await?;
            }
            if let Some(at) = proof.erasure_requested_at {
                transaction
                    .update::<DeletedAccountRow>()
                    .set(DeletedAccountRow::ERASURE_REQUESTED_AT, None::<Timestamp>)
                    .filter(theirs)
                    .filter(DeletedAccountRow::ERASURE_REQUESTED_AT.eq(Some(at)))
                    .exec()
                    .await?;
            }
        }
        transaction.commit().await?;
    }
    Ok(())
}

/// Khách `tenant` vừa nhận dữ liệu của khách `merged`, trong transaction chép `receiving`: mọi lần xoá có tới lúc này, của cả hai bên, không nói gì về dữ liệu
/// bên kia, và ở khách khác cũng không tính nữa ([`settled_since`]), nên bỏ hết. Lượt quét ngay trước khi hai khách đóng băng
/// (`RelocationCheck::before_freeze` của `privacy`) đã dọn thứ chúng tính cho. Module này tắt lúc gộp thì không ai gọi hàm này: [`counting_for`] tự bỏ
/// dấu có từ trước lượt gộp, theo sổ của kernel.
pub(crate) async fn after_merge(
    receiving: &TenantTx,
    tenant: TenantId,
    merged: TenantId,
) -> Result<(), Error> {
    receiving.delete::<DeletedAccountRow>().exec().await?;
    let row = ReceivedRow {
        tenant_id: TenantKey::new(tenant),
        merged_tenant_id: merged.as_uuid(),
        received_at: Timestamp::now(),
    };
    let key = [ReceivedRow::TENANT_ID.key(), ReceivedRow::MERGED_TENANT_ID.key()];
    let at = ReceivedRow::RECEIVED_AT.updated();
    receiving.insert(row).on_conflict_update(key, [at]).exec().await?;
    Ok(())
}

/// Các lần xoá tính cho một khách, từ [`counting_for`].
#[derive(Default)]
pub(crate) struct Counting {
    /// Ai có lần xoá, hay lời xin, tính cho khách đó.
    pub people: BTreeSet<Uuid>,
    /// Mọi dấu đã đọc của những người được hỏi, ở mọi khách, đúng như lúc đọc.
    pub proofs: Vec<DeletedAccountRow>,
}

/// Ai trong `user_ids` có lần xoá, hay lời xin, tính cho dữ liệu của `tenant` (xem đầu file), chưa xét họ còn tài khoản hay không ([`without_account`]).
/// Chỉ điều muộn nhất, trong các nơi mà một tài khoản vào được `tenant`, quyết. Đọc bản vừa commit.
pub(crate) async fn counting_for(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    user_ids: &[Uuid],
) -> Result<Counting, Error> {
    let homes = Homes::of(tenants, tenant).await?;
    let opened = homes.open(tenants, tenant).await?;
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
            visitors.push((home, found));
        }
    }
    // Hầu hết lần gọi không có dấu nào: khi đó không hỏi sổ tách / gộp.
    if here.is_empty() && visitors.is_empty() {
        return Ok(Counting::default());
    }
    let sources = Origins::of(tenants, tenant).await?;
    // Một lượt gộp đưa dữ liệu tới đây sau lần xoá thì lần đó không nói gì về thứ vừa sang.
    let since_merge = |at: Timestamp| sources.known.last_merge.is_none_or(|merged| at > merged);

    let mut latest: HashMap<Uuid, (Timestamp, bool)> = HashMap::new();
    let mut note = |id: Uuid, at: Timestamp, counts: bool| {
        let known = latest.entry(id).or_insert((at, counts));
        // Cùng lúc là cùng một lần xoá, chép sang đây theo lượt tách: dấu ở đây được xét trước, nên nó quyết.
        if known.0 < at {
            *known = (at, counts);
        }
    };
    for row in &here {
        if let Some(at) = row.account_deleted_at {
            note(row.user_id, at, row.last_account && since_merge(at));
        }
        if let Some(at) = row.erasure_requested_at.filter(|at| since_merge(*at)) {
            note(row.user_id, at, true);
        }
    }
    if !visitors.is_empty() {
        let settled = settled_since(tenants, tenant.id(), &homes.all, &opened).await?;
        let after = |at: Timestamp| settled.is_none_or(|settled| at > settled + CLOCK_SKEW);
        for (home, found) in &visitors {
            let theirs = Origins::of(tenants, home).await?;
            // Sổ thiếu một lượt gộp thì không biết dữ liệu hai bên từng ở đâu.
            let shared = sources.incomplete
                || theirs.incomplete
                || sources.known.shared_with(tenant.id(), &theirs.known, home.id());
            for row in found {
                let Some(at) = row.account_deleted_at else { continue };
                let visited = !shared || created_after(row.user_id, settled);
                note(row.user_id, at, row.last_account && visited && after(at));
            }
        }
    }
    let people = latest.into_iter().filter(|(_, (_, counts))| *counts).map(|(id, _)| id).collect();
    let mut proofs = here;
    proofs.extend(visitors.into_iter().flat_map(|(_, found)| found));
    Ok(Counting { people, proofs })
}

/// Dữ liệu của một khách từ đâu tới, theo sổ của kernel.
struct Origins {
    known: TenantSources,
    /// Khách giữ dữ liệu của một khách bị gộp mà sổ không nói tới: database chính khôi phục từ bản cũ hơn lượt gộp đó.
    incomplete: bool,
}

impl Origins {
    async fn of(tenants: &TenantDirectory, tenant: &TenantContext) -> Result<Self, Error> {
        let known = tenants.tenant_sources(tenant.id()).await?;
        let incomplete = received(tenant)
            .await?
            .iter()
            .any(|row| !known.tenants.contains(&TenantId::from_uuid(row.merged_tenant_id)));
        Ok(Origins { known, incomplete })
    }
}

/// Các khách bị gộp mà `tenant` giữ dữ liệu, theo chính database của nó.
async fn received(tenant: &TenantContext) -> Result<Vec<ReceivedRow>, Error> {
    tenant.db().read_latest().find::<ReceivedRow>().all().await
}

/// Lúc lượt tách / gộp cuối cùng của `tenant`, hay của một khách nhà trong `homes`, đưa dữ liệu tới nơi: theo sổ của kernel, và theo chính các khách
/// đó (`opened`, gồm `tenant`). `None`: chưa từng.
async fn settled_since(
    tenants: &TenantDirectory,
    tenant: TenantId,
    homes: &[TenantId],
    opened: &[TenantContext],
) -> Result<Option<Timestamp>, Error> {
    let mut settled = None;
    for place in opened {
        settled = settled.max(received(place).await?.iter().map(|row| row.received_at).max());
    }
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

    /// Mọi nơi có thể giữ dấu tính cho `tenant`: chính nó, các khách nhà còn sống, khách nền tảng.
    async fn open(
        &self,
        tenants: &TenantDirectory,
        tenant: &TenantContext,
    ) -> Result<Vec<TenantContext>, Error> {
        let mut opened = vec![tenant.clone()];
        for home in &self.living {
            opened.push(tenants.open_other_tenant(*home, &HOME_TENANT).await?);
        }
        let platform = tenants.platform_tenant(&PLATFORM)?;
        if opened.iter().all(|place| place.id() != platform.id()) {
            opened.push(platform);
        }
        Ok(opened)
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

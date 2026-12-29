//! Dấu "tài khoản này đã bị xoá" (`auth_deleted_account`, chỉ ID), và lần xoá nào tính cho khách nào.
//!
//! Một ID người có ba trạng thái: còn tài khoản; đã xoá tài khoản (có dòng ở đây); không biết — ID chưa từng là tài khoản, khách giữ tài
//! khoản đã bị xoá hẳn, database khôi phục từ bản cũ, tài khoản xoá trước khi có bảng này. Không thấy tài khoản KHÔNG phải là đã xoá: chỉ
//! trạng thái thứ hai mới cho phép dọn dữ liệu của người đó (`presence.rs`).
//!
//! Dọn dữ liệu của ai ở một khách cần đủ hai điều: họ không còn tài khoản ở đâu; và lần xoá MUỘN NHẤT trong các nơi mà một tài khoản vào được khách đó
//! ([`counting_for`]) tính cho nó (bên dưới) và đã được xác nhận, ngay lúc đó, là bỏ tài khoản cuối cùng ([`confirm_last`]). Bản 0.9 tách và gộp được
//! khách, nên một người có thể có tài khoản ở hai khách. Xoá một cái không phải là rời đi: họ có thể làm tiếp ở chính khách ấy bằng cái kia, và cái kia
//! có thể mất vì khách của nó bị xoá hẳn (hay xoá dở dang) chứ không vì họ xin. Nên lần xoá đó không bao giờ cho phép dọn, dù về sau họ bỏ nốt cái kia:
//! event của chính nó đã dọn thứ có lúc ấy, thứ ghi muộn ở lại tới khi có người xin. Không suy xem giữa hai lần họ còn vào được đâu.
//!
//! Lần xoá là yêu cầu gửi tới MỘT khách (bên kiểm soát), nên chỉ tính cho:
//!
//! - **chính khách đó**;
//! - **khách mà nhân sự của nó vào làm** ([`Realm::Staff`](autoxide_kernel::access::Realm)): khách con, sandbox, mọi khách với nhân sự nền
//!   tảng. Ở đó họ chỉ là người của khách nhà. Trừ khi dữ liệu hai khách từng ở chung một chỗ (`TenantDirectory::data_shared_until` có ở cả hai): hai
//!   bên là hai bên kiểm soát, dữ liệu về người đó có thể đã sang bằng lượt tách hay gộp của bản 0.9 chứ không do họ vào làm. Tài khoản tạo sau lúc đó
//!   thì chắc chắn do vào làm.
//!
//! Một database có thể được khôi phục từ bản cũ một mình, và đưa tài khoản trở lại: dấu của họ hết giá trị ([`disprove`]).

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::TenantHomes;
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

/// Lượt tách / gộp của bản 0.9 và lúc tạo tài khoản do hai máy ghi giờ: chỉ coi là "tạo sau" khi cách nhau hơn chừng này.
const CLOCK_MARGIN: Duration = Duration::from_hours(24);

/// Lần xoá tài khoản để ghi dấu.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deletion {
    /// Tài khoản nhân sự.
    pub staff: bool,
    /// Xem [`DeletedAccountRow::last_account`]. Chưa biết thì là `false`.
    pub last_account: bool,
}

/// Ghi trong `transaction` xoá tài khoản `user_id` của `tenant`. Dấu cũ (tài khoản trở lại từ bản sao lưu rồi bị xoá lần nữa) thành dấu mới; lời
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

/// Tài khoản `id` của `tenant` chắc chắn là tài khoản duy nhất của người đó: chỉ lượt tách / gộp của bản 0.9 để một người có tài khoản ở hai khách, nên
/// hầu hết khách không phải hỏi database nào khác. `false`: phải hỏi ([`confirm_last`]).
pub(crate) async fn is_only_account(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<bool, Error> {
    let shared = tenants.data_shared_until(tenant.id()).await?;
    Ok(shared.is_none() || created_after(id, shared))
}

/// Ngay SAU khi xoá tài khoản `id` ở `tenant`: không khách nào khác có tài khoản của họ thì ghi rằng đó là tài khoản cuối cùng. Hỏi sau chứ không trước, nên
/// hai khách cùng xoá một lúc thì bên xong sau vẫn thấy đúng. Không hỏi được hết (một database không mở được) thì trả lỗi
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
/// khi `finish` nói đã hỏi hết.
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
        // Dòng của khách chờ xoá hẳn, hay nằm ngoài placement của khách, không phải tài khoản còn dùng.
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
        homes.finish()?;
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
    let mut latest: HashMap<Uuid, (Timestamp, bool)> = HashMap::new();
    let mut note = |id: Uuid, at: Timestamp, counts: bool| {
        let known = latest.entry(id).or_insert((at, counts));
        if known.0 < at {
            *known = (at, counts);
        }
    };
    for row in &here {
        if let Some(at) = row.account_deleted_at {
            note(row.user_id, at, row.last_account);
        }
        if let Some(at) = row.erasure_requested_at {
            note(row.user_id, at, true);
        }
    }
    // Hầu hết lần gọi không có dấu nào ở khách nhà: khi đó không hỏi sổ khách.
    if !visitors.is_empty() {
        let ours = tenants.data_shared_until(tenant.id()).await?;
        for (home, found) in &visitors {
            // Dữ liệu hai bên từng ở chung một chỗ chỉ khi cả hai có mặt trong một lượt nào đó; lượt sau cùng quyết.
            let theirs = tenants.data_shared_until(home.id()).await?;
            let shared = ours.zip(theirs).map(|(ours, theirs)| ours.max(theirs));
            for row in found {
                let Some(at) = row.account_deleted_at else { continue };
                let visited = shared.is_none() || created_after(row.user_id, shared);
                note(row.user_id, at, row.last_account && visited);
            }
        }
    }
    let people = latest.into_iter().filter(|(_, (_, counts))| *counts).map(|(id, _)| id).collect();
    let mut proofs = here;
    proofs.extend(visitors.into_iter().flat_map(|(_, found)| found));
    Ok(Counting { people, proofs })
}

/// Các khách mà người có tài khoản ở đó vào một khách được: khách cha các cấp, khách gốc của sandbox (khách nền tảng thì vào mọi khách, không kể ở
/// đây).
pub(crate) struct Homes {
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
        let living = all.into_iter().filter(|home| !erased.contains(home)).collect();
        Ok(Homes { living })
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

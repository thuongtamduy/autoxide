// Đọc luồng thay đổi (`SyncLog::changes`): con trỏ, một trang dòng thay đổi và bản ghi có chia sẻ vừa kết thúc. Tách
// khỏi `mod.rs` theo trách nhiệm.
//
// Con trỏ có hai vị trí: dòng thay đổi cuối đã qua (UUIDv7 của dòng) và chia sẻ kết thúc cuối đã qua — keyset
// (lúc kết thúc, id chia sẻ), như mọi danh sách khác: một lệnh kết thúc hàng loạt ghi cùng một `ended_at` cho hàng
// nghìn dòng, chỉ mốc thời gian thì không chia trang được giữa các dòng trùng mốc.

use std::collections::{HashMap, HashSet};
use std::future::Future;

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait, Order, Query};
use uuid::Uuid;

use super::{
    ChangesQuery, DEFAULT_LIMIT, LOAD_CHUNK, Loaded, MAX_LIMIT, SETTLE, SyncChange, SyncLog,
    SyncResource, relocation,
};
use crate::access::Principal;
use crate::error::{Error, ErrorKind, FieldError};
use crate::pagination::{Page, Pagination};
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// How much of the oldest end of the retention period a first sync (no change position yet) leaves out: a position
/// there would expire before the device asks for the next page.
const FIRST_SYNC_MARGIN: jiff::SignedDuration = jiff::SignedDuration::from_hours(1);

/// Where a device is in the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cursor {
    /// The last change row passed (its UUIDv7).
    pub(super) change: Uuid,
    /// The last share end passed: when it ended (or expired) and the share's id.
    pub(super) ended: (Timestamp, Uuid),
}

impl Cursor {
    /// `<change row>.<end, nanoseconds since 1970>.<share id>` — the exact stored end, so `(end, id) > position`
    /// never re-reads the row it stopped at.
    pub(super) fn encode(self) -> String {
        format!("{}.{}.{}", self.change, self.ended.0.as_unix_nanos(), self.ended.1)
    }

    /// The cursor `raw`; a bare change-row id (older cursors) has passed no share end after its time.
    fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.split('.');
        let change = Uuid::parse_str(parts.next()?).ok()?;
        let ended = match (parts.next(), parts.next(), parts.next()) {
            (None, _, _) => (cursor_time(change)?, Uuid::nil()),
            (Some(nanos), Some(id), None) => {
                (Timestamp::from_unix_nanos(nanos.parse().ok()?)?, Uuid::parse_str(id).ok()?)
            }
            _ => return None,
        };
        // UUID rỗng: chưa qua dòng thay đổi nào (lần gọi không con trỏ); còn lại phải là UUIDv7 của một dòng.
        if !change.is_nil() {
            cursor_time(change)?;
        }
        Some(Cursor { change, ended })
    }
}

impl SyncLog {
    /// One page of changes of kind `resource` after the cursor of `query`, within the read permission scope
    /// of `principal`. `load` receives the IDs of the records that still exist (not deleted), at most 500
    /// per call (it may be called several times), and returns the current version of those the module
    /// still lets the caller read (filtered by tenant); a record not returned becomes a deletion mark.
    /// `load` reads with `read_latest()`: a lagging replica would still show a share that has ended and
    /// the device would keep the record.
    ///
    /// A page holds at most `limit` entries: first the records whose share to the caller ended or expired after the
    /// cursor (re-checked: the current record, or a deletion mark), then the change rows.
    pub async fn changes<T, F, Fut>(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        resource: &SyncResource,
        query: &ChangesQuery,
        mut load: F,
    ) -> Result<Page<SyncChange<T>>, Error>
    where
        F: FnMut(Vec<Uuid>) -> Fut,
        Fut: Future<Output = Result<Loaded<T>, Error>>,
    {
        let alias = Alias::new("sync_change");
        let column = |name: &str| Expr::col((alias.clone(), Alias::new(name)));
        let scope = match &resource.shares {
            // Loại chia sẻ được: như danh sách của module (`scope_on`) — phạm vi HOẶC được chia sẻ, theo `record_id`.
            Some(kind) => principal.scope_condition_on_shared(
                tenant.id(),
                &resource.read,
                kind,
                column("record_id"),
                column("org_id"),
                Some(column("owner_id")),
            )?,
            None => principal.scope_condition_on(
                &resource.read,
                column("org_id"),
                Some(column("owner_id")),
            )?,
        };
        let (cursor, limit) = self.check(query)?;
        let size = limit as usize;
        // Database chính (`fresh_connection`), không pool đọc: bản sao đọc trễ hơn `SETTLE` thì dòng thay đổi vừa
        // commit chưa hiện ra mà con trỏ trả về đã vượt qua nó — thiết bị mất thay đổi đó mãi.
        let connection = tenant.database().fresh_connection();
        // Mốc tách / gộp khách (`relocation`): con trỏ cũ hơn mốc → tải lại từ đầu; không con trỏ thì đọc sau mốc (thiết
        // bị vừa tải lại danh sách), và không trả con trỏ nào cũ hơn mốc.
        let reset = relocation::last_reset(connection, &self.table, tenant.id()).await?;
        // Vị trí dòng thay đổi của con trỏ; UUID rỗng = "từ đầu" (lần gọi không con trỏ chưa qua dòng nào).
        let passed = cursor.map(|cursor| cursor.change).filter(|change| !change.is_nil());
        // Con trỏ trước lần tách / gộp khách: dòng thay đổi trước mốc, hay (chưa qua dòng nào — lần đồng bộ đầu) vị trí
        // chia sẻ kết thúc trước mốc: danh sách thiết bị đã tải cũ hơn mốc.
        if let (Some(cursor), Some(reset)) = (cursor, reset) {
            let before = match passed {
                Some(change) => change < reset,
                None => cursor_time(reset).is_some_and(|at| cursor.ended.0 < at),
            };
            if before {
                return Err(expired());
            }
        }
        // Không bao giờ dưới mốc: mọi dòng trả ra đều sau mốc, và dòng trước mốc đều đã commit (khách đứng yên
        // `moving` lúc tách / gộp), nên nâng con trỏ lên mốc không bỏ sót gì.
        let settled =
            std::cmp::max(settled_cursor(Timestamp::now() - SETTLE), reset.unwrap_or_default());
        let settled_at = cursor_time(settled).unwrap_or_else(|| Timestamp::now() - SETTLE);
        let floor = (settled_at, Uuid::nil());

        // Chia sẻ cho người gọi đã kết thúc / hết hạn sau con trỏ: kết thúc không ghi dòng thay đổi của module, và dòng
        // thay đổi cũ của bản ghi giờ bị lọc khỏi luồng của họ — kiểm lại bản ghi (tải lại theo quyền hiện tại; không còn
        // đọc được thì là dấu xoá). Không con trỏ (thiết bị vừa tải danh sách): từ đầu hạn giữ, như dòng thay đổi — chia
        // sẻ kết thúc giữa lúc tải danh sách và lúc gọi cũng tới, dù danh sách đọc bản sao trễ.
        //
        // Hai phần. Đã ổn định (trước mốc ổn định): phân trang keyset, vị trí đi qua chúng. Mới (từ mốc): chỉ gửi kèm phần
        // trang còn trống, vị trí KHÔNG vượt mốc — lệnh kết thúc commit muộn (lúc kết thúc trước một mục đã gửi) vẫn tới,
        // mục mới có thể đến lại (vô hại), và gửi ngay chứ không chờ mốc.
        //
        // Rào nút xét NGAY khi đọc, trước khi tính vị trí: vị trí chỉ dừng ở mục trả ra hay ở mốc ổn định, không bao giờ
        // ở chia sẻ bị rào lọc (con trỏ không lộ id hay lúc kết thúc của nó). Đọc tiếp từng lô tới khi đủ `limit + 1` mục
        // qua rào hay hết phần đã ổn định.
        // Không con trỏ: từ đầu hạn giữ, nhưng không trước mốc tách / gộp khách (danh sách tải sau mốc đã phản ánh các
        // lần kết thúc trước mốc; con trỏ trước mốc bị 410 — trả ra thì thiết bị tải lại mãi).
        // Bỏ giờ đầu của hạn giữ: dòng ở đó (chưa tới lượt dọn) cho ra con trỏ sắp quá hạn — 410 ngay lần gọi sau, thiết
        // bị tải lại rồi lại nhận đúng trang đó. Danh sách vừa tải đã có các thay đổi ấy.
        let origin = std::cmp::max(
            Timestamp::now() - self.keep + FIRST_SYNC_MARGIN,
            reset.and_then(cursor_time).unwrap_or_default(),
        );
        let start_ended = cursor.map_or((origin, Uuid::nil()), |cursor| cursor.ended);
        let shared = resource.shares.is_some();
        let take = u64::from(limit) + 1;
        let mut ended = Vec::new();
        if shared {
            let mut from = start_ended;
            loop {
                let span = (from, settled_at);
                let batch =
                    self.ended_shares(connection, tenant, principal, resource, span, take).await?;
                let Some((_, last)) = batch.last() else { break };
                from = *last;
                let exhausted = (batch.len() as u64) < take;
                ended.extend(self.shown(connection, tenant, principal, resource, batch).await?);
                if exhausted || ended.len() > size {
                    break;
                }
            }
        }
        let more_ended = ended.len() > size;
        ended.truncate(size);

        // Dòng thay đổi lấp phần còn lại của trang.
        let room = size - ended.len();
        let mut rows = Vec::new();
        let mut more_rows = room == 0;
        if !more_ended && room > 0 {
            let mut select = Query::select();
            select
                .columns(
                    ["id", "record_id", "deleted"].map(|name| (alias.clone(), Alias::new(name))),
                )
                .from_as(Alias::new(&*self.table), alias.clone())
                .and_where(column("tenant_id").eq(tenant.id().as_uuid()))
                .and_where(column("resource").eq(resource.name))
                .cond_where(scope)
                .order_by((alias.clone(), Alias::new("id")), Order::Asc)
                .limit(room as u64 + 1);
            // Chưa qua dòng nào: từ đầu hạn giữ (như vị trí chia sẻ kết thúc), không trước mốc tách / gộp khách. Mép này
            // tính lại ở mỗi lần gọi: con trỏ chưa qua dòng nào (trang đầu chỉ có chia sẻ kết thúc) đi tiếp sau đó thì
            // dòng trong khoảng mép dịch đi (gần hết hạn giữ, danh sách vừa tải đã có) không gửi — chủ ý.
            let after = passed.unwrap_or_else(|| {
                std::cmp::max(reset.unwrap_or_default(), settled_cursor(origin))
            });
            select.and_where(column("id").gt(after));
            for row in connection.query_all(&select).await? {
                rows.push((
                    row.try_get::<Uuid>("", "id")?,
                    row.try_get::<Uuid>("", "record_id")?,
                    row.try_get::<bool>("", "deleted")?,
                ));
            }
            more_rows = rows.len() > room;
            rows.truncate(room);
        }
        let mut more = more_ended || more_rows;
        // Chia sẻ kết thúc từ mốc: chỉ trong chỗ trống còn lại (không làm trang dài hơn `limit`, không chiếm chỗ của dòng
        // thay đổi — không thì `next` đọc lại chúng mãi), chỉ khi phần đã ổn định đã hết. Trang cuối hết chỗ mà còn mục
        // như vậy: báo còn trang sau — trang đó không còn dòng thay đổi nên có chỗ (vị trí dòng thay đổi đã tiến, không
        // lặp); quá `limit` mục thì phần dư chờ qua mốc rồi tới theo trang như thường.
        if shared && !more {
            let left = size - ended.len() - rows.len();
            let after = std::cmp::max(start_ended, floor);
            let recent = self
                .ended_shares(
                    connection,
                    tenant,
                    principal,
                    resource,
                    (after, Timestamp::now()),
                    left as u64 + 1,
                )
                .await?;
            let mut recent = self.shown(connection, tenant, principal, resource, recent).await?;
            if recent.len() > left && !rows.is_empty() {
                more = true;
            }
            recent.truncate(left);
            ended.extend(recent);
        }

        // Vị trí sau trang này. Dòng thay đổi: dòng cuối (còn trang sau), giữ nguyên (trang chỉ có chia sẻ kết thúc), hay
        // mốc ổn định (đã đọc hết). Chia sẻ kết thúc: mục đã ổn định cuối (còn mục sau), hay mốc ổn định (đã đọc hết) —
        // không bao giờ vượt mốc, kể cả `next`. Vị trí trong con trỏ của từng mục cũng không vượt mốc.
        let held = passed.unwrap_or_default();
        let change_end = match rows.last() {
            Some((id, _, _)) if more => std::cmp::min(*id, settled),
            None if more => held,
            _ => std::cmp::max(settled, held),
        };
        let ended_end = match ended.last() {
            Some((_, position)) if more_ended => *position,
            _ => std::cmp::max(start_ended, floor),
        };
        let end = Cursor { change: change_end, ended: ended_end };
        // `next` đi tiếp từ dòng thay đổi cuối thật (như trước), vị trí chia sẻ kết thúc như trên.
        let next = more.then(|| {
            let change = rows.last().map_or(end.change, |(id, _, _)| *id);
            Cursor { change, ended: end.ended }.encode()
        });

        // Mỗi bản ghi một mục, ở vị trí lần đổi cuối của nó trong trang.
        let mut last: HashMap<Uuid, usize> = HashMap::new();
        for (index, (_, record, _)) in rows.iter().enumerate() {
            last.insert(*record, index);
        }
        // Chia sẻ kết thúc: một mục mỗi bản ghi (lần cuối), bỏ bản ghi đã có dòng thay đổi trong trang.
        let mut seen = HashSet::new();
        let mut gone: Vec<(Uuid, (Timestamp, Uuid))> = ended
            .iter()
            .rev()
            .filter(|(record, _)| !last.contains_key(record) && seen.insert(*record))
            .copied()
            .collect();
        gone.reverse();

        let mut alive: Vec<Uuid> = gone.iter().map(|(record, _)| *record).collect();
        alive.extend(
            rows.iter()
                .enumerate()
                .filter(|(index, (_, record, deleted))| !deleted && last.get(record) == Some(index))
                .map(|(_, (_, record, _))| *record),
        );
        // Theo khúc: chia sẻ kết thúc hàng loạt có thể đưa nhiều id vào một trang.
        let mut loaded: HashMap<Uuid, (Timestamp, T)> = HashMap::with_capacity(alive.len());
        for chunk in alive.chunks(LOAD_CHUNK) {
            for (id, version, data) in load(chunk.to_vec()).await? {
                loaded.insert(id, (version, data));
            }
        }
        let mut item = |id: Uuid, at: Cursor, deleted: bool| match loaded.remove(&id) {
            Some((version, data)) if !deleted => SyncChange {
                id,
                cursor: at.encode(),
                deleted: false,
                version: Some(crate::version::etag(version)),
                data: Some(data),
            },
            _ => SyncChange { id, cursor: at.encode(), deleted: true, version: None, data: None },
        };
        let mut items = Vec::with_capacity(gone.len() + last.len());
        // Mục chia sẻ đã kết thúc đi trước, mỗi mục mang vị trí của chính nó (dòng thay đổi chưa qua): thiết bị lưu con
        // trỏ sau từng mục rồi dừng giữa trang thì lần sau tiếp đúng chỗ.
        // Vị trí dòng thay đổi của chúng là của con trỏ (UUID rỗng khi chưa qua dòng nào).
        for (record, position) in &gone {
            let at = Cursor { change: held, ended: std::cmp::min(*position, floor) };
            items.push(item(*record, at, false));
        }
        for (index, (change_id, record, deleted)) in rows.iter().enumerate() {
            if last.get(record) != Some(&index) {
                continue;
            }
            let at = Cursor { change: std::cmp::min(*change_id, settled), ended: end.ended };
            items.push(item(*record, at, *deleted));
        }
        // Mục cuối mang vị trí cuối trang (kể cả phần đã đọc mà không ra mục: chia sẻ ngoài rào, bản ghi trùng).
        if let Some(final_item) = items.last_mut()
            && !more
        {
            final_item.cursor = end.encode();
        }
        // Mọi trang mang vị trí cuối trang, kể cả trang rỗng: lần đồng bộ sau đi tiếp từ đây.
        let pagination = Pagination::new(limit, next).with_resume_cursor(Some(end.encode()));
        Ok(Page { data: items, pagination })
    }

    /// The shares of the kind of `resource` to `principal` that ended or expired after position `after` and before
    /// `until` (`span`, `until` not included), at most `take`, as `(record, (end, share id))` in keyset order.
    async fn ended_shares<C: ConnectionTrait>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        principal: &Principal,
        resource: &SyncResource,
        (after, until): ((Timestamp, Uuid), Timestamp),
        take: u64,
    ) -> Result<Vec<(Uuid, (Timestamp, Uuid))>, Error> {
        let Some(kind) = resource.shares else { return Ok(Vec::new()) };
        let Some(statements) =
            principal.shares_ended_after(tenant.id(), &resource.read, &kind, after, until, take)
        else {
            return Ok(Vec::new());
        };
        let mut ended = Vec::new();
        for statement in statements {
            for row in connection.query_all(&statement).await? {
                let record = row.try_get_by_index::<Uuid>(0)?;
                let at = row.try_get_by_index::<Timestamp>(1)?;
                ended.push((record, (at, row.try_get_by_index::<Uuid>(2)?)));
            }
        }
        ended.sort_by_key(|(_, position)| *position);
        ended.truncate(usize::try_from(take).unwrap_or(usize::MAX));
        Ok(ended)
    }

    /// The entries of `batch` whose record the caller's unit fence lets the feed name ([`through_fence`](Self::through_fence)),
    /// in the same order.
    async fn shown<C: ConnectionTrait>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        principal: &Principal,
        resource: &SyncResource,
        batch: Vec<(Uuid, (Timestamp, Uuid))>,
    ) -> Result<Vec<(Uuid, (Timestamp, Uuid))>, Error> {
        if batch.is_empty() {
            return Ok(batch);
        }
        let ids: Vec<Uuid> = batch.iter().map(|(record, _)| *record).collect();
        let shown = self.through_fence(connection, tenant, principal, resource, &ids).await?;
        Ok(batch.into_iter().filter(|(record, _)| shown.contains(record)).collect())
    }

    /// The records among `ids` the caller's unit fence lets the feed name (every one when there is no fence): with a
    /// change row of `resource` inside the fence (the feed brought it through the fence once), or now at a unit
    /// inside it. No id of a record outside the fence leaks.
    async fn through_fence<C: ConnectionTrait>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        principal: &Principal,
        resource: &SyncResource,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, Error> {
        let column = |name: &str| Expr::col((Alias::new("sync_change"), Alias::new(name)));
        let Some(condition) = principal.fence_condition_on(column("org_id")) else {
            return Ok(ids.iter().copied().collect());
        };
        let mut found = self.within(connection, tenant, resource, ids, condition).await?;
        // Dòng thay đổi trong rào có thể đã bị dọn sau hạn giữ (chia sẻ lâu năm tự hết hạn): bản ghi đang ở nút trong rào
        // thì vẫn báo — người gọi từng thấy nó qua chia sẻ, nút của nó trong rào của chính họ. Nút của bản ghi hỏi module
        // theo lô (`ShareTarget::targets`, mỗi lô 500 id), rào xét gộp một câu mỗi 500 nút.
        let target = resource.shares.and_then(|kind| self.shareables.target(kind.name()));
        if let Some(target) = target {
            let missing: Vec<Uuid> =
                ids.iter().filter(|id| !found.contains(*id)).copied().collect();
            let mut units = Vec::new();
            for chunk in missing.chunks(LOAD_CHUNK) {
                let asked: HashSet<&Uuid> = chunk.iter().collect();
                // Chỉ id đã hỏi: module trả thừa cũng không đưa id lạ vào luồng.
                units.extend(
                    target
                        .targets(tenant, chunk)
                        .await?
                        .into_iter()
                        .filter(|(id, _)| asked.contains(id))
                        .map(|(id, at)| (id, at.org)),
                );
            }
            let orgs: Vec<_> = units.iter().map(|(_, org)| *org).collect();
            let latest = tenant.db().read_latest();
            let inside = principal.units_in_fence(&latest, tenant.id(), &orgs).await?;
            found.extend(units.iter().filter(|(_, org)| inside.contains(org)).map(|(id, _)| *id));
        }
        Ok(found)
    }

    /// The records among `ids` with a change row of `resource` that passes `fence` (the caller's unit fence).
    async fn within<C: ConnectionTrait>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        resource: &SyncResource,
        ids: &[Uuid],
        fence: Condition,
    ) -> Result<HashSet<Uuid>, Error> {
        let alias = Alias::new("sync_change");
        let column = |name: &str| Expr::col((alias.clone(), Alias::new(name)));
        let mut found = HashSet::new();
        // Từng khúc 500 id: dưới trần tham số của SQLite và Postgres.
        for chunk in ids.chunks(LOAD_CHUNK) {
            let mut select = Query::select();
            select
                .distinct()
                .column((alias.clone(), Alias::new("record_id")))
                .from_as(Alias::new(&*self.table), alias.clone())
                .and_where(column("tenant_id").eq(tenant.id().as_uuid()))
                .and_where(column("resource").eq(resource.name))
                .and_where(column("record_id").is_in(chunk.iter().copied()))
                .cond_where(fence.clone());
            for row in connection.query_all(&select).await? {
                found.insert(row.try_get::<Uuid>("", "record_id")?);
            }
        }
        Ok(found)
    }

    /// The cursor (checked to be within the retention period) and the number of entries of the page.
    pub(super) fn check(&self, query: &ChangesQuery) -> Result<(Option<Cursor>, u32), Error> {
        let mut problems = Vec::new();
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            problems.push(
                FieldError::new("limit", "range", "must be between {min} and {max}")
                    .with_param("min", 1)
                    .with_param("max", MAX_LIMIT),
            );
        }
        let cursor = match query.cursor.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
            None => None,
            Some(raw) => match Cursor::parse(raw) {
                Some(cursor) => {
                    let oldest = Timestamp::now() - self.keep;
                    let at = cursor_time(cursor.change).unwrap_or(oldest);
                    if problems.is_empty() && (at < oldest || cursor.ended.0 < oldest) {
                        return Err(expired());
                    }
                    Some(cursor)
                }
                None => {
                    problems.push(FieldError::new(
                        "cursor",
                        "invalid",
                        "must be the `cursor` of a change this endpoint returned",
                    ));
                    None
                }
            },
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok((cursor, limit))
    }
}

/// Error 410: the cursor is older than the retention period, or than a split / merge of the tenant; reload from the
/// start.
fn expired() -> Error {
    Error::new(
        ErrorKind::Gone,
        "sync_cursor_expired",
        "This cursor is older than the changes the server keeps, or than a split or merge of this \
         tenant. Load the list again, then ask for changes without `cursor`.",
    )
}

/// The time of the cursor (UUIDv7); `None` when it is not a UUIDv7.
pub(super) fn cursor_time(id: Uuid) -> Option<Timestamp> {
    if id.get_version_num() != 7 {
        return None;
    }
    let (seconds, nanos) = id.get_timestamp()?.to_unix();
    Timestamp::from_unix(i64::try_from(seconds).ok()?, nanos)
}

/// The smallest UUIDv7 of millisecond `at`: every row from that millisecond on is greater than it.
pub(super) fn settled_cursor(at: Timestamp) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap_or_default();
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    bytes[6] = 0x70;
    bytes[8] = 0x80;
    Uuid::from_bytes(bytes)
}

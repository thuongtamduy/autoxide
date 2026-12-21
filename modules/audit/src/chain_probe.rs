//! Bước kiểm `audit.chain` của `autoxide doctor` và task `audit.verify_anchors`: kiểm chuỗi băm của mọi khách trên
//! từng database, so với checkpoint neo ra ngoài.

use super::*;
use crate::cross_tenant::VERIFY_CHAINS;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::security::Checkpoint;
use autoxide_kernel::unstable::tenancy::DatabaseSweep;

/// Bước kiểm `audit.chain` của `autoxide doctor`: kiểm chuỗi của từng khách trên từng database.
/// Kết quả kiểm một database.
#[derive(Debug, Default)]
pub(crate) struct Checked {
    /// Số dòng audit đã kiểm.
    pub entries: u64,
    /// Số checkpoint đã so.
    pub checkpoints: u64,
    /// Chỗ hỏng đầu tiên.
    pub broken: Option<String>,
    /// Khách có dòng mới mà checkpoint mới nhất đã quá cũ (job ký bị chặn hay không chạy).
    pub stale: Option<String>,
    /// Khách có lượt xoay khoá chuỗi chưa xong (bằng chứng đã xoá chưa ký lại: bộ ghi và job dọn đang từ chối).
    pub unfinished: Option<String>,
}

pub(crate) struct ChainProbe {
    /// Cửa sang mọi database và mọi khách (lý do `audit.verify_chains`; đếm theo module).
    pub tenants: autoxide_kernel::unstable::tenancy::TenantDirectory,
    /// Khoá chuỗi của mọi khách.
    pub keys: DataKeys,
    /// Nơi lưu checkpoint neo ra ngoài (không có: bỏ phần so checkpoint).
    pub anchors: crate::anchor::Anchors,
    /// Dòng chưa có checkpoint quá tuổi này thì báo ([`crate::anchor::LATE`]; test đặt ngắn hơn).
    pub late: autoxide_kernel::time::Duration,
}

impl ChainProbe {
    /// Mọi database của bản cài, mỗi cái kèm handle quét mọi khách trên nó.
    pub(crate) async fn databases(&self) -> Result<Vec<DatabaseSweep>, Error> {
        self.tenants.every_database(&VERIFY_CHAINS).await
    }

    /// Khách `id` trong sổ khách (kể cả khách đã xoá / gộp), để biết placement và trạng thái.
    async fn registered(&self, id: TenantId) -> Result<TenantContext, Error> {
        self.tenants.open_other_tenant(id, &VERIFY_CHAINS).await
    }

    /// Kiểm mọi chuỗi trên database `sweep`, và chuỗi với checkpoint ngoài database — checkpoint mới nhất, hay mọi
    /// checkpoint khi `every_checkpoint`: (số dòng đã kiểm, số checkpoint đã so, chỗ hỏng đầu tiên nếu có).
    pub(crate) async fn check(
        &self,
        sweep: &DatabaseSweep,
        every_checkpoint: bool,
    ) -> Result<Checked, Error> {
        let placement = sweep.placement();
        let all = sweep.all_tenants();
        // Sổ khách đọc TRƯỚC khi mở snapshot: trong lúc snapshot mở, một kết nối đọc đã bận (pool đọc có thể chỉ có
        // một kết nối). Tra cả khách đã xoá / gộp (không có trong `all_tenants`) để biết placement và trạng thái của
        // họ; khách tra lỗi thì coi như đang phục vụ ở đây (đóng khi lỗi).
        let mut registry: std::collections::HashMap<
            Uuid,
            (autoxide_kernel::unstable::tenancy::PlacementId, TenantStatus),
        > = std::collections::HashMap::new();
        // Checkpoint mới nhất của từng khách, cũng đọc TRƯỚC snapshot: job ký có thể gửi checkpoint mới trong lúc snapshot
        // mở, ở số thứ tự snapshot chưa thấy — so nó sẽ báo nhầm "chuỗi bị cắt". Chỉ so checkpoint đã có trước snapshot
        // (số thứ tự không quá checkpoint mới nhất đọc ở đây); checkpoint sau đó để lượt kiểm sau.
        let mut anchored: HashMap<Uuid, Checkpoint> = HashMap::new();
        // tenant-scope: liệt kê khách có chuỗi trên database này để tra sổ khách trước khi kiểm.
        let chained: Vec<(TenantKey,)> =
            all.read().find::<ChainHead>().select((ChainHead::TENANT_ID,)).all().await?;
        for (tenant,) in chained {
            let id = TenantId::from_uuid(tenant.as_uuid());
            if let Ok(found) = self.registered(id).await {
                registry.insert(tenant.as_uuid(), (found.placement(), found.status()));
            }
            if let Some(anchor) = self.anchors.get()
                && let Some(latest) = anchor.latest(id).await?
            {
                anchored.insert(tenant.as_uuid(), latest);
            }
        }
        // Một bức ảnh nhất quán: dòng mới ghi giữa chừng không làm lệch đầu chuỗi với các dòng. Bước kiểm đọc
        // chuỗi của mọi khách nên dùng handle quét mọi khách (có lý do, đếm trong số đo của kernel).
        let snapshot = all.begin_snapshot().await?;
        let tenants: Vec<(TenantKey,)> =
            snapshot.find::<ChainHead>().select((ChainHead::TENANT_ID,)).all().await?;
        let mut checked = Checked::default();
        let anchor = self.anchors.get();
        for (tenant,) in tenants {
            // Khách đã xoá hẳn: phần nhật ký giữ theo luật (`erased.rs`) không còn khoá chuỗi (huỷ cùng khách) và đã bỏ
            // dữ liệu, nên không kiểm được nữa; job dọn xoá nó khi quá hạn. Chỉ tin trạng thái `deleted` đọc được ở sổ khách
            // (bia mộ không mở lại được); khách tra lỗi vẫn bị kiểm (đóng khi lỗi).
            if registry
                .get(&tenant.as_uuid())
                .is_some_and(|(_, status)| *status == TenantStatus::Deleted)
            {
                continue;
            }
            let keys = match crate::chain::keys_to_verify(
                &self.keys.in_sweep(&all, TenantId::from_uuid(tenant.as_uuid())),
            )
            .await?
            {
                Ok(keys) => keys,
                // Khoá chuỗi bị sửa tay: báo hỏng kèm lý do, không thành lỗi của bước kiểm.
                Err(reason) => {
                    let tenant = tenant.as_uuid();
                    snapshot.finish().await?;
                    checked.broken = Some(format!("tenant {tenant}: {reason}"));
                    return Ok(checked);
                }
            };
            // Mốc neo của đoạn đã xoá theo thời hạn lưu: số dòng đếm chỉ phần còn giữ; dòng chưa neo tìm sau mốc.
            let pruned = snapshot
                .find::<ChainHead>()
                .filter(ChainHead::TENANT_ID.eq(tenant))
                .filter(ChainHead::NAME.eq(HEAD.to_owned()))
                .one()
                .await?
                .and_then(|head| head.pruned_to)
                .unwrap_or(0);
            match verify(&snapshot, tenant, &keys).await? {
                Verdict::Intact(last) => {
                    checked.entries +=
                        last.saturating_sub(u64::try_from(pruned).unwrap_or_default());
                    let head = snapshot
                        .find::<ChainHead>()
                        .filter(ChainHead::TENANT_ID.eq(tenant))
                        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
                        .one()
                        .await?;
                    if checked.unfinished.is_none()
                        && let Some(head) = head
                        && crate::forgotten::handover_pending(&snapshot, tenant, &head, &keys)
                            .await?
                    {
                        checked.unfinished = Some(format!("tenant {}", tenant.as_uuid()));
                    }
                }
                Verdict::Broken { sequence, id, reason } => {
                    let at = id.map_or_else(String::new, |id| format!(" (id {id})"));
                    let tenant = tenant.as_uuid();
                    snapshot.finish().await?;
                    checked.broken =
                        Some(format!("tenant {tenant}: entry #{sequence}{at} — {reason}"));
                    return Ok(checked);
                }
            }
            let Some(anchor) = &anchor else { continue };
            let id = TenantId::from_uuid(tenant.as_uuid());
            // Bản sao cũ để lại trên placement nguồn sau khi dời khách (`--keep-source`): checkpoint mới hơn thuộc
            // placement hiện tại của khách, không so ở đây.
            let current = registry.get(&tenant.as_uuid()).copied();
            if current.is_some_and(|(at, _)| at != placement) {
                continue;
            }
            let latest = anchored.remove(&tenant.as_uuid());
            let checkpoints = match (&latest, every_checkpoint) {
                (None, _) => Vec::new(),
                (Some(latest), true) => {
                    let mut all = anchor.checkpoints(id).await?;
                    all.retain(|checkpoint| checkpoint.sequence <= latest.sequence);
                    all
                }
                (Some(_), false) => latest.into_iter().collect(),
            };
            let head = snapshot
                .find::<ChainHead>()
                .filter(ChainHead::TENANT_ID.eq(tenant))
                .filter(ChainHead::NAME.eq(HEAD.to_owned()))
                .one()
                .await?;
            let head_sequence = head.map_or(0, |head| head.sequence);
            let anchored_up_to = checkpoints.last().map_or(0, |checkpoint| checkpoint.sequence);
            // Job ký bị chặn (lịch nằm trong chính database) thì cửa sổ tấn công dài ra: dòng đầu tiên chưa được neo
            // đã ghi quá ba chu kỳ mà vẫn chưa có checkpoint là đáng ngờ. Giờ ghi của dòng nằm trong HMAC của chuỗi nên
            // không sửa được. Khách đã xoá / gộp (job không ký nữa) không tính; khách đang dời / khởi tạo có hạn dài hơn.
            if head_sequence > anchored_up_to && checked.stale.is_none() {
                let first = snapshot
                    .find::<AuditEntry>()
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(AuditEntry::SEQUENCE.eq(Some(anchored_up_to.max(pruned) + 1)))
                    .one()
                    .await?;
                // Job bỏ qua khách đang dời / đang khởi tạo: với khách đó cho hạn dài hơn, không bỏ hẳn (đổi trạng thái
                // trong sổ không được thành cách tắt bước kiểm).
                let limit = match current.map(|(_, status)| status) {
                    Some(TenantStatus::Moving | TenantStatus::Provisioning) => {
                        Some(crate::anchor::LATE_WHILE_MOVING)
                    }
                    // Khách bỏ dở chờ xoá hẳn (`abandoned`): như khách đã xoá, không còn ai neo chuỗi của nó.
                    Some(
                        TenantStatus::Deleted | TenantStatus::Merged | TenantStatus::Abandoned,
                    ) => None,
                    _ => Some(self.late),
                };
                if let Some(first) = first
                    && let Some(limit) = limit
                    && first.recorded_at + limit < autoxide_kernel::time::Timestamp::now()
                {
                    checked.stale = Some(format!(
                        "tenant {}: entry #{} (written {}) still has no checkpoint{}",
                        tenant.as_uuid(),
                        anchored_up_to.max(pruned) + 1,
                        first.recorded_at,
                        if checkpoints.is_empty() {
                            " (none yet: the `audit.anchor` job may not have run since checkpoints were \
                             turned on)"
                        } else {
                            ""
                        }
                    ));
                }
            }
            if checkpoints.is_empty() {
                continue;
            }
            let sign_keys =
                match crate::anchor::sign_keys_to_verify(&self.keys.in_sweep(&all, id)).await? {
                    Ok(sign_keys) => sign_keys,
                    // Khoá ký bị sửa tay: báo hỏng kèm lý do, không thành lỗi của bước kiểm.
                    Err(reason) => {
                        snapshot.finish().await?;
                        checked.broken = Some(format!("tenant {}: {reason}", tenant.as_uuid()));
                        return Ok(checked);
                    }
                };
            for checkpoint in &checkpoints {
                if let Some(reason) =
                    crate::anchor::check(&snapshot, tenant, checkpoint, &sign_keys).await?
                {
                    snapshot.finish().await?;
                    checked.broken = Some(format!(
                        "tenant {}: checkpoint #{} — {reason}",
                        tenant.as_uuid(),
                        checkpoint.sequence
                    ));
                    return Ok(checked);
                }
                checked.checkpoints += 1;
            }
        }
        snapshot.finish().await?;
        Ok(checked)
    }
}

#[autoxide_kernel::async_trait]
impl Probe for ChainProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.databases().await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let (mut total, mut stale, mut unfinished) = (0, None, None);
        for sweep in databases {
            let name = sweep.name();
            match self.check(&sweep, false).await {
                Ok(Checked { entries, broken: None, stale: late, unfinished: pending, .. }) => {
                    total += entries;
                    stale = stale.or(late);
                    unfinished = unfinished.or(pending);
                }
                Ok(Checked { broken: Some(broken), .. }) => {
                    return Finding::failed(format!(
                        "The audit log was tampered with on placement `{name}`: {broken} does \
                         not match the hash chain."
                    ))
                    .with_hint(
                        "Restore the audit_entry table from a backup taken before that entry, and \
                         find out who had write access to the database.",
                    );
                }
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot verify the audit log on placement `{name}`: {error}"
                    ));
                }
            }
        }
        // Xoá trọn đầu chuỗi cùng mọi dòng của một khách thì không còn chuỗi để kiểm: đối chiếu với sổ khách.
        let tenants = match self.tenants.every_tenant(&VERIFY_CHAINS).await {
            Ok(tenants) => tenants,
            Err(error) => return Finding::failed(format!("cannot list the tenants: {error}")),
        };
        for tenant in tenants {
            let head = tenant
                .db()
                .read()
                .find::<ChainHead>()
                .filter(ChainHead::NAME.eq(HEAD.to_owned()))
                .exists()
                .await;
            match head {
                Ok(true) => {}
                Ok(false) => {
                    return Finding::failed(format!(
                        "The audit log of tenant `{}` has no chain head: its entries were removed.",
                        tenant.slug()
                    ))
                    .with_hint(
                        "Restore the audit_entry and audit_chain tables from a backup, and find out \
                         who had write access to the database.",
                    );
                }
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot read the audit chain of tenant `{}`: {error}",
                        tenant.slug()
                    ));
                }
            }
        }
        if let Some(unfinished) = unfinished {
            return Finding::failed(format!(
                "An audit chain key rotation is not finished ({unfinished}): proofs of deleted accounts are \
                 not signed with the new key yet, so new audit entries and the retention purge are refused."
            ))
            .with_hint(format!(
                "If you rotated the key, run `{program} task audit.rotate_chain_key confirm=true resume=true` \
                 with no server writing (add `without_checkpoints=true` when no checkpoint store is configured); \
                 if nobody did, someone with write access to the database may have \
                 changed the chain head — restore it from a backup instead.", program = autoxide_kernel::program::name(),
            ));
        }
        if let Some(stale) = stale {
            return Finding::failed(format!("Audit checkpoints are not being written: {stale}."))
                .with_hint(format!(
                    "Check that the `audit.anchor` job runs (`{program} jobs`) and that the checkpoint \
                     store is reachable; a blocked job leaves recent audit entries unprotected.", program = autoxide_kernel::program::name(),
                ));
        }
        Finding::ok(format!("The audit log hash chains are intact ({total} entries)."))
    }
}

/// Task `audit.verify_anchors`: kiểm chuỗi của mọi khách với MỌI checkpoint ngoài database.
pub(crate) struct VerifyAnchors {
    pub probe: ChainProbe,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::task::TaskRun for VerifyAnchors {
    async fn run(&self, _: &autoxide_kernel::unstable::task::TaskArgs) -> Result<String, Error> {
        let Some(anchor) = self.probe.anchors.get() else {
            return Ok(
                "No checkpoint store is configured (AUTOXIDE_AUDIT_ANCHOR_DIR or a connector \
                       module); nothing to compare."
                    .to_owned(),
            );
        };
        let (mut total, mut anchored) = (0, 0);
        let mut chained = std::collections::HashSet::new();
        // Chuỗi bị sửa báo trước; checkpoint trễ báo sau khi đã kiểm mọi placement.
        let mut late = None;
        for sweep in self.probe.databases().await? {
            let (placement, name) = (sweep.placement(), sweep.name());
            let Checked { entries, checkpoints, broken, stale, .. } =
                self.probe.check(&sweep, true).await?;
            if late.is_none() {
                late = stale.map(|stale| format!("placement `{name}`: {stale}"));
            }
            if let Some(broken) = broken {
                return Err(Error::internal(format!(
                    "the audit log on placement `{name}` does not match its checkpoints: {broken}"
                )));
            }
            total += entries;
            anchored += checkpoints;
            // tenant-scope: liệt kê khách có chuỗi trên database này, để đối chiếu với nơi lưu checkpoint.
            let heads: Vec<(TenantKey,)> = sweep
                .all_tenants()
                .read()
                .find::<ChainHead>()
                .select((ChainHead::TENANT_ID,))
                .all()
                .await?;
            // Chỉ đầu chuỗi ở placement hiện tại của khách: bản sao cũ sau khi dời khách không che việc xoá chuỗi thật.
            for (tenant,) in heads {
                let id = TenantId::from_uuid(tenant.as_uuid());
                match self.probe.registered(id).await {
                    Ok(current) if current.placement() != placement => {}
                    _ => {
                        chained.insert(tenant.as_uuid());
                    }
                }
            }
        }
        // Khách có checkpoint ở nơi lưu mà không còn chuỗi: chỉ hợp lệ khi khách đã bị xoá hẳn / gộp (bia mộ trong sổ).
        let mut gone = Vec::new();
        for id in anchor.tenants().await? {
            if chained.contains(&id.as_uuid()) {
                continue;
            }
            let erased = matches!(
                self.probe.registered(id).await.map(|tenant| tenant.status()),
                Ok(autoxide_kernel::unstable::tenancy::TenantStatus::Deleted
                    | autoxide_kernel::unstable::tenancy::TenantStatus::Merged)
            );
            if !erased {
                return Err(Error::internal(format!(
                    "tenant {} has checkpoints but no audit chain: its audit log was removed",
                    id.as_uuid()
                )));
            }
            gone.push(id);
        }
        if let Some(late) = late {
            return Err(Error::internal(format!(
                "audit checkpoints are not being written: {late}"
            )));
        }
        Ok(format!(
            "{total} audit entries intact; {anchored} checkpoint(s) in `{}` match; {} erased \
             tenant(s) still have checkpoints.",
            anchor.name(),
            gone.len()
        ))
    }
}

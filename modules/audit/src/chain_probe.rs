//! Bước kiểm `audit.chain` của `autoxide doctor` và task `audit.verify_anchors`: kiểm chuỗi băm của mọi khách,
//! so với checkpoint neo ra ngoài.

use super::*;
use crate::cross_tenant::VERIFY_CHAINS;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::security::Checkpoint;

/// Kết quả một lượt kiểm.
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
    /// Cửa sang mọi khách (lý do `audit.verify_chains`; đếm theo module).
    pub tenants: autoxide_kernel::tenancy::TenantDirectory,
    /// Khoá chuỗi của mọi khách.
    pub keys: DataKeys,
    /// Nơi lưu checkpoint neo ra ngoài (không có: bỏ phần so checkpoint).
    pub anchors: crate::anchor::Anchors,
    /// Dòng chưa có checkpoint quá tuổi này thì báo ([`crate::anchor::LATE`]; test đặt ngắn hơn).
    pub late: autoxide_kernel::time::Duration,
}

impl ChainProbe {
    /// Khách `id` trong sổ khách (kể cả khách đã xoá), để biết trạng thái.
    async fn registered(&self, id: TenantId) -> Result<TenantContext, Error> {
        self.tenants.open_other_tenant(id, &VERIFY_CHAINS).await
    }

    /// Kiểm chuỗi của mọi khách, và chuỗi với checkpoint ngoài database — checkpoint mới nhất, hay mọi
    /// checkpoint khi `every_checkpoint`: (số dòng đã kiểm, số checkpoint đã so, chỗ hỏng đầu tiên nếu có).
    pub(crate) async fn check(&self, every_checkpoint: bool) -> Result<Checked, Error> {
        let all = self.tenants.sweep_all_tenants(&VERIFY_CHAINS)?;
        // Sổ khách đọc TRƯỚC khi mở snapshot: trong lúc snapshot mở, một kết nối đọc đã bận (pool đọc có thể chỉ có
        // một kết nối). Tra cả khách đã xoá (không có trong `every_tenant`) để biết trạng thái của họ; khách tra
        // lỗi thì coi như đang phục vụ (đóng khi lỗi).
        let mut registry: HashMap<Uuid, TenantStatus> = HashMap::new();
        // Checkpoint mới nhất của từng khách, cũng đọc TRƯỚC snapshot: job ký có thể gửi checkpoint mới trong lúc snapshot
        // mở, ở số thứ tự snapshot chưa thấy — so nó sẽ báo nhầm "chuỗi bị cắt". Chỉ so checkpoint đã có trước snapshot
        // (số thứ tự không quá checkpoint mới nhất đọc ở đây); checkpoint sau đó để lượt kiểm sau.
        let mut anchored: HashMap<Uuid, Checkpoint> = HashMap::new();
        // tenant-scope: liệt kê khách có chuỗi để tra sổ khách trước khi kiểm.
        let chained: Vec<(TenantKey,)> =
            all.read().find::<ChainHead>().select((ChainHead::TENANT_ID,)).all().await?;
        for (tenant,) in chained {
            let id = TenantId::from_uuid(tenant.as_uuid());
            if let Ok(found) = self.registered(id).await {
                registry.insert(tenant.as_uuid(), found.status());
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
            if registry.get(&tenant.as_uuid()) == Some(&TenantStatus::Deleted) {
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
            // không sửa được. Khách đã xoá (job không ký nữa) không tính; khách đang khởi tạo có hạn dài hơn.
            if head_sequence > anchored_up_to && checked.stale.is_none() {
                let first = snapshot
                    .find::<AuditEntry>()
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(AuditEntry::SEQUENCE.eq(Some(anchored_up_to.max(pruned) + 1)))
                    .one()
                    .await?;
                // Job bỏ qua khách đang khởi tạo: với khách đó cho hạn dài hơn, không bỏ hẳn (đổi trạng thái
                // trong sổ không được thành cách tắt bước kiểm).
                let limit = match registry.get(&tenant.as_uuid()) {
                    Some(TenantStatus::Provisioning) => {
                        Some(crate::anchor::LATE_WHILE_PROVISIONING)
                    }
                    // Khách chờ xoá hẳn (`abandoned`): như khách đã xoá, không còn ai neo chuỗi của nó.
                    Some(TenantStatus::Deleted | TenantStatus::Abandoned) => None,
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
        let Checked { entries: total, broken, stale, unfinished, .. } =
            match self.check(false).await {
                Ok(checked) => checked,
                Err(error) => {
                    return Finding::failed(format!("cannot verify the audit log: {error}"));
                }
            };
        if let Some(broken) = broken {
            return Finding::failed(format!(
                "The audit log was tampered with: {broken} does not match the hash chain."
            ))
            .with_hint(
                "Restore the audit_entry table from a backup taken before that entry, and \
                 find out who had write access to the database.",
            );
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
        let Checked { entries: total, checkpoints: anchored, broken, stale: late, .. } =
            self.probe.check(true).await?;
        if let Some(broken) = broken {
            return Err(Error::internal(format!(
                "the audit log does not match its checkpoints: {broken}"
            )));
        }
        let all = self.probe.tenants.sweep_all_tenants(&VERIFY_CHAINS)?;
        // tenant-scope: liệt kê khách có chuỗi, để đối chiếu với nơi lưu checkpoint.
        let heads: Vec<(TenantKey,)> =
            all.read().find::<ChainHead>().select((ChainHead::TENANT_ID,)).all().await?;
        let chained: std::collections::HashSet<Uuid> =
            heads.into_iter().map(|(tenant,)| tenant.as_uuid()).collect();
        // Khách có checkpoint ở nơi lưu mà không còn chuỗi: chỉ hợp lệ khi khách đã bị xoá hẳn (bia mộ trong sổ) hay
        // chờ xoá hẳn (bản 0.9 đã gộp nó đi).
        let mut gone = Vec::new();
        for id in anchor.tenants().await? {
            if chained.contains(&id.as_uuid()) {
                continue;
            }
            let erased = match self.probe.registered(id).await.map(|tenant| tenant.status()) {
                Ok(TenantStatus::Deleted) => true,
                // Khách bỏ dở khác thì chuỗi phải còn cho tới khi xoá hẳn xong.
                Ok(TenantStatus::Abandoned) => {
                    self.probe.tenants.data_shared_until(id).await?.is_some()
                }
                _ => false,
            };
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

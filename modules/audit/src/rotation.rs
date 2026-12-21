//! Task `audit.rotate_chain_key`: người vận hành xoay khoá chuỗi audit của mọi khách (lúc không máy chủ nào ghi) và ký
//! lại bằng khoá mới các bằng chứng ở `audit_forgotten` — tài khoản đã xoá và bỏ dữ liệu riêng dòng (`crate::forgotten`).
//! Đây là đường duy nhất ký lại bằng chứng.
//!
//! Trước khi xoay hay ký lại gì: mọi chuỗi phải nguyên vẹn và khớp checkpoint mới nhất ngoài database (như doctor). Khách
//! có lượt xoay trước chưa xong (máy dừng giữa chừng) thì chỉ được làm tiếp khi người chạy nêu `resume=true`: trạng thái
//! đó cũng là thứ kẻ có khoá cũ bị lộ cộng quyền ghi database dựng được, nên không tự làm tiếp.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::security::{DataKeysOn, KeyKind};
use autoxide_kernel::unstable::task::{TaskArgs, TaskArgument, TaskRun, refused};
use autoxide_kernel::unstable::tenancy::TenantStatus;

use crate::chain::{self, ChainProbe, HEAD, HeadState};
use crate::cross_tenant::ROTATE_CHAIN_KEYS;
use crate::entity::ChainHead;

/// Tên task (kernel thêm tiền tố `audit.`).
pub(crate) const TASK: &str = "rotate_chain_key";

pub(crate) const DESCRIPTION: &str = "Rotate the audit chain key of every tenant, then sign again with the new key the \
     proofs kept for deleted accounts and add an `audit.chain_key_changed` entry. Stop every server first: an entry \
     written meanwhile with the old key breaks the chain. Run one at a time. Changes data.";

pub(crate) fn arguments() -> [TaskArgument; 3] {
    [
        TaskArgument::required(
            "confirm",
            "Must be `true`: the old keys stay only to check older entries, and no server may write meanwhile.",
        ),
        TaskArgument::optional(
            "resume",
            "`true`: only finish a rotation that stopped half way (nothing else is rotated) — only one you started \
             yourself. Default `false`.",
        ),
        TaskArgument::optional(
            "without_checkpoints",
            "`true`: allow `resume=true` when no checkpoint store is configured, so the chain cannot be compared \
             with checkpoints first. Default `false`.",
        ),
    ]
}

/// Task xoay khoá chuỗi; `probe` là bước kiểm chuỗi của doctor (cửa sang mọi khách, khoá, nơi lưu checkpoint).
pub(crate) struct RotateChainKeys {
    pub probe: ChainProbe,
}

/// Việc đã làm ở một khách.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Đã xoay khoá; số bằng chứng đã ký lại.
    Rotated(u64),
    /// Đã làm tiếp lượt xoay dở; số bằng chứng đã ký lại.
    Resumed(u64),
    /// Không làm gì (`resume=true` mà không có lượt dở).
    Nothing,
}

#[autoxide_kernel::async_trait]
impl TaskRun for RotateChainKeys {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        if !args.flag("confirm", false)? {
            return Err(refused(
                "rotating the audit chain keys needs `confirm=true`, with no server writing to the audit log",
            ));
        }
        let resume = args.flag("resume", false)?;
        // Lượt dở cũng là thứ kẻ có khoá cũ bị lộ cộng quyền ghi database dựng được (cắt chuỗi về mốc nghỉ): chỉ checkpoint
        // ngoài database bắt được điều đó, nên không có nơi lưu checkpoint thì người chạy phải nói rõ.
        if resume
            && self.probe.anchors.get().is_none()
            && !args.flag("without_checkpoints", false)?
        {
            return Err(refused(
                "no checkpoint store is configured, so a chain cut back to an old key cannot be detected before \
                 resuming; resume only a rotation you started yourself, adding `without_checkpoints=true`",
            ));
        }
        for sweep in self.probe.databases().await? {
            if let Some(broken) = self.probe.check(&sweep, false).await?.broken {
                return Err(refused(&format!(
                    "the audit log on placement `{}` does not match its hash chain or checkpoints ({broken}); \
                     nothing is rotated — run `{program} doctor`",
                    sweep.name(),
                    program = autoxide_kernel::program::name()
                )));
            }
        }
        let (mut rotated, mut resumed, mut resigned, mut failed) = (0, Vec::new(), 0, Vec::new());
        for tenant in self.probe.tenants.every_tenant(&ROTATE_CHAIN_KEYS).await? {
            if !matches!(
                tenant.status(),
                TenantStatus::Active | TenantStatus::Suspended | TenantStatus::Maintenance
            ) {
                continue;
            }
            // Một khách lỗi không chặn khách khác: báo ở cuối (chạy lại thì khách đã xong chỉ xoay thêm lần nữa).
            let outcome = match rotate(&tenant, &self.probe.keys.for_tenant(&tenant), resume).await
            {
                Ok(outcome) => outcome,
                Err(error) => {
                    tracing::error!(tenant = tenant.slug(), %error, "audit chain key rotation failed");
                    failed.push(format!("{}: {error}", tenant.slug()));
                    continue;
                }
            };
            match outcome {
                Outcome::Rotated(count) => {
                    rotated += 1;
                    resigned += count;
                }
                Outcome::Resumed(count) => {
                    resumed.push(tenant.slug().to_owned());
                    resigned += count;
                }
                Outcome::Nothing => {}
            }
        }
        tracing::info!(rotated, resumed = resumed.len(), resigned, "audit chain keys rotated");
        let finished = if resumed.is_empty() {
            String::new()
        } else {
            format!("; finished an interrupted rotation for: {}", resumed.join(", "))
        };
        let report = format!(
            "{rotated} tenant(s): audit chain key rotated; {resigned} proof(s) of deleted accounts signed again \
             with the new key{finished}."
        );
        if !failed.is_empty() {
            return Err(Error::internal(format!("{report} Failed for: {}", failed.join("; "))));
        }
        Ok(report)
    }
}

/// Xoay khoá chuỗi của khách `tenant` (`resume`: chỉ làm tiếp lượt dở) rồi bàn giao.
pub(crate) async fn rotate(
    tenant: &TenantContext,
    keys: &DataKeysOn,
    resume: bool,
) -> Result<Outcome, Error> {
    let id = TenantKey::new(tenant.id());
    let known = chain::keys_of(keys).await?;
    let head = tenant
        .db()
        .read_latest()
        .find::<ChainHead>()
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .one()
        .await?
        .ok_or_else(|| {
            Error::internal(format!(
                "audit_chain has no head row; run `{program} migrate up`",
                program = autoxide_kernel::program::name()
            ))
        })?;
    if crate::forgotten::waiting(&head, id, &known) {
        if !resume {
            return Err(refused(&format!(
                "tenant `{}` has an audit chain key rotation that is not finished; if you started it, run again \
                 with `resume=true` (if nobody did, the chain head may have been changed: run `{program} doctor`)",
                tenant.slug(),
                program = autoxide_kernel::program::name()
            )));
        }
        let count = crate::forgotten::hand_over(tenant, keys, crate::forgotten::BATCH).await?;
        return Ok(Outcome::Resumed(count));
    }
    if resume {
        return Ok(Outcome::Nothing);
    }
    let state = chain::head_state(&head, id, &known);
    if !matches!(state, HeadState::Signed(_)) {
        return Err(chain::head_refused(state));
    }
    // Mốc nghỉ = số thứ tự đầu chuỗi lúc xoay: khoá cũ không ký được gì sau đó (không máy chủ nào được ghi lúc này).
    keys.rotate(chain::KEY_PURPOSE, KeyKind::Chain, Some(head.sequence)).await?;
    let count = crate::forgotten::hand_over(tenant, keys, crate::forgotten::BATCH).await?;
    Ok(Outcome::Rotated(count))
}

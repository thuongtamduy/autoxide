//! Bảng tương thích nhúng trong binary: `autoxide upgrade` nâng được
//! từ bản nào, và bước tay nào người vận hành phải làm (và xác nhận bằng `--confirm <id>`) khi nâng qua một bản.
//!
//! Thêm bước tay: một dòng vào [`MANUAL_STEPS`] cùng PR làm thay đổi cần nó, và mục "cần làm khi nâng cấp" trong
//! changelog. Nâng [`OLDEST_UPGRADE_FROM`] khi CI không còn kiểm đường nâng từ bản đó (ma trận nâng cấp).

use std::cmp::Ordering;

use crate::releases::{Installed, compare};

/// Bản cũ nhất `upgrade` nâng thẳng lên được; cũ hơn thì nâng qua bản này trước. Bản 0.10 kiểm những gì chỉ bản 0.9 xử lý
/// được (phần kiểm nằm ở `kernel/m0014_tenant_limits` và `auth/m0019_flat_tenants`) trên đúng các bảng của 0.9.
pub(crate) const OLDEST_UPGRADE_FROM: &str = "0.9.0";

/// Một việc người vận hành phải tự làm khi nâng qua bản `since`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ManualStep {
    /// Tên ngắn, ổn định, truyền cho `--confirm`.
    pub(crate) id: &'static str,
    /// Bản đầu tiên cần bước này: áp khi nâng từ bản cũ hơn `since` lên `since` hay mới hơn.
    pub(crate) since: &'static str,
    /// Làm gì, một câu tiếng Anh (in cho người vận hành).
    pub(crate) summary: &'static str,
}

/// Bước tay của mọi bản. Chưa bản nào cần.
pub(crate) const MANUAL_STEPS: &[ManualStep] = &[];

/// Kiểm nâng từ `from` lên `current` được không. `confirmed`: các id đã truyền qua `--confirm`.
pub(crate) fn check(
    from: &Installed,
    current: &str,
    steps: &[ManualStep],
    confirmed: &[String],
) -> Result<(), String> {
    let (newest, complete) = match from {
        Installed::Fresh => return Ok(()),
        Installed::Unknown => {
            return Err(format!(
                "the database holds no migration of a release this binary ({current}) knows, so it is from a \
                 release older than {OLDEST_UPGRADE_FROM}, the oldest this binary upgrades from: upgrade to \
                 {OLDEST_UPGRADE_FROM} first (`{program} migrate up` with that release), then run this again",
                program = autoxide_kernel::program::name()
            ));
        }
        Installed::At { newest, complete } => (newest.as_str(), complete.as_deref()),
    };
    if compare(newest, OLDEST_UPGRADE_FROM) == Ordering::Less {
        return Err(format!(
            "the database is at {newest}, older than {OLDEST_UPGRADE_FROM}, the oldest release this binary \
             ({current}) upgrades from: upgrade to {OLDEST_UPGRADE_FROM} first (a new installation that was \
             interrupted looks the same: finish it with `{program} migrate up`)",
            program = autoxide_kernel::program::name()
        ));
    }
    // Bước tay tính từ bản mà database có ĐỦ migration (hỏi thừa còn hơn bỏ sót); thiếu cả bản cũ nhất: hỏi mọi bước.
    let from = complete.unwrap_or("0.0.0");
    let missing: Vec<&ManualStep> = steps
        .iter()
        .filter(|step| {
            compare(step.since, from) == Ordering::Greater
                && compare(step.since, current) != Ordering::Greater
                && !confirmed.iter().any(|id| id == step.id)
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut text = format!(
        "upgrading from {from} to {current} needs {} manual step(s); do each one, then run again with \
         `--confirm <id>` for each:",
        missing.len()
    );
    for step in missing {
        text.push_str(&format!("\n  {} (since {}): {}", step.id, step.since, step.summary));
    }
    Err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: &[ManualStep] = &[
        ManualStep { id: "old-step", since: "0.15.0", summary: "Done long ago." },
        ManualStep { id: "move-files", since: "0.20.0", summary: "Move the files." },
    ];

    fn release(version: &str) -> Installed {
        Installed::At { newest: version.to_owned(), complete: Some(version.to_owned()) }
    }

    #[test]
    fn bang_nhung_hop_le() {
        assert!(compare(OLDEST_UPGRADE_FROM, env!("CARGO_PKG_VERSION")) != Ordering::Greater);
        for step in MANUAL_STEPS {
            assert!(!step.id.is_empty() && !step.summary.is_empty());
        }
    }

    #[test]
    fn tu_choi_ban_qua_cu() {
        // Bản thử trước bản cũ nhất (SemVer: `-rc` đứng trước bản chính) là quá cũ.
        let older = format!("{OLDEST_UPGRADE_FROM}-rc.1");
        let error = check(&release(&older), "0.20.0", &[], &[]).unwrap_err();
        assert!(error.contains(&format!("upgrade to {OLDEST_UPGRADE_FROM} first")), "{error}");
        assert!(check(&Installed::Unknown, "0.20.0", &[], &[]).is_err());
        // Module bật lại sau vài bản: cận dưới cũ, nhưng không từ chối; bước tay tính từ cận dưới.
        let partly =
            Installed::At { newest: "0.19.0".to_owned(), complete: Some("0.14.0".to_owned()) };
        let error = check(&partly, "0.20.0", STEPS, &["move-files".to_owned()]).unwrap_err();
        assert!(error.contains("old-step"), "{error}");
        assert!(check(&Installed::Fresh, "0.20.0", STEPS, &[]).is_ok());
    }

    #[test]
    fn buoc_tay_phai_xac_nhan() {
        let error = check(&release("0.19.0"), "0.20.0", STEPS, &[]).unwrap_err();
        assert!(error.contains("move-files (since 0.20.0): Move the files."), "{error}");
        assert!(!error.contains("old-step"), "{error}");
        assert!(check(&release("0.19.0"), "0.20.0", STEPS, &["move-files".to_owned()]).is_ok());
        // Đã ở bản có bước đó: không hỏi lại.
        assert!(check(&release("0.20.0"), "0.20.0", STEPS, &[]).is_ok());
        // Nâng chưa tới bản có bước đó.
        assert!(check(&release("0.18.0"), "0.19.0", STEPS, &[]).is_ok());
    }
}

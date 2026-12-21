//! Báo cáo của `autoxide upgrade`: kết quả, từng database, đường quay về, và bản chữ in ra. Tách khỏi `upgrade.rs` (các
//! bước của lệnh) theo trách nhiệm.

use std::process::ExitCode;

use serde::Serialize;

use super::EXIT_PARTIAL;
use crate::commands::EXIT_FAILURE;

/// Kết quả của lệnh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// Không có migration nào chờ.
    UpToDate,
    /// `--dry-run`: chỉ lập kế hoạch.
    Planned,
    /// Mọi database đã nâng.
    Done,
    /// Database chính đã nâng, vài placement hỏng (chạy lại sau khi sửa).
    Partial,
    /// Database chính không nâng được.
    Failed,
    /// Từ chối trước khi đổi gì (bản quá cũ, bước tay chưa xác nhận, database mới hơn, sao lưu hỏng).
    Refused,
}

/// Báo cáo; dạng JSON là hợp đồng với script và agent.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Report {
    pub(crate) outcome: Outcome,
    /// Bản đang cài, đoán từ migration đã áp dụng; `null` khi cài mới hay cũ hơn bảng phát hành.
    pub(crate) from: Option<String>,
    pub(crate) to: &'static str,
    /// Lý do từ chối hay hỏng.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<String>,
    /// Thư mục bản sao lưu (tuyệt đối), khi đã sao lưu.
    pub(crate) backup: Option<String>,
    /// `--backup recent`: bản sao lưu định kỳ dùng làm đường lui, từng database (đã ghim `PIN_DAYS` ngày).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) recent_backups: Vec<RecentBackup>,
    /// Lần chạy trước tới cùng bản chưa xong (vài placement hỏng): chỗ nó đã sao lưu — đường lui của lần nâng này.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) earlier_backup: Option<String>,
    /// Lần chạy này làm tiếp một lần nâng dở: bản sao lưu của lần này (nếu có) có database chính đã ở bản mới, không
    /// phải đường lui.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) continues_earlier: bool,
    /// Số placement migrate cùng lúc (sau khi áp giới hạn của SQLite).
    pub(crate) parallel: usize,
    /// `main` trước, rồi từng placement theo tên.
    pub(crate) databases: Vec<DatabaseReport>,
    /// Bước kiểm của `doctor` hỏng sau khi nâng.
    pub(crate) doctor_failed: Vec<Check>,
    /// Cách quay về bản trước, từng bước.
    pub(crate) rollback: Vec<String>,
    /// `--keep`: các bản sao lưu cũ đã xoá.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) pruned_backups: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DatabaseReport {
    pub(crate) name: String,
    /// Migration chờ trước khi nâng.
    pub(crate) pending: usize,
    /// Migration đã áp dụng ở lượt này.
    pub(crate) applied: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Bản sao lưu định kỳ mới nhất của một database (`--backup recent`).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RecentBackup {
    pub(crate) id: String,
    pub(crate) database: String,
    /// Thư mục trong kho file (`kernel/backups/<database>/<id>/`).
    pub(crate) storage_prefix: String,
    /// Lúc xong (UTC, RFC 3339).
    pub(crate) finished_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Check {
    pub(crate) name: String,
    pub(crate) message: String,
}

impl Report {
    pub(super) fn new(outcome: Outcome, from: Option<String>) -> Self {
        Report {
            outcome,
            from,
            to: env!("CARGO_PKG_VERSION"),
            message: None,
            backup: None,
            recent_backups: Vec::new(),
            earlier_backup: None,
            continues_earlier: false,
            parallel: 1,
            databases: Vec::new(),
            doctor_failed: Vec::new(),
            rollback: Vec::new(),
            pruned_backups: Vec::new(),
        }
    }

    pub(super) fn refused(from: Option<String>, message: String) -> Self {
        Report { message: Some(message), ..Report::new(Outcome::Refused, from) }
    }

    pub(super) fn exit_code(&self) -> ExitCode {
        match self.outcome {
            Outcome::UpToDate | Outcome::Planned | Outcome::Done => ExitCode::SUCCESS,
            Outcome::Partial => ExitCode::from(EXIT_PARTIAL),
            Outcome::Failed | Outcome::Refused => ExitCode::from(EXIT_FAILURE),
        }
    }
}

/// Cách quay về: `rollback --to` (giữ dữ liệu ghi sau khi nâng) hay khôi phục bản sao lưu; không có bản sao lưu
/// (`--no-backup`) thì nhắc đường lui riêng của người vận hành.
pub(super) fn rollback_plan(report: &Report) -> Vec<String> {
    let from = report.from.as_deref();
    let backup = report.backup.as_deref();
    let mut steps = Vec::new();
    // Cài mới (không có bản trước): không có gì để quay về.
    if from.is_none() && backup.is_none() {
        return steps;
    }
    if let Some(from) = from {
        steps.push(format!(
            "Stop every server, then with THIS binary run `{program} rollback --to {from} --dry-run`, then \
             `{program} rollback --to {from} --yes`, and start the servers of {from}.", program = autoxide_kernel::program::name()
        ));
    }
    // Chạy lại: bản sao lưu của lần chạy đầu (trước khi nâng) là đường lui; bản của lần này có database chính đã ở bản mới.
    if report.continues_earlier && report.earlier_backup.is_none() {
        steps.push(
            "No backup from before this upgrade is on record (its first run took none, or the record of that run \
             cannot be read); a backup this run took holds the main database already upgraded, so the earlier \
             release cannot restore it: go back with `rollback --to` above, or your own backup from before the \
             upgrade."
                .to_owned(),
        );
        return steps;
    }
    match (report.earlier_backup.as_deref(), backup) {
        (Some(earlier), _) => steps.push(format!(
            "Or restore the backup the first run of this upgrade took before it migrated anything ({earlier}) \
             into new, empty databases with the binary of the earlier release (`{program} restore`, \
             docs/OPERATIONS.md, \"Restoring, step by step\").", program = autoxide_kernel::program::name()
        )),
        (None, Some(backup)) => steps.push(format!(
            "Or restore the backup into new, empty databases with the binary of the earlier release: \
             `{program} restore {backup}` (and `--placement <name>` for each tenant database).", program = autoxide_kernel::program::name()
        )),
        (None, None) if !report.recent_backups.is_empty() => steps.push(format!(
            "Or restore the scheduled backups listed in `recent_backups` (taken before the upgrade, kept for 30 \
             days whatever AUTOXIDE_BACKUP_KEEP says) into new, empty databases with the binary of the earlier \
             release: copy each `storage_prefix` folder out of the file storage, then `{program} restore <directory>` (and `--placement <name>` for each tenant \
             database); see docs/OPERATIONS.md, \"Restoring, step by step\".", program = autoxide_kernel::program::name(),
        )),
        (None, None) => steps.push(
            "No backup was taken by this command: if `rollback --to` refuses (a migration that cannot be \
             reverted), go back with your own backup or point-in-time recovery of every database, taken before \
             the upgrade."
                .to_owned(),
        ),
    }
    steps
}

pub(super) fn render(report: &Report) -> String {
    let mut out = String::new();
    let from = report.from.as_deref().unwrap_or("a new install");
    match report.outcome {
        Outcome::Refused => {
            out.push_str(&format!(
                "Upgrade refused, nothing was changed: {}\n",
                report.message.as_deref().unwrap_or("")
            ));
            return out;
        }
        Outcome::UpToDate => {
            out.push_str(&format!("Already up to date ({}): nothing to migrate.\n", report.to));
            return out;
        }
        _ => {}
    }
    out.push_str(&format!("Upgrade from {from} to {}\n", report.to));
    if let Some(backup) = &report.backup {
        out.push_str(&format!("Backup: {backup}\n"));
    }
    for entry in &report.databases {
        let done = match report.outcome {
            Outcome::Planned => format!("{} migration(s) to apply", entry.pending),
            _ => format!("{} migration(s) applied", entry.applied),
        };
        match &entry.error {
            Some(error) => out.push_str(&format!("  {}: FAILED: {error}\n", entry.name)),
            None => out.push_str(&format!("  {}: {done}\n", entry.name)),
        }
    }
    match report.outcome {
        Outcome::Planned => {
            if let Some(message) = &report.message {
                out.push_str(&format!("Warning: {message}\n"));
            }
            out.push_str("Dry run: nothing was changed.\n");
        }
        Outcome::Done => {
            out.push_str("Done.\n");
            // Cảnh báo (vd không ghim được bản sao lưu định kỳ) — không đổi kết quả.
            if let Some(message) = &report.message {
                out.push_str(&format!("Warning: {message}\n"));
            }
        }
        Outcome::Partial => {
            if let Some(message) = &report.message {
                out.push_str(&format!("{message}\n"));
            }
            out.push_str(&format!(
                "The main database is upgraded; the tenant databases not migrated are left behind (their \
                 tenants get 503 tenant_maintenance). Fix the cause and run `{program} upgrade` again: what is \
                 applied is skipped.\n", program = autoxide_kernel::program::name(),
            ));
        }
        Outcome::Failed => out.push_str(&format!(
            "The main database could not be upgraded: {}\nFix the cause and run `{program} upgrade` again.\n",
            report.message.as_deref().unwrap_or(""), program = autoxide_kernel::program::name()
        )),
        Outcome::UpToDate | Outcome::Refused => {}
    }
    for path in &report.pruned_backups {
        out.push_str(&format!("Removed old backup: {path}\n"));
    }
    if !report.doctor_failed.is_empty() {
        out.push_str(&format!(
            "Checks of `{program} doctor` that fail after the upgrade:\n",
            program = autoxide_kernel::program::name()
        ));
        for check in &report.doctor_failed {
            out.push_str(&format!("  {}: {}\n", check.name, check.message));
        }
    }
    if !report.rollback.is_empty() {
        out.push_str("To go back:\n");
        for step in &report.rollback {
            out.push_str(&format!("  - {step}\n"));
        }
    }
    out
}

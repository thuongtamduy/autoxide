// Cấu hình của backup theo lịch: các biến `AUTOXIDE_BACKUP_*` và lịch của job. Tách khỏi `scheduled.rs` theo trách
// nhiệm (file đó gần 800 dòng); `scheduled.rs` mở lại mọi thứ ở đây (`pub use`).

use std::time::Duration;

use crate::config::{ConfigReader, Invalid, Setting, parse_bool, parse_in_range};
use crate::job::Schedule;
use crate::transfer::Pace;

use super::BACKUP_JOB;

pub const INTERVAL_HOURS: Setting = Setting::new(
    "AUTOXIDE_BACKUP_INTERVAL_HOURS",
    "Back up every database automatically every this many hours (1 to 720) into the file storage \
     (module `files`, a directory or S3) under `kernel/backups/`; `0` turns scheduled backups \
     off. The `doctor` command warns when the newest backup is older than twice this.",
)
.stable()
.with_default("24");

pub const KEEP: Setting = Setting::new(
    "AUTOXIDE_BACKUP_KEEP",
    "Scheduled backups kept per database (1 to 365); older ones are deleted. Data erased on \
     request stays in a backup until that backup is deleted.",
)
.stable()
.with_default("7");

pub const INCLUDE_FILES: Setting = Setting::new(
    "AUTOXIDE_BACKUP_INCLUDE_FILES",
    "Also copy the stored files (uploads) into each scheduled backup (`true` or `false`). Off by \
     default: the backup goes to that same storage, so copying the files there doubles the space \
     without protecting them — copy the bucket or directory somewhere else instead.",
)
.stable()
.with_default("false");

pub const FIRST_DELAY_MINUTES: Setting = Setting::new(
    "AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES",
    "Minutes a process waits after it starts before it runs a scheduled backup (0 to 720), plus a \
     random extra of up to a quarter of it; never more than half of \
     AUTOXIDE_BACKUP_INTERVAL_HOURS. A backup job queued longer ago than that (processes keep \
     restarting, a restart cut a run short) runs right away. A fresh start (new installation, \
     upgrade) serves its first traffic before the backup reads the whole database. `0`: no wait.",
)
.with_default("10");

pub const SPEED_PERCENT: Setting = Setting::new(
    "AUTOXIDE_BACKUP_SPEED_PERCENT",
    "Share of the time a scheduled backup spends copying rows (10 to 100); it rests the rest \
     between batches, so the server keeps more CPU for requests while the backup runs, and the \
     backup takes about 100/this times as long (its time limit stretches the same way). Unset: 50 \
     on SQLite, 100 (no rest) on PostgreSQL, where the cost to requests is the backup's open \
     snapshot rather than CPU, and resting only keeps it open longer. The `backup` command always runs \
     at full speed.",
);

/// Scheduled backup configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BackupConfig {
    /// Hours between two runs; 0: disabled.
    pub interval_hours: u64,
    pub keep: u64,
    pub include_files: bool,
    /// Minutes a process waits after it starts before its first scheduled backup (before jitter and the cap).
    pub first_delay_minutes: u64,
    /// How fast a scheduled backup copies; `None`: chosen by the kind of database ([`BackupConfig::pace_for`]).
    pub pace: Option<Pace>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        BackupConfig {
            interval_hours: 24,
            keep: 7,
            include_files: false,
            first_delay_minutes: 10,
            pace: None,
        }
    }
}

impl BackupConfig {
    pub fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let interval = reader.get_with(&INTERVAL_HOURS, |raw| {
            let hours: u64 = raw.trim().parse().map_err(|_| "must be a whole number".to_owned())?;
            if hours == 0 { Ok(0) } else { parse_in_range(raw, 1u64, 720) }
        });
        let keep = reader.get_with(&KEEP, |raw| parse_in_range(raw, 1u64, 365));
        let include_files = reader.get_with(&INCLUDE_FILES, parse_bool);
        let first_delay =
            reader.get_with(&FIRST_DELAY_MINUTES, |raw| parse_in_range(raw, 0u64, 720));
        let speed = reader.optional_with(&SPEED_PERCENT, |raw| parse_in_range(raw, 10u8, 100));
        Ok(BackupConfig {
            interval_hours: interval?,
            keep: keep?,
            include_files: include_files?,
            first_delay_minutes: first_delay?,
            pace: speed?.map(Pace::percent),
        })
    }

    /// Schedule of the job, when enabled.
    pub fn schedule(&self) -> Option<Schedule> {
        (self.interval_hours > 0).then(|| {
            Schedule::new(BACKUP_JOB, BACKUP_JOB, Duration::from_secs(self.interval_hours * 3600))
                .on_control_only()
        })
    }

    /// The pace of a scheduled backup of a `backend` database: the configured one, else 50% on SQLite and full speed
    /// on PostgreSQL.
    pub fn pace_for(&self, backend: crate::config::DatabaseBackend) -> Pace {
        // Đo trên bộ `large` (BENCH_SCALE=10): SQLite mất thông lượng ghi vì CPU của lượt chép, nghỉ 50% đưa về gần như
        // không backup. Postgres mất vì snapshot mở (giữ `xmin`, dòng bị ghi liên tục không dọn được) — một snapshot
        // rảnh không đọc gì cũng gây cùng mức giảm — nên nghỉ chỉ kéo dài lúc bị giảm, chép liền là ít hại nhất.
        self.pace.unwrap_or(match backend {
            crate::config::DatabaseBackend::Sqlite => Pace::percent(50),
            crate::config::DatabaseBackend::Postgres => Pace::FULL,
        })
    }

    /// The slowest pace a scheduled backup may run at, for its time limit.
    pub(crate) fn slowest_pace(&self) -> Pace {
        self.pace.unwrap_or(Pace::percent(50))
    }

    /// How long a process waits after it starts before its first scheduled backup: `first_delay_minutes` plus
    /// `random` / `u16::MAX` of a quarter of it, never more than half the interval (so the first slot still gets
    /// its backup).
    pub(crate) fn first_wait(&self, random: u16) -> Duration {
        let base = self.first_delay_minutes.saturating_mul(60);
        let jitter = base / 4 * u64::from(random) / u64::from(u16::MAX);
        let cap = self.interval_hours.saturating_mul(3600) / 2;
        Duration::from_secs(base.saturating_add(jitter).min(cap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(interval_hours: u64, first_delay_minutes: u64) -> BackupConfig {
        BackupConfig { interval_hours, first_delay_minutes, ..BackupConfig::default() }
    }

    // Chờ = độ trễ + jitter tối đa một phần tư, không quá nửa chu kỳ; 0 thì không chờ.
    #[test]
    fn lan_dau_cho_do_tre_cong_jitter_khong_qua_nua_chu_ky() {
        assert_eq!(config(24, 10).first_wait(0), Duration::from_secs(600));
        assert_eq!(config(24, 10).first_wait(u16::MAX), Duration::from_secs(750));
        let middle = config(24, 10).first_wait(u16::MAX / 2);
        assert!(middle > Duration::from_secs(600) && middle < Duration::from_secs(750));
        assert_eq!(config(1, 720).first_wait(u16::MAX), Duration::from_secs(1800));
        assert_eq!(config(24, 0).first_wait(u16::MAX), Duration::ZERO);
    }

    // Không đặt: SQLite chép 50%, Postgres chép liền; đặt thì theo giá trị đặt ở cả hai.
    #[test]
    fn nhip_mac_dinh_theo_loai_database() {
        use crate::config::DatabaseBackend::{Postgres, Sqlite};
        let unset = BackupConfig::default();
        assert_eq!(unset.pace_for(Sqlite), Pace::percent(50));
        assert_eq!(unset.pace_for(Postgres), Pace::FULL);
        let set = BackupConfig { pace: Some(Pace::percent(20)), ..BackupConfig::default() };
        assert_eq!(set.pace_for(Sqlite), Pace::percent(20));
        assert_eq!(set.pace_for(Postgres), Pace::percent(20));
    }
}

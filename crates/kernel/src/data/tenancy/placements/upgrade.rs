// Phần placement của `autoxide upgrade` (bước 71 G3, D-20261130-upgrade-rest): lượt `kind = upgrade` kèm phiên bản và
// chỗ sao lưu, migrate nhiều placement một lúc. Placement trỏ cùng một database thật chạy tuần tự trong một "làn":
// data upgrade không chạy hai lần song song trên cùng dữ liệu (kiểm độc lập #687).

use super::{
    LOCK_WAIT, MigrationLock, MigrationReport, PlacementFailure, PlacementMigrations, Placements,
    placement, release,
};
use crate::config::DatabaseBackend;
use crate::error::Error;
use crate::tenancy::PlacementId;

/// The placement run of `autoxide upgrade` ([`Placements::upgrade_report`]): the releases it goes from and to,
/// where it backed up first, and how many placements it migrates at the same time.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpgradeRun {
    /// Release installed before the upgrade (`None`: not known, e.g. a new install).
    pub from: Option<String>,
    /// Release of this binary.
    pub to: String,
    /// Where the upgrade backed up before migrating, recorded with the run so a rerun can name it.
    pub backup: Option<String>,
    /// Placements migrated at the same time (at least one).
    pub parallel: usize,
}

impl UpgradeRun {
    /// An upgrade from `from` to `to`, one placement at a time.
    pub fn new(from: Option<String>, to: impl Into<String>) -> Self {
        UpgradeRun { from, to: to.into(), backup: None, parallel: 1 }
    }

    /// Migrates up to `parallel` placements at the same time (at least one).
    #[must_use]
    pub fn parallel(mut self, parallel: usize) -> Self {
        self.parallel = parallel.max(1);
        self
    }

    /// Records where the upgrade backed up before migrating.
    #[must_use]
    pub fn backup(mut self, backup: Option<String>) -> Self {
        self.backup = backup;
        self
    }
}

/// The newest upgrade run to a release that did not finish (some placement failed): a rerun continues it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EarlierUpgrade {
    /// Release it upgraded from.
    pub from: Option<String>,
    /// Where it backed up before migrating.
    pub backup: Option<String>,
}

// Loại lượt ghi ở `kernel_migration_runs` và số placement chạy cùng lúc.
#[derive(Clone, Copy)]
pub(super) struct RunShape<'a> {
    pub(super) kind: crate::tenancy::migration_runs::claim::RunKind<'a>,
    pub(super) parallel: usize,
}

// Lượt `placements` thường: từng placement một.
pub(super) const PLACEMENTS_RUN: RunShape<'static> =
    RunShape { kind: crate::tenancy::migration_runs::claim::RunKind::PLACEMENTS, parallel: 1 };

impl Placements {
    /// Like [`up_all_report`](Self::up_all_report) for `autoxide upgrade`: the placement part is recorded as a
    /// `kernel_migration_runs` row of kind `upgrade` with the releases and backup of `run`, and up to
    /// [`UpgradeRun::parallel`] placements are migrated at the same time (always one when the control database
    /// is SQLite: one writer; placements on the same database one after the other). A placement run queued by
    /// the API meanwhile is taken over by this run instead of refused.
    pub async fn upgrade_report(
        &self,
        held: &MigrationLock,
        run: &UpgradeRun,
    ) -> Result<MigrationReport, Error> {
        let kind = crate::tenancy::migration_runs::claim::RunKind {
            name: crate::tenancy::migration_runs::kind::UPGRADE,
            from: run.from.as_deref(),
            to: Some(run.to.as_str()),
            backup: run.backup.as_deref(),
        };
        let parallel = self.effective_parallel(run.parallel);
        self.migrate_all(held, RunShape { kind, parallel }).await
    }

    /// How many placements [`upgrade_report`](Self::upgrade_report) migrates at once for `wanted`: `wanted`
    /// (at least one), or one when the control database is SQLite.
    pub fn effective_parallel(&self, wanted: usize) -> usize {
        if self.registry.control().backend() == DatabaseBackend::Sqlite { 1 } else { wanted.max(1) }
    }

    /// The newest upgrade run to release `to`, when it did not finish (failed, or left running by a process that
    /// died; call it holding the main migration lock): `autoxide upgrade` run again continues it (its starting
    /// release and its backup). `None` when the newest one finished, or there is none.
    pub async fn unfinished_upgrade(&self, to: &str) -> Result<Option<EarlierUpgrade>, Error> {
        Ok(crate::tenancy::migration_runs::unfinished_upgrade(self.registry.control(), to)
            .await?
            .map(|(from, backup)| EarlierUpgrade { from, backup }))
    }

    pub(super) async fn migrate_all(
        &self,
        held: &MigrationLock,
        run: RunShape<'_>,
    ) -> Result<MigrationReport, Error> {
        // `held` chỉ để buộc chỗ gọi giữ khoá chính (kiểu dữ liệu làm bằng chứng), không dùng tới.
        let _ = held;
        let control = self.registry.control();
        let mut report = MigrationReport {
            done: vec![PlacementMigrations {
                name: super::MAIN_NAME.to_owned(),
                migrations: self.migrator.up(control).await.map_err(super::migration_error)?,
            }],
            failed: Vec::new(),
        };
        let mut lock = self.lock(LOCK_WAIT).await?;
        let outcome = self.run_placements(None, run, &mut report, &mut lock).await;
        release(lock).await;
        outcome?;
        Ok(report)
    }

    /// Migrates `rows`: up to `parallel` "lanes" at a time, a lane being the placements on one database (in name
    /// order). Every result of a group is recorded before an error of the control database is returned, so the
    /// run row lists what was applied.
    pub(super) async fn run_rows(
        &self,
        rows: Vec<placement::Model>,
        parallel: usize,
        report: &mut MigrationReport,
        lock: &mut MigrationLock,
    ) -> Result<(), Error> {
        let lanes = self.lanes(rows, parallel).await;
        for group in lanes.chunks(parallel.max(1)) {
            // Khoá Postgres mất ngầm khi kết nối đứt: kiểm trước mỗi nhóm.
            lock.verify().await.map_err(|error| Error::internal(error.to_string()))?;
            let results = futures_util::future::join_all(group.iter().map(|lane| async move {
                let mut done = Vec::new();
                for (index, row) in lane {
                    let name = row.name.clone();
                    let result = self.try_placement(row.clone()).await;
                    let stop = result.is_err();
                    done.push((*index, name, result));
                    // Database điều khiển hỏng: không đụng placement kế tiếp của làn.
                    if stop {
                        break;
                    }
                }
                done
            }))
            .await;
            let mut results: Vec<_> = results.into_iter().flatten().collect();
            results.sort_by_key(|(index, _, _)| *index);
            let mut failure = None;
            for (_, name, result) in results {
                match result {
                    Ok(Ok(section)) => report.done.push(section),
                    Ok(Err(error)) => report.failed.push(PlacementFailure { name, error }),
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Ok(())
    }

    // Chia placement thành làn: một làn một database đích (URL đã chuẩn hoá), giữ thứ tự tên. Chạy tuần tự (`parallel`
    // = 1) thì mỗi placement một làn, không cần mở URL.
    async fn lanes(
        &self,
        rows: Vec<placement::Model>,
        parallel: usize,
    ) -> Vec<Vec<(usize, placement::Model)>> {
        let mut lanes: Vec<(String, Vec<(usize, placement::Model)>)> = Vec::new();
        for (index, row) in rows.into_iter().enumerate() {
            let key = if parallel > 1 {
                self.registry
                    .placement_target(PlacementId::from_uuid(row.id))
                    .await
                    .unwrap_or_else(|| format!("placement:{}", row.id))
            } else {
                format!("placement:{}", row.id)
            };
            match lanes.iter_mut().find(|(known, _)| *known == key) {
                Some((_, lane)) => lane.push((index, row)),
                None => lanes.push((key, vec![(index, row)])),
            }
        }
        lanes.into_iter().map(|(_, lane)| lane).collect()
    }
}

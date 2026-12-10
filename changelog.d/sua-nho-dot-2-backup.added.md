- Scheduled backups that leave out tables holding rows but owned by no module now say so beyond the log: the
  ledger `kernel_backups` records them (`left_out`), `autoxide doctor` warns and names them,
  `GET /api/v1/kernel/ops/backlog` (and the MCP tool `kernel.ops_backlog`) lists them as `last_backup_left_out`, and
  the metric `backup_left_out_tables` with the alert `AutoxideBackupLeftOutTables` reports them.

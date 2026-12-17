- JSON logs written inside an exported OpenTelemetry span start with `trace_id` and `span_id`, so a log line joins its trace without `AUTOXIDE_OTEL_LOGS`.
- OTLP traces, metrics and logs carry `service.instance.id` (a new UUIDv7 per process), so several pods no longer overwrite each other's metric series.
- `/metrics` has `autoxide_build_info{version}`, `process_start_time_seconds` and, on Linux, `process_resident_memory_bytes`,
  `process_virtual_memory_bytes`, `process_cpu_seconds_total`, `process_open_fds` and `process_max_fds`.
- `autoxide upgrade --keep N` deletes all but the newest `N` `upgrade-…` backups in `backups/` after a successful upgrade; `compose.yml` uses `--keep 3`.
- `autoxide upgrade` warns when the database is empty (a new install) but `backups/` already holds backups of earlier upgrades, for example after a PostgreSQL major version change.
- `compose.yml` and `deploy/kubernetes/autoxide.yaml` turn the metrics port on; the Kubernetes sample adds a `PodDisruptionBudget`, a read-only root filesystem and a NetworkPolicy rule for Prometheus; `deploy/prometheus/scrape-config.example.yml` is a sample scrape configuration.
- `cargo autoxide new` downloads the `Cargo.lock` of its release tag (with `curl`) and runs `cargo update --workspace`, so a new repository starts from the library versions the release was tested with.

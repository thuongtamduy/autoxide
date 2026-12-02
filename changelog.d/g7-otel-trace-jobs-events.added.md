- OpenTelemetry: jobs and events carry the trace of the request that created them. The job run and the
  event delivery are child spans of that request, also in a worker process. Modules add the column with one
  migration, `telemetry::trace_context_migration(name, module, &[HelperTable::Events, HelperTable::Jobs])`
  (included in `migration::helper_tables`); a module without it keeps working, without the link. Rolling back
  past this release drops the stored `traceparent` values, so `autoxide rollback` asks for
  `--accept-data-loss` once traces were exported; the values are only diagnostic.

- **Breaking**, Rust contract: `autoxide_files::api::Attachments::detach_record`. Keep `RecordFiles::new(context)` (in
  `start`) in the service and replace `attachments.detach_record(&tenant, &principal, &record)` with
  `files.withdraw(&tenant, Actor::from(&principal), &record, Which::All)`. It works on the module's own records only, also
  stops files no other record holds from being public, and answers `Stopped` instead of the number of links.

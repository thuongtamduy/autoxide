- Module contract: a module can use another module's trait "if present" — `Manifest::optional::<dyn Trait>()` with
  `StartContext::optional`, and `Manifest::provides::<dyn Trait>()` on the provider, which then starts first whatever
  the registration order.
- Module `files`: virus scanners plug in as modules through `autoxide_files::api::Scanner` (e.g. a ClamAV or cloud
  scanner connector in its own repository). Without one, the built-in clamd connector
  (`AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`) works as before; setting both is a startup error.

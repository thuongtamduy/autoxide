- Rust contract: `autoxide_files::api` (`Files`, `Attachments`, `RecordKey`, `FileInfo`, `OpenedFile`, `Scanner`,
  `ScanVerdict`, `ScanError`) and `autoxide_files::module` are now stable under SemVer, the one module crate whose
  Rust `api` is a contract. `ByteStream` moved from `autoxide_kernel::unstable::storage` to the stable
  `autoxide_kernel::stream`; update imports.

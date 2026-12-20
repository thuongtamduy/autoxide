- Kernel: in an offline-sync page, the records whose share to the caller ended come first and keep the cursor sent, so
  a device that saves the cursor after each item and stops mid-page still drops them. The `notes_changes` table gets
  an index by record (migration `m0002_changes_record_index`; modules with offline sync add it with
  `sync::create_record_index`).

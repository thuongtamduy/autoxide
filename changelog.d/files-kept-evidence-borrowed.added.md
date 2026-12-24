- Module `files`: a module can make a file on its record impossible to delete (`RecordFiles::keep`, `unkeep`). Meanwhile
  `DELETE /files/{id}`, `DELETE /files/trash/{id}` and their MCP tools answer `409 files.file_kept`, which names the kind of
  the record, to the uploader and `files.manage` too.
- Module `files`: a module can hold a copy of a file as evidence until a date or until it releases it
  (`RecordFiles::hold_evidence`, `evidence`, `open_evidence`, `release_evidence`). The file itself can be deleted as usual;
  only the module reads the copy.
- Module `files`: `Attachments::attach` takes a file that is public now even from a caller who may not view it. The record
  borrows it: the uploader still controls the file, the picture stays public while a record shows it, and it survives the
  deletion of the uploader's account.
- Kernel (`unstable`): `TablePolicy::HeldBy` takes `lent`, a column that marks rows which only borrow what they use, so that
  a split copies it instead of moving it.

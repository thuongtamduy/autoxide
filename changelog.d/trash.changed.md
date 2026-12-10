- `DELETE /api/v1/files/{id}` and the tool `files.delete_file` now move the file to the trash instead of deleting it:
  its content stays in storage, and keeps counting against the storage quota, until it is purged by hand or after
  `AUTOXIDE_TRASH_RETENTION_DAYS`. The event `files.file_deleted` now means "moved to the trash". The same holds for
  notes (`notes.note_deleted`): a trashed note keeps counting against the note quota until it is purged.

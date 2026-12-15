- Module `files`: a file can be attached to a record of another module (`autoxide_files::api::Attachments`, record
  key `<module>.<kind>:<id>`). The owning module checks access to its record, then lists and opens the record's files;
  attaching also needs the right to see the file. `GET /api/v1/files` and the MCP tool `list_files` take
  `attached_to` to list, among the files you may see, those attached to one record. A record's removal (its
  `Removed` lifecycle event, or `detach_record`) detaches its files. Events `files.file_attached`, `files.file_detached`.
- Module `files`: permanent public share links (`permanent: true`, no `expires_at`), for profile pictures and product
  images, need the new permission `files.share_permanent` as well as `files.share`; they work until revoked. Without
  `max_downloads`, their downloads are not counted (no write or audit event per view).

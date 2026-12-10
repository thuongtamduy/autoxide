- Module `files`: `GET /api/v1/files/{id}/content` takes `Range` (one range: `206` with `Content-Range`, `416` outside
  the file, `If-Range`) and `?variant=<size>` for a thumbnail.
- Module `files`: `GET /api/v1/files/{id}/download-url` gives a short-lived address to download a file without signing
  in — a presigned `GetObject` on S3 / R2 (the bytes skip the server), `GET /api/v1/files/{id}/download?token=…` on
  disk (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, 300 by default). MCP tool `files.get_download_url`.
- Module `files`: public share links. With the new permission `files.share`, a file you may see can be shared with a
  link that needs no sign-in (`POST /api/v1/files/{id}/share-links`): it ends (`expires_at`, at most
  `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS`, 30 by default), may allow only `max_downloads`, can be listed and revoked, and
  dies when the file is moved to the trash or quarantined. Only a hash of the token is kept. Events
  `files.share_link_created`, `files.share_link_revoked`, `files.share_link_downloaded` (audit). MCP tools
  `files.create_share_link`, `files.list_share_links`, `files.revoke_share_link`.
- Module `files`: thumbnails of uploaded images (JPEG, PNG, WebP, still GIF) in the sizes of
  `AUTOXIDE_FILES_THUMBNAIL_SIZES` (`256,1024` by default, `off` to turn off), made in the background, bounded by
  `AUTOXIDE_FILES_THUMBNAIL_MAX_PIXELS`; listed at `GET /api/v1/files/{id}/variants` (MCP `files.list_file_variants`).
  They count against the storage quota and go away with the file.
- Kernel: `Storage::presign_download` (a direct download link from the storage; `None` by default).

- Module `files`: a file can be made public (`PUT /api/v1/files/{id}/public`, MCP tool `publish_file`; needs
  `files.share` and `files.share_permanent`) and stop being public (`DELETE /api/v1/files/{id}/public`, tool
  `unpublish_file`). Anyone downloads a public file without signing in at a stable address derived from the tenant and
  the file id (`GET /api/v1/files/public/{token}`, with `?variant=` for thumbnails), cacheable (`Cache-Control: public`,
  `ETag`); raster images are sent `inline`, every other type as `attachment`. A file that is not public, in the trash
  or not cleared by the virus scan answers `404`. Other modules get the addresses of a batch of files with
  `Files::public_urls`, which needs no permission on them; files show `published_at`. Events `files.file_published` and
  `files.file_unpublished`.

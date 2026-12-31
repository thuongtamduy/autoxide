- Module `files`, for picture libraries. A file now tells its `width` and `height` (JPEG, PNG, GIF, WebP, BMP, TIFF, HEIC, AVIF; as
  shown, after rotation) as soon as its upload completes, whether thumbnails are on or not; an hourly job reads those of images
  stored before. `alt_text`: `PATCH /api/v1/files/{id}`, tool `files.update_file`.
- Module `files`: labels. `PATCH /api/v1/files/{id}/labels` adds and removes some (at most 20 per file), `GET /api/v1/files?label=…`
  finds their files, `GET /api/v1/files/labels` lists the labels in use. Tools `files.change_file_labels`, `files.list_labels`.
- Module `files`: `GET /api/v1/files/{id}/usages` (tool `files.list_file_usages`) lists the records a file is attached to; a record
  the caller may not see is counted without saying which it is.
- Module `files`: `POST /api/v1/files/trash` and `POST /api/v1/files/trash/restore` (tools `files.delete_files`,
  `files.restore_files`) move up to 100 files to the trash or back, with one result per file.

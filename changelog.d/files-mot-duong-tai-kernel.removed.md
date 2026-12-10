- Kernel (unstable): the direct-upload helpers `unstable::upload` (`DirectUploads`, `create_uploads_table`,
  `UploadLink`, `inspect`) and `response::Saved` are gone; `Storage` gains presigned multipart uploads
  (`create_multipart_upload`, `presign_upload_part`, `list_upload_parts`, `complete_multipart_upload`,
  `abort_multipart_upload`) and `UploadConstraints::sha256` is optional.

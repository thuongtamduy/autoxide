- Module `files`: multipart uploads to S3-compatible stores that write XML character references (MinIO writes the
  ETag quotes as `&#34;`) now complete; `ListParts` answers and S3 error messages decode named, decimal and
  hexadecimal entities.

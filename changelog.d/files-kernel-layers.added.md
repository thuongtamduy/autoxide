- Kernel, for module authors: `http::Upload` reads a request body as a stream and `http::StreamedDownload` sends a
  file back as a stream (with `Content-Disposition`, `ETag`, `Cache-Control`, or 304); `http::Headers` can be taken as
  a handler input; `version::none_match` checks `If-None-Match` on it; `response::Saved<T>` answers 201 when a call
  created something and 200 when it was already there. The test kit gains `TestRequest::chunks` (a body sent in
  pieces, without `Content-Length`). Module `files` now uses only the kernel's layers; its API is unchanged.

- Downloads: `StreamedDownload::range` answers `416 Range Not Satisfiable` (code `range_not_satisfiable`,
  `Content-Range: bytes */<size>`) when the range is not `start < end <= size`, instead of a `206` with a wrong
  `Content-Range`. `GET /api/v1/files/{id}/content` answered with `304` now sends the file's `ETag` and
  `Cache-Control` again, as RFC 9110 asks.
- A module that declares a webhook of the same name both in `Module::routes` and with `Routes::webhook` no longer
  starts (one description silently replaced the other in the OpenAPI document); the error names the webhook.

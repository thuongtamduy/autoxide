- `POST /api/v1/content/entries/{id}/publish`: the optional body is now read like every other JSON body. An empty
  body still means the defaults; a malformed body answers `400 invalid_json` (was `422 validation_failed` on field
  `body`), an unknown field `422 invalid_body`, and a non-empty body needs `Content-Type: application/json`
  (`415 unsupported_media_type`).

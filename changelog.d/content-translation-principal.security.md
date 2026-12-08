- `content`: an AI translation request now keeps the requester's permission snapshot (new column
  `content_translation_requests.principal`), and the translation job writes with the requester's current permissions
  bounded by it — like AI page turns and campaign drafts — instead of acting with every permission. The unit and
  record fences of the API key used are applied again when the job runs. Requests queued before this change have no
  snapshot and fail with `content.ai_requester_gone`; ask again.

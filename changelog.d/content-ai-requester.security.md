- Module `content`: AI page turns, campaign drafts and AI translations run with the requester's permissions at run
  time, bounded by those they had when asking. A requester who was deleted, locked, demoted below the permission the
  work needs, or whose API key / OAuth grant was revoked gets a failed run with `content.ai_requester_gone` instead.

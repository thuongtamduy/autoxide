- Modules `content` and `newsletter`: deleting an account also queues a second pass 30 minutes later that runs the
  same clean-up again, so rows written late by work still running at the time (an AI job past its last check, a
  campaign draft job that stopped midway, a draft campaign made through `newsletter.create_campaign`) no longer
  keep the deleted person's id.
- Module `content`: assigning terms or authors to an entry that was just moved out of the caller's reach answers 404
  `content.not_found`, like every other command, instead of 403.

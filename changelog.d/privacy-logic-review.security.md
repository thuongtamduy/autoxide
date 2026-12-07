- Module `conversations`: taking a conversation a colleague already has requires
  `conversations.manage` (`conversations.reply` is enough only while nobody has it). Two people assigning
  at the same time no longer both succeed: the later one gets 409 `conversations.assignment_changed`.

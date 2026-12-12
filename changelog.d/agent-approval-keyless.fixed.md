- Agent commands that wait for approval: two requests at once for the same command from an agent without an API key
  or OAuth grant now record one approval request, not two (on SQLite and PostgreSQL).

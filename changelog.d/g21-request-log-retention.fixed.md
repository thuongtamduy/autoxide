- Request log: expired rows of every database are deleted at startup and every hour, also on databases that receive
  no new rows. With `AUTOXIDE_REQUEST_LOG_DAYS=0` (log off) the rows logged before are deleted once at startup.

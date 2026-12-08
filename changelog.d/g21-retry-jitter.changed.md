- Failed jobs and event deliveries wait a random 50–100 % of the usual backoff (2, 4, 8… seconds, at most one hour)
  before the next attempt, so many that failed together (a partner down for a minute) do not all retry at once.

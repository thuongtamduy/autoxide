- The 24-hour cap on marketing messages counts a retried message from the time it is really sent, not from the first
  try, so the slot no longer reopens early.
- A marketing message retried to a different address or channel is counted against the new address, not taken as
  already counted.
- A consent check (`is_granted`) reads the latest committed data, so a withdrawal counts at once everywhere.

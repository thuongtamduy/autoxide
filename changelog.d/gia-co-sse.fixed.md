- Event stream: a burst of events no longer makes the shared poll skip the rest of it; a connection that
  falls behind reads back only the short stretch it missed. A permission change or revocation also
  applies to events already waiting for a slow client.

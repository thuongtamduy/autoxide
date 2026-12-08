- A long job whose lease cannot be renewed (the database keeps failing) is now stopped shortly before its hold ends,
  instead of running on while another worker may claim it and run it a second time.
- A job cut off by a shutdown on its last attempt reaches the dead-letter queue (and its `gave_up` hook) within a
  fifth of the lease — one minute by default — instead of waiting up to an hour for the next cleanup.

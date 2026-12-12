- Tenant admins are now notified (in-app and email) when the server turns a webhook endpoint off, when a file is
  quarantined for malware, and when a mail address is suppressed after bounces or a spam complaint. Repeats are folded
  (once per endpoint per day, once per hour for files and mail); notices carry ids and reason codes, never addresses or
  file names.

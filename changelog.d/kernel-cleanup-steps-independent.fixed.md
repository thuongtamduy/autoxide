- Kernel: in the hourly clean-up of the job worker, a step that fails on one database (purging finished jobs of a
  module, a sync log) is logged and the other steps still run, including purging old limiter rows, on that database
  and the next ones; before, the first error skipped the rest until the next hour.

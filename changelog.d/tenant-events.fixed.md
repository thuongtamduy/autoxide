- Changing a tenant (for example suspending it) or its custom domains writes the event in the same transaction as the
  change. A tenant whose placement database does not answer can be suspended, and its audit log gets who did it and why
  once that database is back; before, the change was saved, the request answered `500` and the log stayed empty.
- `autoxide placement storage` refuses a placement that a tenant or a sandbox is being created on at that very moment.

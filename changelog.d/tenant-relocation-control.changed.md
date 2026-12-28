- Splitting, merging and moving tenants: a tenant takes part in one unfinished run at a time, also when several are started
  at once; a split takes the id and slug of its new tenant when it starts.
- A split or merge that meets a refusal before the switch, or whose background job is out of tries, ends as `failed` with
  the reason and its tenants serve again. The jobs that move, split and merge tenants and migrate placements may run 24
  hours per try.
- Moving a tenant to a placement where another tenant holds the ids of its rows is refused with
  `tenant_move_rows_refused`; the dry run names the table.
- Audit entries about an account keep their content when the account was deleted at one tenant before a merge brought it
  back.

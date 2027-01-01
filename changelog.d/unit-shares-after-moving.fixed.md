- A record shared with an organization unit stops reaching the pending jobs (`PrincipalSnapshot::recheck`) and the exported files
  of a person who left that unit: a file made while they were a member is refused with `export_access_narrowed`. Work queued by an
  approved command reaches such a record only when both the agent and the person who approved it are members of the unit; when
  that person has every permission, it goes by the units of the agent's owner.
  Someone with every permission loses nothing: they reach every record without a share. An API key of theirs, or a role that
  denies them one permission, does not count as every permission. Work an approved command queued before the upgrade is checked
  as before (against the agent's owner only) until it has run.
- `Principal::access_on` and `Principal::access_on_many` give the same answer for an approved command: `RecordAccess::Share` only
  when the record is shared with both the agent and the person who approved it.

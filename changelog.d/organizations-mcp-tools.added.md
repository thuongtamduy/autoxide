- Module `organizations`: MCP tools now cover the whole REST surface — `list_unit_ancestors`, `list_unit_types`,
  `create_unit_type`, `update_unit_type`, `delete_unit_type`, `list_available_settings`, `clear_setting`, `get_group`,
  `update_group`, `delete_group` and `list_group_members`. Deleting a unit type or a group and clearing a setting wait
  for a person's approval when an agent calls them, like the REST endpoints. `set_setting` no longer clears a setting
  with `value: null`; use `clear_setting`.

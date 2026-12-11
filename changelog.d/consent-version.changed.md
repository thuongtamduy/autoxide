- Module `privacy`: a consent counts only while the purpose is on and the consent was given to a notice version not
  replaced by one that requires consent again. A new notice version requires consent again by default
  (`reconsent`, `false` only for wording fixes); `has_consent`, `effective` and `reconsent_required` in consent
  answers (REST and MCP) follow the same rule. Changing a purpose's key ends its consents. On upgrade, consents to a
  notice version older than the one in use stop counting: ask those people again.

- Module `privacy`: an entry of the consent history, and the event `privacy.consent_recorded`, name the AI agent that
  recorded it, the approval request and the person who approved it (`agent`). A consent the person refused after the agent asked is
  not recorded (`privacy.refused_since_asked`).
- Kernel: `approval_unless(field = value)` on `#[endpoint]` (`x-approval-unless` in OpenAPI) and
  `Tool::requires_approval_for_agent_unless` let the harmless inputs of a command run without approval;
  `Principal::approval` names the approval a command runs with (feature `unstable`).

- MCP: a form asking the user for missing input, and a declined form, count against the tenant's rate limit like
  any tool call; field names are split on camelCase, acronyms and digits (`apiKey`, `APIToken`, `cvv2`) and
  `otp`, `cvc` and `private_key` are refused as sensitive too.
- MCP: `plans.change_subscription` refuses a malformed `billing_email`, like REST.

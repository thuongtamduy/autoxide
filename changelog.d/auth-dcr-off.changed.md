- Module `auth`: OAuth dynamic client registration (`POST /api/v1/auth/oauth/register`, deprecated by MCP
  2026-07-28) is now off by default; MCP clients use client metadata documents. Set
  `AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION=true` for clients that still need it.

- Module `content` (part 3 of 4): banners, themes, site regions, shared sections, page templates, the website health
  check and the not-found path counts read and write through the kernel's `db` layer; the daily website check reads
  every tenant through an explicit `AllTenants` handle and checks each website on that tenant's own handle. The REST
  API, the MCP tools, the error codes and the schema are unchanged.

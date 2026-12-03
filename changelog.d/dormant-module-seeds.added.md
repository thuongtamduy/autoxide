- A tenant provisioned while a module was turned off now gets that module's initial data (for example the default
  banner placements of `content` or the head of the `audit` chain) once the module is turned on again: provisioning
  records the tenant for each turned-off module in the new control-plane table `kernel_dormant_seeds`, and the kernel
  job `kernel.seed_dormant` (every 10 minutes, multi-tenant mode) seeds each recorded tenant once it is active, then
  clears its record.

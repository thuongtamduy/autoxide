- `OTEL_RESOURCE_ATTRIBUTES` (standard OpenTelemetry variable) adds attributes such as
  `deployment.environment.name=prod` to the resource of every exported trace, metric and log. It is read with the rest
  of the configuration: a bad value is reported at start, and a value in the configuration file works too.

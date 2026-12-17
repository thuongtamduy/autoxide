- Module `files`: S3 credentials from the standard AWS sources besides static keys and EC2 instance roles:
  `AWS_SESSION_TOKEN` with temporary keys, web identity (`AWS_WEB_IDENTITY_TOKEN_FILE` + `AWS_ROLE_ARN`, as set by EKS
  IAM roles for service accounts) and container credentials (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` on ECS,
  `AWS_CONTAINER_CREDENTIALS_FULL_URI` + `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` with EKS Pod Identity).

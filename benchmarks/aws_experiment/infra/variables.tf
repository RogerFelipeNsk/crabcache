variable "aws_region" {
  description = "AWS region for all benchmark resources."
  type        = string
  default     = "us-east-1"
}

variable "aws_profile" {
  description = "Optional AWS CLI/SDK named profile used by OpenTofu (empty uses default/env credentials)."
  type        = string
  default     = ""
}

variable "project_tag" {
  description = "Mandatory Project tag applied to every resource for cost tracking and teardown verification."
  type        = string
  default     = "crabcache-aws-bench"
}

variable "availability_zone" {
  description = "Single Availability Zone to eliminate cross-AZ latency and data transfer costs. Leave empty to auto-select the first available AZ."
  type        = string
  default     = ""
}

variable "vpc_cidr" {
  description = "CIDR block for the isolated benchmark VPC."
  type        = string
  default     = "10.42.0.0/16"
}

variable "subnet_cidr" {
  description = "CIDR block for the single-AZ subnet."
  type        = string
  default     = "10.42.1.0/24"
}

variable "instance_types" {
  description = "ARM64 Graviton3 instance types for each benchmark role."
  type = object({
    loadgen   = string
    crabcache = string
    redis     = string
    postgres  = string
  })
  default = {
    loadgen   = "c7g.2xlarge"
    crabcache = "c7g.xlarge"
    redis     = "c7g.xlarge"
    postgres  = "m7g.xlarge"
  }
}

variable "crabcache_image" {
  description = "Docker image for CrabCache v0.8.0 (linux/arm64)."
  type        = string
  default     = "rogerfelipensk/crabcache:v0.8.0"
}

variable "redis_image" {
  description = "Docker image for Redis 8 (linux/arm64)."
  type        = string
  default     = "redis:8-alpine"
}

variable "postgres_image" {
  description = "Docker image for PostgreSQL 16 (linux/arm64)."
  type        = string
  default     = "postgres:16-alpine"
}

variable "enable_lambda_validation" {
  description = "Whether to deploy the optional Go ARM64 AWS Lambda validator inside the VPC for scenario E8."
  type        = bool
  default     = false
}

variable "lambda_memory_mb" {
  description = "Memory in MB allocated to the optional Go ARM64 Lambda validator."
  type        = number
  default     = 512
}

variable "lambda_zip_path" {
  description = "Path to the compiled ARM64 Lambda deployment archive (bootstrap)."
  type        = string
  default     = "../lambda/dist/function.zip"
}

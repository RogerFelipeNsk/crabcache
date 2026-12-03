output "aws_region" {
  value = var.aws_region
}

output "availability_zone" {
  value = local.az
}

output "vpc_id" {
  value = aws_vpc.bench.id
}

output "subnet_id" {
  value = aws_subnet.bench.id
}

output "artifacts_bucket" {
  value = aws_s3_bucket.artifacts.bucket
}

output "instance_ids" {
  value = {
    loadgen   = aws_instance.loadgen.id
    crabcache = aws_instance.crabcache.id
    redis     = aws_instance.redis.id
    postgres  = aws_instance.postgres.id
  }
}

output "private_ips" {
  value = {
    loadgen   = aws_instance.loadgen.private_ip
    crabcache = aws_instance.crabcache.private_ip
    redis     = aws_instance.redis.private_ip
    postgres  = aws_instance.postgres.private_ip
  }
}

output "postgres_dsn_redacted" {
  value = "postgres://bench:***@${aws_instance.postgres.private_ip}:5432/crabbench?sslmode=disable"
}

output "postgres_password" {
  value     = random_password.pg.result
  sensitive = true
}

output "lambda_function_name" {
  value = var.enable_lambda_validation ? aws_lambda_function.validator[0].function_name : ""
}

locals {
  ssm_profile_arg = var.aws_profile != "" ? "--profile ${var.aws_profile} " : ""
}

output "ssm_connect_commands" {
  value = {
    loadgen   = "aws ssm start-session ${local.ssm_profile_arg}--region ${var.aws_region} --target ${aws_instance.loadgen.id}"
    crabcache = "aws ssm start-session ${local.ssm_profile_arg}--region ${var.aws_region} --target ${aws_instance.crabcache.id}"
    redis     = "aws ssm start-session ${local.ssm_profile_arg}--region ${var.aws_region} --target ${aws_instance.redis.id}"
    postgres  = "aws ssm start-session ${local.ssm_profile_arg}--region ${var.aws_region} --target ${aws_instance.postgres.id}"
  }
}

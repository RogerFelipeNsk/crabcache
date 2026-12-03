resource "aws_cloudwatch_log_group" "lambda" {
  count = var.enable_lambda_validation ? 1 : 0

  name              = "/aws/lambda/${var.project_tag}-validator"
  retention_in_days = 1
}

resource "aws_lambda_function" "validator" {
  count = var.enable_lambda_validation ? 1 : 0

  function_name = "${var.project_tag}-validator"
  role          = aws_iam_role.lambda[0].arn
  handler       = "bootstrap"
  runtime       = "provided.al2023"
  architectures = ["arm64"]
  memory_size   = var.lambda_memory_mb
  timeout       = 30

  filename         = "${path.module}/${var.lambda_zip_path}"
  source_code_hash = fileexists("${path.module}/${var.lambda_zip_path}") ? filebase64sha256("${path.module}/${var.lambda_zip_path}") : null

  vpc_config {
    subnet_ids         = [aws_subnet.bench.id]
    security_group_ids = [aws_security_group.lambda.id]
  }

  environment {
    variables = {
      CRABCACHE_ADDR = "${aws_instance.crabcache.private_ip}:6379"
      REDIS_ADDR     = "${aws_instance.redis.private_ip}:6379"
      PG_HOST        = aws_instance.postgres.private_ip
      PG_PORT        = "5432"
      PG_USER        = "bench"
      PG_PASSWORD    = random_password.pg.result
      PG_DB          = "crabbench"
    }
  }

  depends_on = [
    aws_cloudwatch_log_group.lambda,
    aws_iam_role_policy_attachment.lambda_vpc_exec,
  ]

  tags = {
    Name = "${var.project_tag}-validator"
  }
}

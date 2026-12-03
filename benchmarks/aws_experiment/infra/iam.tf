data "aws_caller_identity" "current" {}

resource "random_id" "bucket_suffix" {
  byte_length = 4
}

resource "aws_s3_bucket" "artifacts" {
  bucket        = "${var.project_tag}-${data.aws_caller_identity.current.account_id}-${random_id.bucket_suffix.hex}"
  force_destroy = true

  tags = {
    Name = "${var.project_tag}-artifacts"
  }
}

resource "aws_s3_bucket_public_access_block" "artifacts" {
  bucket                  = aws_s3_bucket.artifacts.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_server_side_encryption_configuration" "artifacts" {
  bucket = aws_s3_bucket.artifacts.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

data "aws_iam_policy_document" "ec2_assume_role" {
  statement {
    effect  = "Allow"
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["ec2.amazonaws.com"]
    }
  }
}

# Minimal SSM-only role for CrabCache, Redis, and PostgreSQL EC2 instances.
resource "aws_iam_role" "target_ssm" {
  name               = "${var.project_tag}-target-ssm-role"
  assume_role_policy = data.aws_iam_policy_document.ec2_assume_role.json
}

resource "aws_iam_role_policy_attachment" "target_ssm_core" {
  role       = aws_iam_role.target_ssm.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
}

resource "aws_iam_instance_profile" "target_ssm" {
  name = "${var.project_tag}-target-ssm-profile"
  role = aws_iam_role.target_ssm.name
}

# LoadGen role: SSM managed core + scoped S3 artifacts + scoped SSM orchestration of the 3 target EC2s.
resource "aws_iam_role" "loadgen" {
  name               = "${var.project_tag}-loadgen-role"
  assume_role_policy = data.aws_iam_policy_document.ec2_assume_role.json
}

resource "aws_iam_role_policy_attachment" "loadgen_ssm_core" {
  role       = aws_iam_role.loadgen.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
}

data "aws_iam_policy_document" "loadgen_scoped" {
  statement {
    sid     = "BenchmarkArtifactsBucket"
    effect  = "Allow"
    actions = ["s3:GetObject", "s3:PutObject", "s3:ListBucket"]
    resources = [
      aws_s3_bucket.artifacts.arn,
      "${aws_s3_bucket.artifacts.arn}/*",
    ]
  }

  statement {
    sid     = "RestartTargetContainersViaSSM"
    effect  = "Allow"
    actions = ["ssm:SendCommand"]
    resources = [
      "arn:aws:ssm:${var.aws_region}::document/AWS-RunShellScript",
      aws_instance.crabcache.arn,
      aws_instance.redis.arn,
      aws_instance.postgres.arn,
    ]
  }

  statement {
    sid       = "ReadSSMCommandResults"
    effect    = "Allow"
    actions   = ["ssm:GetCommandInvocation", "ssm:ListCommandInvocations"]
    resources = ["*"]
  }

  dynamic "statement" {
    for_each = var.enable_lambda_validation ? [1] : []
    content {
      sid       = "InvokeValidatorLambdaE8"
      effect    = "Allow"
      actions   = ["lambda:InvokeFunction"]
      resources = [aws_lambda_function.validator[0].arn]
    }
  }
}

resource "aws_iam_role_policy" "loadgen_scoped" {
  name   = "${var.project_tag}-loadgen-scoped"
  role   = aws_iam_role.loadgen.id
  policy = data.aws_iam_policy_document.loadgen_scoped.json
}

resource "aws_iam_instance_profile" "loadgen" {
  name = "${var.project_tag}-loadgen-profile"
  role = aws_iam_role.loadgen.name
}

# Optional Lambda execution role for E8.
data "aws_iam_policy_document" "lambda_assume_role" {
  statement {
    effect  = "Allow"
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["lambda.amazonaws.com"]
    }
  }
}

resource "aws_iam_role" "lambda" {
  count = var.enable_lambda_validation ? 1 : 0

  name               = "${var.project_tag}-lambda-role"
  assume_role_policy = data.aws_iam_policy_document.lambda_assume_role.json
}

resource "aws_iam_role_policy_attachment" "lambda_vpc_exec" {
  count = var.enable_lambda_validation ? 1 : 0

  role       = aws_iam_role.lambda[0].name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AWSLambdaVPCAccessExecutionRole"
}

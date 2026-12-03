data "aws_ssm_parameter" "al2023_arm64" {
  name = "/aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-arm64"
}

resource "random_password" "pg" {
  length  = 24
  special = false
}

resource "aws_instance" "postgres" {
  ami                         = data.aws_ssm_parameter.al2023_arm64.value
  instance_type               = var.instance_types.postgres
  subnet_id                   = aws_subnet.bench.id
  vpc_security_group_ids      = [aws_security_group.postgres.id]
  iam_instance_profile        = aws_iam_instance_profile.target_ssm.name
  associate_public_ip_address = true

  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 2
  }

  root_block_device {
    volume_type           = "gp3"
    volume_size           = 50
    iops                  = 3000
    throughput            = 250
    delete_on_termination = true
    encrypted             = true

    tags = merge(local.common_tags, {
      Name = "${var.project_tag}-postgres-root"
    })
  }

  user_data = templatefile("${path.module}/user_data/postgres.sh.tftpl", {
    postgres_image = var.postgres_image
    pg_user        = "bench"
    pg_password    = random_password.pg.result
    pg_db          = "crabbench"
  })
  user_data_replace_on_change = true

  tags = {
    Name = "${var.project_tag}-postgres"
    Role = "postgres"
  }
}

resource "aws_instance" "crabcache" {
  ami                         = data.aws_ssm_parameter.al2023_arm64.value
  instance_type               = var.instance_types.crabcache
  subnet_id                   = aws_subnet.bench.id
  vpc_security_group_ids      = [aws_security_group.cache.id]
  iam_instance_profile        = aws_iam_instance_profile.target_ssm.name
  associate_public_ip_address = true

  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 2
  }

  root_block_device {
    volume_type           = "gp3"
    volume_size           = 30
    delete_on_termination = true
    encrypted             = true

    tags = merge(local.common_tags, {
      Name = "${var.project_tag}-crabcache-root"
    })
  }

  user_data = templatefile("${path.module}/user_data/crabcache.sh.tftpl", {
    crabcache_image = var.crabcache_image
  })
  user_data_replace_on_change = true

  tags = {
    Name = "${var.project_tag}-crabcache"
    Role = "crabcache"
  }
}

resource "aws_instance" "redis" {
  ami                         = data.aws_ssm_parameter.al2023_arm64.value
  instance_type               = var.instance_types.redis
  subnet_id                   = aws_subnet.bench.id
  vpc_security_group_ids      = [aws_security_group.cache.id]
  iam_instance_profile        = aws_iam_instance_profile.target_ssm.name
  associate_public_ip_address = true

  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 2
  }

  root_block_device {
    volume_type           = "gp3"
    volume_size           = 30
    delete_on_termination = true
    encrypted             = true

    tags = merge(local.common_tags, {
      Name = "${var.project_tag}-redis-root"
    })
  }

  user_data = templatefile("${path.module}/user_data/redis.sh.tftpl", {
    redis_image = var.redis_image
  })
  user_data_replace_on_change = true

  tags = {
    Name = "${var.project_tag}-redis"
    Role = "redis"
  }
}

resource "aws_instance" "loadgen" {
  ami                         = data.aws_ssm_parameter.al2023_arm64.value
  instance_type               = var.instance_types.loadgen
  subnet_id                   = aws_subnet.bench.id
  vpc_security_group_ids      = [aws_security_group.loadgen.id]
  iam_instance_profile        = aws_iam_instance_profile.loadgen.name
  associate_public_ip_address = true

  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 2
  }

  root_block_device {
    volume_type           = "gp3"
    volume_size           = 30
    delete_on_termination = true
    encrypted             = true

    tags = merge(local.common_tags, {
      Name = "${var.project_tag}-loadgen-root"
    })
  }

  user_data = templatefile("${path.module}/user_data/loadgen.sh.tftpl", {
    s3_bucket = aws_s3_bucket.artifacts.bucket
  })
  user_data_replace_on_change = true

  tags = {
    Name = "${var.project_tag}-loadgen"
    Role = "loadgen"
  }
}

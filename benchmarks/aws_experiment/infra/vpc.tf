data "aws_availability_zones" "available" {
  state = "available"
}

locals {
  az = var.availability_zone != "" ? var.availability_zone : data.aws_availability_zones.available.names[0]

  common_tags = {
    Project     = var.project_tag
    ManagedBy   = "opentofu"
    AutoDestroy = "true"
  }
}

resource "aws_vpc" "bench" {
  cidr_block           = var.vpc_cidr
  enable_dns_support   = true
  enable_dns_hostnames = true

  tags = {
    Name = "${var.project_tag}-vpc"
  }
}

resource "aws_internet_gateway" "bench" {
  vpc_id = aws_vpc.bench.id

  tags = {
    Name = "${var.project_tag}-igw"
  }
}

# Single-AZ subnet with IGW route (no NAT Gateway cost) and strict Security Groups
# (zero 0.0.0.0/0 ingress ports; SSM only).
resource "aws_subnet" "bench" {
  vpc_id                  = aws_vpc.bench.id
  cidr_block              = var.subnet_cidr
  availability_zone       = local.az
  map_public_ip_on_launch = true

  tags = {
    Name = "${var.project_tag}-subnet-${local.az}"
  }
}

resource "aws_route_table" "bench" {
  vpc_id = aws_vpc.bench.id

  route {
    cidr_block = "0.0.0.0/0"
    gateway_id = aws_internet_gateway.bench.id
  }

  tags = {
    Name = "${var.project_tag}-rt"
  }
}

resource "aws_route_table_association" "bench" {
  subnet_id      = aws_subnet.bench.id
  route_table_id = aws_route_table.bench.id
}

# --- Security Groups (zero 0.0.0.0/0 ingress on any SG) ---

resource "aws_security_group" "loadgen" {
  name        = "${var.project_tag}-sg-loadgen"
  description = "Load generator EC2: zero inbound rules, SSM outbound only"
  vpc_id      = aws_vpc.bench.id

  egress {
    description = "Outbound to VPC targets and AWS SSM/package repos"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }

  tags = {
    Name = "${var.project_tag}-sg-loadgen"
  }
}

resource "aws_security_group" "lambda" {
  name        = "${var.project_tag}-sg-lambda"
  description = "Optional E8 Lambda validator: zero inbound rules"
  vpc_id      = aws_vpc.bench.id

  egress {
    description = "Outbound to cache and postgres inside VPC"
    from_port   = 6379
    to_port     = 6379
    protocol    = "tcp"
    cidr_blocks = [var.subnet_cidr]
  }

  egress {
    description = "Outbound to CrabCache metrics inside VPC"
    from_port   = 9090
    to_port     = 9090
    protocol    = "tcp"
    cidr_blocks = [var.subnet_cidr]
  }

  egress {
    description = "Outbound to PostgreSQL inside VPC"
    from_port   = 5432
    to_port     = 5432
    protocol    = "tcp"
    cidr_blocks = [var.subnet_cidr]
  }

  tags = {
    Name = "${var.project_tag}-sg-lambda"
  }
}

resource "aws_security_group" "cache" {
  name        = "${var.project_tag}-sg-cache"
  description = "CrabCache & Redis EC2s: :6379/:9090 from LoadGen/Lambda only; :9100 OS RSS metrics from LoadGen only"
  vpc_id      = aws_vpc.bench.id

  ingress {
    description     = "RESP protocol (:6379) exclusively from LoadGen and Lambda"
    from_port       = 6379
    to_port         = 6379
    protocol        = "tcp"
    security_groups = [aws_security_group.loadgen.id, aws_security_group.lambda.id]
  }

  ingress {
    description     = "CrabCache Prometheus /metrics (:9090) exclusively from LoadGen and Lambda"
    from_port       = 9090
    to_port         = 9090
    protocol        = "tcp"
    security_groups = [aws_security_group.loadgen.id, aws_security_group.lambda.id]
  }

  ingress {
    description     = "Read-only OS VmRSS/CPU/FD collector (:9100) exclusively from LoadGen"
    from_port       = 9100
    to_port         = 9100
    protocol        = "tcp"
    security_groups = [aws_security_group.loadgen.id]
  }

  egress {
    description = "Outbound for package/docker pull at boot and SSM agent"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }

  tags = {
    Name = "${var.project_tag}-sg-cache"
  }
}

resource "aws_security_group" "postgres" {
  name        = "${var.project_tag}-sg-postgres"
  description = "PostgreSQL 16 EC2: :5432 from LoadGen/Lambda only; :9100 OS RSS metrics from LoadGen only"
  vpc_id      = aws_vpc.bench.id

  ingress {
    description     = "PostgreSQL (:5432) exclusively from LoadGen and Lambda"
    from_port       = 5432
    to_port         = 5432
    protocol        = "tcp"
    security_groups = [aws_security_group.loadgen.id, aws_security_group.lambda.id]
  }

  ingress {
    description     = "Read-only OS VmRSS/CPU/FD collector (:9100) exclusively from LoadGen"
    from_port       = 9100
    to_port         = 9100
    protocol        = "tcp"
    security_groups = [aws_security_group.loadgen.id]
  }

  egress {
    description = "Outbound for package/docker pull at boot and SSM agent"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }

  tags = {
    Name = "${var.project_tag}-sg-postgres"
  }
}

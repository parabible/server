#!/usr/bin/env bash
#
# Docker Build Script for parabible-server
#
# Builds the Docker image and exports it to a compressed .tar.zst file.
#

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Configuration
IMAGE_NAME="parabible-server"
IMAGE_TAG="latest"
OUTPUT_FILE="parabible-server.tar.zst"

# Colors
GREEN='\033[0;32m'
BLUE='\033[0;34m'
RED='\033[0;31m'
NC='\033[0m'

info() { echo -e "${GREEN}[INFO]${NC} $1"; }
section() { echo -e "\n${BLUE}=== $1 ===${NC}"; }
error() { echo -e "${RED}[ERROR]${NC} $1"; exit 1; }

# Check dependencies
command -v docker &>/dev/null || error "docker is required"
command -v zstd &>/dev/null || error "zstd is required"

# Step 1: Build Docker image
section "Step 1: Building Docker Image"
info "Building $IMAGE_NAME:$IMAGE_TAG..."
docker build -t "$IMAGE_NAME:$IMAGE_TAG" "$SCRIPT_DIR"

# Step 2: Export and compress
section "Step 2: Exporting and Compressing"
info "Saving to $OUTPUT_FILE..."
docker save "$IMAGE_NAME:$IMAGE_TAG" | zstd -T0 > "$SCRIPT_DIR/$OUTPUT_FILE"

info "Done!"
ls -lh "$SCRIPT_DIR/$OUTPUT_FILE"

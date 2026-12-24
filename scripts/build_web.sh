#!/usr/bin/env bash
# 构建前端到 config/web，再构建后端。部署时需同时分发二进制与 config/。
set -euo pipefail
cd "$(dirname "$0")/../web"
npm ci
npm run build
npm run check:size
cd ..
cargo build --release -p collector-cmd

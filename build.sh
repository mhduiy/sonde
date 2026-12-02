#!/usr/bin/env bash
# Sonde 一键构建（开发用）
set -euo pipefail
cd "$(dirname "$0")"

echo "==> 构建 Sonde（Rust / GPUI）"
cargo build --locked --release --target-dir build
install -m 755 build/release/sonde build/sonde

echo
echo "完成：$(pwd)/build/sonde"
echo "试运行： ./build/sonde --bus session"

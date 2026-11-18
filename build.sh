#!/usr/bin/env bash
# Sonde 一键构建（开发用）
set -euo pipefail
cd "$(dirname "$0")"

echo "==> 构建 Rust 核心和 Qt 前端"
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build

echo
echo "完成：$(pwd)/build/sonde"
echo "试运行： ./build/sonde --bus session"

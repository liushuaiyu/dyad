#!/usr/bin/env bash
# dyad 安装脚本（跨平台发布工程，2026-12-03）：下载 GitHub Release 预构建产物 →
# sha256 校验 → 装入 bin 目录 → dyad version 校验。
#
# 用法：
#   curl -fsSL https://raw.githubusercontent.com/liushuaiyu/dyad/main/install.sh | bash
# 或：
#   ./install.sh
# 环境变量：
#   DYAD_INSTALL_DIR  安装目录（默认 ~/.local/bin）
#   DYAD_RELEASE_BASE 下载基址（默认 GitHub latest；本地测试可指向 file:// 目录）
#
# 平台覆盖（release.yml matrix）：x86_64-unknown-linux-gnu / aarch64-apple-darwin /
# x86_64-pc-windows-msvc；本脚本仅支持 Linux/macOS，Windows 请从 Release 页手动
# 下载 tar.gz（Win10+ 自带 tar 解压）或 `cargo install --path crates/cli`。
set -euo pipefail

REPO="liushuaiyu/dyad"
BASE_URL="${DYAD_RELEASE_BASE:-https://github.com/${REPO}/releases/latest/download}"
INSTALL_DIR="${DYAD_INSTALL_DIR:-$HOME/.local/bin}"

# ── 平台检测 → target triple（仅覆盖已发布产物） ──
os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux)  [[ $arch == x86_64 ]] && target="x86_64-unknown-linux-gnu" || target="" ;;
  Darwin) [[ $arch == arm64 ]] && target="aarch64-apple-darwin" || target="" ;;
  *) target="" ;;
esac
if [[ -z $target ]]; then
  echo "未发布 $(uname -s)/$(uname -m) 的预构建产物（已发布：x86_64 Linux / arm64 macOS / x86_64 Windows）。" >&2
  echo "请从 https://github.com/${REPO}/releases 手动下载，或 cargo install --path crates/cli。" >&2
  exit 1
fi

archive="dyad-${target}.tar.gz"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# ── 下载 + sha256 校验 ──
echo "下载 ${BASE_URL}/${archive}"
curl -fsSL -o "${tmp}/${archive}" "${BASE_URL}/${archive}"
curl -fsSL -o "${tmp}/${archive}.sha256" "${BASE_URL}/${archive}.sha256"
(
  cd "$tmp"
  if command -v sha256sum >/dev/null; then
    sha256sum -c "${archive}.sha256"
  else
    shasum -a 256 -c "${archive}.sha256"
  fi
)

# ── 解压 + 安装 ──
tar -xzf "${tmp}/${archive}" -C "$tmp"
mkdir -p "$INSTALL_DIR"
mv "${tmp}/dyad-${target}/dyad" "${INSTALL_DIR}/dyad"
chmod +x "${INSTALL_DIR}/dyad"

# ── 运行时依赖诚实提示：dyad 链接 libpython（pyo3，决策 #11） ──
if ! command -v python3 >/dev/null; then
  echo "警告：未找到 python3。dyad 二进制运行时需要 Python 共享库（pyo3 FFI），请先安装 python3。" >&2
fi

echo "已安装 dyad → ${INSTALL_DIR}/dyad"
"$INSTALL_DIR/dyad" version
echo "提示：若命令未找到，请把 ${INSTALL_DIR} 加入 PATH。"

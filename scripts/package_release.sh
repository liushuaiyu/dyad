#!/usr/bin/env bash
# release 产物打包（release.yml 与本地验证共用同一份逻辑——本地实测过的打包流程即 CI 流程）
#
# 用法：package_release.sh <target-triple>
# 产物：release-artifacts/dyad-<target>.tar.gz + .sha256
#   - 归档名不带版本号 → install.sh 可用稳定的 releases/latest/download URL
#   - 归档内容：dyad 二进制 + README.md + README.zh-CN.md
# Windows 产物同为 .tar.gz（Win10+ 自带 tar 可解压；install.sh 仅覆盖 Linux/macOS）
set -euo pipefail

target=$1
bin="target/${target}/release/dyad"
[[ $target == *windows* ]] && bin="${bin}.exe"
[[ -x "$bin" ]] || { echo "未找到二进制 $bin（先 cargo build --release --target $target）" >&2; exit 1; }

staging="release-artifacts/dyad-${target}"
rm -rf "$staging" && mkdir -p "$staging"
cp "$bin" "$staging/"
cp README.md README.zh-CN.md "$staging/"
chmod +x "$staging/dyad" 2>/dev/null || true

archive="dyad-${target}.tar.gz"
tar -czf "release-artifacts/${archive}" -C release-artifacts "dyad-${target}"

# sha256 sidecar（内容 "hash  文件名"，校验用 `sha256sum -c` / `shasum -a 256 -c`）
(
  cd release-artifacts
  if command -v sha256sum >/dev/null; then
    sha256sum "$archive" > "${archive}.sha256"
  else
    shasum -a 256 "$archive" > "${archive}.sha256"
  fi
)

echo "打包完成：release-artifacts/${archive} + .sha256（内容：dyad + README ×2）"

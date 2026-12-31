#!/usr/bin/env bash
# 构建引擎安装包，并把路径写进 field.env 的 OCTAVIA_PACKAGE（install.sh、push.sh、m10-05.sh 用它）。
# 在有仓库的 Linux 机器上运行（网关本身有仓库时，就在网关上运行）。
#   package.sh [--env 文件] [--target gnu|musl|<完整三元组>]
# 不指定 --target 时按本机 glibc 选择：2.39 及以上用 gnu 版，否则用 musl 版（见网关选型建议）。
# Rust 等工具由 mise 按仓库的 mise.toml 和 rust-toolchain.toml 安装。用 sudo 运行时，构建仍以原来的
# 用户身份进行，不会在仓库里留下 root 拥有的文件。
usage() { sed -n '2,7p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_init package "$@"

TARGET=""
set -- "${FIELD_ARGS[@]}"
while [ $# -gt 0 ]; do
  case "$1" in
    --target) TARGET="$2"; shift 2 ;;
    *) die "未知参数：$1" ;;
  esac
done
# FIELD_REPO 只给自测用：在临时目录里放一个假仓库，避免覆盖真实的 target/package
REPO="${FIELD_REPO:-$(cd "$FIELD_DIR/../.." && pwd)}"
[ -f "$REPO/Cargo.toml" ] && [ -f "$REPO/mise.toml" ] || die "package 要在仓库里运行（$REPO 不是仓库）"

glibc=$(ldd --version 2>/dev/null | head -n 1 | grep -oE '[0-9]+\.[0-9]+$')
case "$TARGET" in
  "")
    if [ -n "$glibc" ] && [ "$(printf '%s\n2.39\n' "$glibc" | sort -V | head -n 1)" = 2.39 ]; then
      TARGET=x86_64-unknown-linux-gnu
    else
      TARGET=x86_64-unknown-linux-musl
    fi
    note "本机 glibc ${glibc:-未知}，选择 $TARGET"
    ;;
  gnu) TARGET=x86_64-unknown-linux-gnu ;;
  musl) TARGET=x86_64-unknown-linux-musl ;;
esac

# 用 sudo 运行时以原来的用户构建：仓库、cargo 缓存和 mise 安装都在那个用户名下
as_builder() {
  if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
    local home
    home=$(getent passwd "$SUDO_USER" | cut -d: -f6)
    # 调用者的 PATH 在前（自测的假命令要优先），用户自己的 mise、cargo 目录补在后面；
    # cargo 的版本由 mise exec 决定，它会把 rust-toolchain.toml 指定的工具链放到最前面。
    sudo -u "$SUDO_USER" -H env PATH="$PATH:$home/.local/bin:$home/.local/share/mise/shims:$home/.cargo/bin" \
      HTTPS_PROXY="${HTTPS_PROXY:-}" HTTP_PROXY="${HTTP_PROXY:-}" https_proxy="${https_proxy:-}" http_proxy="${http_proxy:-}" \
      bash -c 'cd "$0" && "$@"' "$REPO" "$@"
  else
    (cd "$REPO" && "$@")
  fi
}
note "构建用户：$( [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ] && echo "$SUDO_USER" || id -un)"
note "仓库：$REPO（commit $(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || echo unknown)）"
if [ -n "$(git -C "$REPO" status --porcelain --untracked-files=no 2>/dev/null)" ]; then
  note "仓库里有未提交的改动，安装包会包含它们"
fi

step "mise install" as_builder mise install || die "mise install 失败"
start=$(now)
step "cargo xtask package --target $TARGET" as_builder mise exec -- cargo xtask package --target "$TARGET" ||
  die "构建失败，错误在上面的输出里"

pkg=$(ls -t "$REPO"/target/package/octavia-*-"$TARGET".tar.gz 2>/dev/null | head -n 1)
if [ -n "$pkg" ] && [ "$(stat -c %Y "$pkg")" -ge "$start" ]; then
  record PASS "安装包已生成" "$pkg（$(du -h "$pkg" | cut -f1)）"
else
  record FAIL "安装包已生成" "没有找到本次生成的 target/package/octavia-*-$TARGET.tar.gz"
  field_finish
fi

# 写进 field.env，保持文件原来的属主（用 sudo 运行时不要把它变成 root 的）
owner=$(stat -c %u:%g "$FIELD_ENV")
if grep -q '^OCTAVIA_PACKAGE=' "$FIELD_ENV"; then
  sed -i "s|^OCTAVIA_PACKAGE=.*|OCTAVIA_PACKAGE=$pkg|" "$FIELD_ENV"
else
  echo "OCTAVIA_PACKAGE=$pkg" >>"$FIELD_ENV"
fi
[ "$(id -u)" -eq 0 ] && chown "$owner" "$FIELD_ENV"
check "field.env 的 OCTAVIA_PACKAGE 已更新" grep -qx "OCTAVIA_PACKAGE=$pkg" "$FIELD_ENV"
say ""
say "下一步：sudo tools/field/verify.sh install"
field_finish

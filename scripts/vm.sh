#!/bin/sh
# 把源码同步到 OrbStack 虚拟机，并在虚拟机里执行给定命令。
# 本项目只面向 Linux，构建和测试都在虚拟机里完成。
#
#   scripts/vm.sh                      只同步
#   scripts/vm.sh cargo build          同步后在虚拟机里构建
set -eu

VM="${MIHOMO_TUI_VM:-mihomo-tui-test}"
cd "$(dirname "$0")/.."

COPYFILE_DISABLE=1 tar --no-xattrs \
  --exclude=./target --exclude=./reference --exclude=./.git --exclude='./*.txt' \
  -cf - . |
  orb -m "$VM" bash -c 'cd ~ && mkdir -p mihomo-tui && cd mihomo-tui &&
    find . -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} + && tar -xf -'

if [ "$#" -gt 0 ]; then
  orb -m "$VM" bash -c 'cd ~/mihomo-tui && . ~/.cargo/env && exec "$@"' vm "$@"
fi

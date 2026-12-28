# 用 runner 预装的 stable。超过两个版本没更新，或者是手动换工具链和依赖的运行（REFRESH），才升到最新。
set -euo pipefail
commit=$(rustc -vV | sed -n 's/^commit-date: //p')
: "${commit:?rustc 没有给出 commit-date}"
age=$(( ($(date +%s) - $(date -d "$commit" +%s)) / 86400 ))
if [[ $REFRESH == true ]] || (( age > 84 )); then
  rustup update stable --no-self-update
  rustup default stable
fi
rustc -V

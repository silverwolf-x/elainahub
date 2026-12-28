# 用 runner 预装的 stable。超过两个版本没更新，或者是推送 main、发往 main 的 PR，才升到最新。发布标签沿用 main 的。
set -euo pipefail
commit=$(rustc -vV | sed -n 's/^commit-date: //p')
: "${commit:?rustc 没有给出 commit-date}"
age=$(( ($(date +%s) - $(date -d "$commit" +%s)) / 86400 ))
if [[ $GITHUB_REF == refs/heads/main || $GITHUB_BASE_REF == main ]] || (( age > 84 )); then
  rustup update stable --no-self-update
  rustup default stable
fi
rustc -V

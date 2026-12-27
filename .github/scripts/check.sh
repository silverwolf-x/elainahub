# 检查和测试。用法：check.sh restore，再 check.sh job_lint、job_test、job_bare 或 job_rest，最后 check.sh save。
# target/ 连同增量数据跨运行复用。cargo 按修改时间判断要不要重编，而检出的文件时间都是现在，
# 所以存缓存时记下每个文件的 git 哈希，恢复后把没变的文件和目录改回很早的时间。
set -euo pipefail

seen=target/seen.txt

# 这些一变，依赖就可能要重编。
inputs() {
  rustc -vV
  cat Cargo.lock
  git ls-tree -r HEAD | grep -E $'\t(.*Cargo\\.toml|\\.cargo/.*|\\.github/(workflows/build\\.yml|scripts/check\\.sh))$'
}

restore() {
  if [[ -f $seen ]]; then
    cp target/Cargo.lock Cargo.lock
    git ls-tree -rt HEAD | grep -Fxf "$seen" | cut -f2 | xargs -d '\n' touch -c -d 2000-01-01
  fi
  # 依赖版本不锁：s1 和 main 每次取最新，PR 沿用它们的。
  if [[ $GITHUB_EVENT_NAME != pull_request || ! -f $seen ]]; then cargo generate-lockfile; fi
  if [[ -f $seen ]] && inputs | cmp - target/inputs.txt; then return; fi
  echo "没有缓存，或者工具链、依赖、构建参数变了，依赖可能要重编"
  # 缓存里的源码不全，删掉后 cargo 会从 registry/cache 重新解开。
  rm -rf "$CARGO_HOME/registry/src"
  # 要存的那份从头编译，免得旧版本的产物越积越多。
  if [[ $GITHUB_EVENT_NAME != pull_request ]]; then rm -rf target; fi
}

# 依赖已经编译好，cargo 以后只读它们的 Cargo.toml，并看入口文件在不在。其余源码不进缓存，要重编时从 registry/cache 解开。
save() {
  git ls-tree -rt HEAD > "$seen"
  inputs > target/inputs.txt
  cp Cargo.lock target/Cargo.lock
  find "$CARGO_HOME/registry/src" -type f ! -name Cargo.toml ! -name .cargo-ok ! -name lib.rs ! -name main.rs ! -name build.rs -delete
  find "$CARGO_HOME/registry/src" -type d -empty -delete
}

# 编译一次，所有测试程序同时跑。工作目录和 cargo test 一样，是各自的包目录。
run_tests() {
  local list out failed=0 i=0 dir manifest exe
  local -a pids=() names=()
  out=$(mktemp -d)
  cargo test "$@" --no-run --message-format=json-render-diagnostics > "$out/build.json" || return 1
  list=$(jq -r 'select(.profile.test and .executable) | [.manifest_path, .executable] | @tsv' "$out/build.json" | tr -d '\r')
  [[ -n $list ]] || { echo "没有编出测试程序"; return 1; }
  while IFS=$'\t' read -r manifest exe; do
    dir=$(cygpath -u "$manifest")
    (cd "${dir%/*}" && "$(cygpath -u "$exe")") > "$out/$i" 2>&1 &
    pids+=($!) names+=("$(basename "$exe")") i=$((i + 1))
  done <<< "$list"
  for i in "${!pids[@]}"; do
    if ! wait "${pids[i]}"; then failed=1; echo "::error::测试失败：${names[i]}"; cat "$out/$i"; fi
  done
  cat "$out"/[0-9]* | sed -n '/^test result: ok. 0 passed/d; /^test /p'
  return $failed
}

job_lint() {
  # 本机没有工具链的人可以用 git apply 套用这个补丁修格式。
  local failed=0
  cargo fmt --all
  git diff --exit-code --output=fmt.patch || { failed=1; echo "::error::格式不对，补丁在 fmt.patch"; }
  cargo clippy --workspace --all-targets --features sample -- -D warnings || failed=1
  return $failed
}

job_test() {
  run_tests --workspace --tests --features sample
}

# 一个插件都不带。
job_bare() {
  local failed=0
  cargo clippy --no-default-features --all-targets -- -D warnings || failed=1
  run_tests --no-default-features --test flow || failed=1
  return $failed
}

# 慢的检查：默认插件逐个去掉，再跑文档测试。
job_rest() {
  local all left kept failed=0
  all=$(cargo metadata --no-deps --format-version 1 |
    jq -r '.packages[] | select(.name == "elainahub") | .features.default[]' | tr -d '\r')
  for left in $all; do
    kept=$(tr ' ' '\n' <<< "$all" | sed "/^$left$/d" | paste -sd,)
    echo "::group::没有 $left"
    cargo clippy --no-default-features --features "$kept" --all-targets -- -D warnings || failed=1
    echo "::endgroup::"
  done
  cargo test --workspace --doc --features sample || failed=1
  return $failed
}

"$1"

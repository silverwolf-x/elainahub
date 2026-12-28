# 检查、测试和发布构建。用法：check.sh restore，再 check.sh job_名字，最后 check.sh save。
# target/ 连同增量数据跨运行复用。cargo 按修改时间判断要不要重编，而检出的文件时间都是现在，
# 所以存缓存时记下每个文件的 git 哈希，恢复后把没变的文件和目录改回很早的时间。
set -euo pipefail

seen=target/seen.txt
rust=/d/rust
# 推送分支的运行存缓存（saving）。它和发往 main 的 PR 取最新的依赖和工具链（fresh），合并后的推送不会冒出 PR 里没见过的检查结果。
# 其他运行沿用缓存里的，编译结果才接得上。
saving=
if [[ $GITHUB_EVENT_NAME == push && $GITHUB_REF != refs/tags/* ]]; then saving=1; fi
fresh=$saving
if [[ $GITHUB_BASE_REF == main ]]; then fresh=1; fi

# 这些一变，依赖就可能要重编。
inputs() {
  rustc -vV
  cat Cargo.lock
  git ls-tree -r HEAD | grep -E $'\t(.*Cargo\\.toml|\\.cargo/.*|\\.github/(workflows/build\\.yml|scripts/check\\.sh))$'
}

# 工具链在 C 盘，第一次读要十几秒，比编译还慢。所以单独存一份缓存，恢复到 D 盘。
# 推送分支和发往 main 的 PR 看 stable 换了没有，其他触发直接用缓存里的。
toolchain() {
  local home installed
  home=$(cygpath -u "$USERPROFILE")/.rustup
  installed=$home/update-hashes/stable-x86_64-pc-windows-msvc
  if [[ -f $rust/installed ]]; then PATH=$rust/bin:$PATH; fi
  if [[ -n $fresh || ! -f $rust/installed ]]; then
    bash .github/scripts/toolchain.sh
    if ! cmp "$installed" "$rust/installed"; then
      rm -rf "$rust"
      mkdir -p "$rust/lib/rustlib"
      # 预装的还有别的平台的标准库，用不上。
      cp -r "$home/toolchains/stable-x86_64-pc-windows-msvc/bin" "$rust"
      cp -r "$home/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc" "$rust/lib/rustlib"
      cp "$installed" "$rust/installed"
      PATH=$rust/bin:$PATH
      hash -r
    fi
  fi
  cygpath -w "$rust/bin" >> "$GITHUB_PATH"
  echo "toolchain=$(< "$rust/installed")" >> "$GITHUB_OUTPUT"
}

restore() {
  toolchain
  if [[ -f $seen ]]; then
    cp target/Cargo.lock Cargo.lock
    git ls-tree -rt HEAD | grep -Fxf "$seen" | cut -f2 | xargs -d '\n' touch -c -d 2000-01-01
  fi
  # 依赖版本不锁：推送 next、main 和发往 main 的 PR 取最新。
  if [[ -n $fresh || ! -f $seen ]]; then cargo generate-lockfile; fi
  if [[ -f $seen ]] && inputs | cmp - target/inputs.txt; then return; fi
  echo "没有缓存，或者工具链、依赖、构建参数变了，依赖可能要重编"
  # 缓存里的源码不全，删掉后 cargo 会从 registry/cache 重新解开。
  rm -rf "$CARGO_HOME/registry/src"
  # 推送时从头编译，存下的缓存里才没有旧版本的产物。其他触发能接多少接多少。
  if [[ -n $saving ]]; then rm -rf target; fi
}

# 全部依赖的清单和目标。
packages() {
  cargo metadata --format-version 1 --all-features --filter-platform x86_64-pc-windows-msvc "$@"
}

# 依赖已经编译好，cargo 以后只读它们的 Cargo.toml，并看每个目标的入口文件在不在。其余源码不进缓存，要重编时从 registry/cache 解开。
# 入口文件照 cargo 自己列的留，删完再读一遍，构建要用的部分和删之前不一样就失败，不存坏的缓存。
trim_sources() {
  local tmp used='.packages[] | {id, manifest_path, targets, features, dependencies}'
  tmp=$(mktemp -d)
  packages > "$tmp/before.json"
  jq -r '.packages[] | select(.source) | (.manifest_path | ., sub("Cargo\\.toml$"; ".cargo-ok")), .targets[].src_path
    | gsub("\\\\"; "/") | split("/registry/src/")[1]' "$tmp/before.json" | tr -d '\r' | LC_ALL=C sort -u > "$tmp/keep"
  [[ -s $tmp/keep ]] || { echo "::error::没有列出依赖的入口文件"; return 1; }
  (
    cd "$CARGO_HOME/registry/src"
    find . -type f -printf '%P\n' | LC_ALL=C sort | LC_ALL=C comm -23 - "$tmp/keep" | xargs -r -d '\n' rm -f
    find . -mindepth 1 -type d -empty -delete
  )
  packages --offline > "$tmp/after.json"
  # readme 这类字段是 cargo 看文件在不在填的，删了自然会变，不比。
  jq -S "$used" "$tmp/before.json" > "$tmp/before"
  jq -S "$used" "$tmp/after.json" > "$tmp/after"
  if ! diff "$tmp/before" "$tmp/after" > "$tmp/diff"; then
    head -n 20 "$tmp/diff"
    echo "::error::删掉依赖的源码后，cargo 读到的和之前不一样，不存这份缓存"
    return 1
  fi
}

save() {
  git ls-tree -rt HEAD > "$seen"
  inputs > target/inputs.txt
  cp Cargo.lock target/Cargo.lock
  trim_sources
  find target -name '*.pdb' -delete
}

# 存缓存的那次已经全部通过。从那以后只改了页面或文档时，Rust 的检查和测试结果不会变，不用重跑。
# 推送分支时不跳过：跳过就没有重编，存下的产物会和源码对不上。
only_page() {
  local changed
  [[ -z $saving && -f $seen ]] && inputs | cmp -s - target/inputs.txt || return 1
  changed=$({ grep ' blob ' "$seen"; git ls-tree -r HEAD; } | sort | uniq -u | cut -f2 | sort -u)
  if grep -qvE '^(src/ui|docs|installer)/|\.md$' <<< "$changed"; then return 1; fi
  echo "和上次通过的比，只改了页面或文档，跳过：" $changed
}

# 编译一次，所有测试程序同时跑。工作目录和 cargo test 一样，是各自的包目录。
run_tests() {
  local list out failed=0 i=0 manifest exe
  local -a pids=() names=()
  out=$(mktemp -d)
  cargo test "$@" --no-run --message-format=json-render-diagnostics > "$out/build.json" || return 1
  # 反斜杠在这里一次换完。每个程序单独调 cygpath 要多花两秒。
  list=$(jq -r 'select(.profile.test and .executable) | [.manifest_path, .executable] | map(gsub("\\\\"; "/")) | join("|")' "$out/build.json" | tr -d '\r')
  [[ -n $list ]] || { echo "没有编出测试程序"; return 1; }
  while IFS='|' read -r manifest exe; do
    (cd "${manifest%/*}" && "$exe") > "$out/$i" 2>&1 &
    pids+=($!) names+=("${exe##*/}") i=$((i + 1))
  done <<< "$list"
  for i in "${!pids[@]}"; do
    if ! wait "${pids[i]}"; then failed=1; echo "::error::测试失败：${names[i]}"; cat "$out/$i"; fi
  done
  cat "$out"/[0-9]* | sed -n '/^test result: ok. 0 passed/d; /^test /p'
  return $failed
}

# 除了库的单元测试以外的全部目标。
targets=(--lib --bins --examples --test '*')

job_lint() {
  if only_page; then return; fi
  # 本机没有工具链的人可以用 git apply 套用这个补丁修格式。
  local failed=0
  cargo fmt --all
  git diff --exit-code --output=fmt.patch || { failed=1; echo "::error::格式不对，补丁在 fmt.patch"; }
  # 这些目标在清单里写了 test = false，里面的单元测试不会跑，也不会报错。
  if git grep -nE '#\[(cfg\(test|(tokio::)?test)' -- 'plugins/*/src/*' 'sdk/src/*' src/main.rs; then
    failed=1
    echo "::error::上面的单元测试不会跑。先删掉它的 Cargo.toml 里的 test = false，再删掉这条检查里的路径"
  fi
  cargo clippy --workspace --all-targets --features sample -- -D warnings || failed=1
  # 一个插件都不带。库里的单元测试上面查过了，不再编一遍。
  cargo clippy --no-default-features "${targets[@]}" -- -D warnings || failed=1
  return $failed
}

# 先编译好，程序就能在跑测试的同时上传。传上去的是便携版，解开就能试用。
build_test() {
  if only_page; then
    cargo build --workspace --bins --features sample
  else
    cargo test --workspace --tests --features sample --no-run
  fi
  mkdir -p dist/debug
  cp target/debug/elainahub.exe LICENSE README.md THIRD_PARTY_NOTICES.md dist/debug/
  touch dist/debug/portable.txt
}

job_test() {
  if only_page; then return; fi
  for n in 1 2 3 4 5; do run_tests --workspace --tests --features sample || return 1; done
  for t in plugin flow config; do cargo test --features sample --test $t -- --nocapture 2>&1 | tail -n 150; done
  # 文档测试只在完整运行里跑。
  if [[ $FULL == true ]]; then cargo test --workspace --doc --features sample; fi
}

# 一个插件都不带，照样能转发。
job_bare() {
  if only_page; then return; fi
  run_tests --no-default-features --test flow
}

# 默认插件逐个去掉。组合分给几台机器，参数是“第几台/共几台”。每种组合只编译一次，不用增量。
job_rest() {
  local all left kept failed=0
  export CARGO_INCREMENTAL=0
  all=$(cargo metadata --no-deps --format-version 1 |
    jq -r '.packages[] | select(.name == "elainahub") | .features.default[]' | tr -d '\r')
  for left in $(awk -v n="${1#*/}" -v i="${1%/*}" 'NR % n == i % n' <<< "$all"); do
    kept=$(tr ' ' '\n' <<< "$all" | sed "/^$left$/d" | paste -sd,)
    echo "::group::没有 $left"
    cargo clippy --no-default-features --features "$kept" "${targets[@]}" -- -D warnings || failed=1
    echo "::endgroup::"
  done
  return $failed
}

# LTO 由工作流给。thin：进 main 之前。fat：发布，参数全按 Cargo.toml。
release() {
  if [[ $LTO == thin ]]; then export CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16; fi
  # 增量编译和 LTO 不能同时用。用户拿到的程序用系统自带的链接器。
  export CARGO_INCREMENTAL=0
  unset CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
  cargo build --release "$@"
}

job_exe() {
  release --bin elainahub
}

# 压测程序只用标准库，直接用 rustc 编，测的是现成的主程序。参数是 elainahub.exe 的路径。
job_bench() {
  rustc --edition 2024 -O -D warnings examples/bench.rs -o "$RUNNER_TEMP/bench.exe"
  "$RUNNER_TEMP/bench.exe" "$1" --quick | tee -a "$GITHUB_STEP_SUMMARY"
}

# 清单里平时不写 cdylib，否则编译主程序时每个插件都会多链接一个 DLL。
job_dll() {
  local dir id
  sed -i '/^\[lib\]$/a crate-type = ["cdylib"]' plugins/*/Cargo.toml
  release --workspace --exclude elainahub --exclude elaina-plugin --features dll
  git checkout -q plugins
  mkdir -p dist/plugins
  for dir in plugins/*/; do
    id=${dir#plugins/} id=${id%/}
    cp "target/release/${id//-/_}.dll" "dist/plugins/$id.dll"
  done
}

"$@"

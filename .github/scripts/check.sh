# 检查、测试和发布构建。用法：check.sh restore，再 check.sh job_名字，最后 check.sh save。
# target/ 连同增量数据跨运行复用。cargo 按修改时间判断要不要重编，而检出的文件时间都是现在，
# 所以存缓存时记下每个文件的 git 哈希，恢复后把没变的文件和目录改回很早的时间。
set -euo pipefail

seen=target/seen.txt
rust=/d/rust
# 只有 REFRESH 的运行（每天一次，或手动）取最新的工具链和依赖，并存缓存。其他运行沿用缓存里的，编译结果才接得上。
refresh=
if [[ $REFRESH == true ]]; then refresh=1; fi

# 这些一变，依赖就可能要重编。脚本里只算带编译参数的行，改别的不影响。
inputs() {
  rustc -vV
  cat Cargo.lock
  git ls-tree -r HEAD | grep -E $'\t(.*Cargo\\.toml|\\.cargo/.*)$'
  env | grep -E '^(CARGO_(BUILD|INCREMENTAL|PROFILE|TARGET)|RUSTFLAGS)' | LC_ALL=C sort
  grep -E '^[^#]*(cargo |CARGO_[A-Z]|run_tests |targets=|link-arg)' .github/scripts/check.sh
}

# 工具链在 C 盘，第一次读要十几秒，比编译还慢。所以单独存一份缓存，恢复到 D 盘。
# 只有 REFRESH 的运行看 stable 换了没有，其他触发直接用缓存里的。
toolchain() {
  local home installed
  home=$(cygpath -u "$USERPROFILE")/.rustup
  installed=$home/update-hashes/stable-x86_64-pc-windows-msvc
  if [[ -f $rust/installed ]]; then PATH=$rust/bin:$PATH; fi
  if [[ -n $refresh || ! -f $rust/installed ]]; then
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
  echo "tree=$(git rev-parse 'HEAD^{tree}')" >> "$GITHUB_OUTPUT"
  # 要存缓存的从头编译，里面才没有旧版本的产物，增量数据和 ltocache 也不会越积越多。
  if [[ -n $refresh ]]; then
    rm -rf target "$CARGO_HOME/registry/src"
    cargo generate-lockfile
    return
  fi
  if [[ -f $seen ]]; then
    cp target/Cargo.lock Cargo.lock
    git ls-tree -rt HEAD | grep -Fxf "$seen" | cut -f2 | xargs -d '\n' touch -c -d 2000-01-01
    # 依赖沿用缓存里的版本，Cargo.toml 里新加的由 cargo 补进 Cargo.lock。
    if inputs | cmp - target/inputs.txt; then return; fi
  else
    cargo generate-lockfile
  fi
  echo "没有缓存，或者工具链、依赖、构建参数变了，依赖可能要重编"
  # 缓存里的源码不全，删掉后 cargo 会从 registry/cache 重新解开。
  rm -rf "$CARGO_HOME/registry/src"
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
# 要存缓存时不跳过：跳过就没有重编，存下的产物会和源码对不上。
only_page() {
  local changed
  [[ -z $refresh && -f $seen ]] && inputs | cmp -s - target/inputs.txt || return 1
  changed=$({ grep ' blob ' "$seen"; git ls-tree -r HEAD; } | sort | uniq -u | cut -f2 | sort -u)
  if grep -qvE '^(src/ui|docs|installer)/|\.md$' <<< "$changed"; then return 1; fi
  echo "和上次通过的比，只改了页面或文档，跳过：" $changed
}

# 编译一次，每个测试各占一个进程，全部同时跑：有的会改环境变量，有的会把自己再启动一遍然后强杀。
# 第一个参数是名字的正则，其余给 cargo。跑过的名字留在 ran 里。工作目录和 cargo test 一样，是各自的包目录。
ran=()
run_tests() {
  local only=$1 out list tests manifest exe name i failed=0
  local -a pids=()
  shift
  mkdir -p target/tmp
  out=$(mktemp -d)
  cargo test "$@" --no-run --message-format=json-render-diagnostics > "$out/build.json" || return 1
  # 反斜杠在这里一次换完。每个程序单独调 cygpath 要多花两秒。
  list=$(jq -r 'select(.profile.test and .executable) | [.manifest_path, .executable] | map(gsub("\\\\"; "/")) | join("|")' "$out/build.json" | tr -d '\r')
  [[ -n $list ]] || { echo "::error::没有编出测试程序"; return 1; }
  while IFS='|' read -r manifest exe; do
    tests=$("$exe" --list | tr -d '\r' | sed -n 's/: test$//p' | grep -E "$only") || { echo "::error::${exe##*/} 没有列出测试"; return 1; }
    while read -r name; do
      (cd "${manifest%/*}" && exec "$exe" --exact "$name") > "$out/${#ran[@]}" 2>&1 &
      pids+=($!) ran+=("$name")
    done <<< "$tests"
  done <<< "$list"
  for i in "${!pids[@]}"; do
    if wait "${pids[i]}" && grep '^test result: ok. 1 passed' "$out/$i" > "$out/passed"; then
      echo "通过 ${ran[i]}，$(sed 's/.*finished in //' "$out/passed")"
    else
      failed=1; echo "::error::测试失败：${ran[i]}"; cat "$out/$i"
    fi
  done
  echo "跑了 ${#ran[@]} 个测试"
  return $failed
}

# 源码里全部测试的函数名。
tests_in_source() {
  git ls-files '*.rs' | xargs -d '\n' awk '
    FNR == 1 { found = 0 }
    /^[ \t]*#\[(tokio::)?test[](]/ { found = 1 }
    found && match($0, /fn [A-Za-z0-9_]+/) { print substr($0, RSTART + 3, RLENGTH - 3); found = 0 }' | LC_ALL=C sort
}

# tests/ 里的测试并在库的测试程序里（见 src/lib.rs 末尾），本仓库的代码只编一遍，只链接一个程序。
test_targets=(--workspace --lib --test consistency --features sample)
# clippy 查的目标。库里的测试由 --all-targets 那一遍查。
targets=(--lib --bins --examples)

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

build_test() {
  if only_page; then return; fi
  cargo test "${test_targets[@]}" --no-run
  # tests/plugin.rs 要用这个 DLL。参数和它里面的一样，它再编时什么都不用做。
  cargo rustc -p sample --features dll,elaina-plugin/clock,serde_json/raw_value --crate-type cdylib
}

job_test() {
  local differ
  if only_page; then return; fi
  run_tests . "${test_targets[@]}" || return 1
  differ=$(LC_ALL=C comm -3 <(tests_in_source) <(printf '%s\n' "${ran[@]##*::}" | LC_ALL=C sort))
  if [[ -n $differ ]]; then echo "::error::源码里的测试和跑过的对不上：" $differ; return 1; fi
}

# 给人试用的便携版，不优化，插件和发布的一样。
job_trial() {
  cargo build --bin elainahub
  mkdir -p dist/debug
  cp target/debug/elainahub.exe LICENSE README.md THIRD_PARTY_NOTICES.md dist/debug/
  touch dist/debug/portable.txt
}

# 一个插件都不带，照样能转发。
job_bare() {
  if only_page; then return; fi
  run_tests '^it::flow::' --no-default-features --lib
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

# 主程序只有这一种编法：测的、压测的、发布的是同一份。
# 跨 crate 的优化由 rust-lld 在链接时做，结果按模块存在 target/ltocache，没变的模块不重做。
# 依赖各编成一个单元。本仓库的 crate 分成 256 个，开增量，改一处只重编那几个。
# import-instr-limit 是跨模块内联的上限。默认 100，改一个常用的小函数要重做几百个模块。
job_exe() {
  export CARGO_INCREMENTAL=1 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=rust-lld
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-Ctarget-feature=+crt-static -Clinker-plugin-lto"
  cargo rustc --release --bin elainahub --target x86_64-pc-windows-msvc --config 'profile.release.package."*".codegen-units=1' -- \
    "-Clink-arg=-lldltocache:$(cygpath -m "$PWD")/target/ltocache" -Clink-arg=-opt:lldlto=3 -Clink-arg=-opt:lldltojobs=all \
    -Clink-arg=-mllvm:-import-instr-limit=30
}

# 压测程序只用标准库，直接用 rustc 编，测的是现成的主程序。参数是 elainahub.exe 的路径。
job_bench() {
  rustc --edition 2024 -O -D warnings examples/bench.rs -o "$RUNNER_TEMP/bench.exe"
  "$RUNNER_TEMP/bench.exe" "$1" --quick | tee -a "$GITHUB_STEP_SUMMARY"
}

# 插件 DLL 按 Cargo.toml 的 [profile.release] 编，用系统自带的链接器。增量编译和 fat LTO 不能同时用。
# 单独一个目录：和主程序的编译参数不同，放在一起会互相顶掉。
# 清单里平时不写 cdylib，否则编译主程序时每个插件都会多链接一个 DLL。
job_dll() {
  local dir id
  export CARGO_INCREMENTAL=0
  unset CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
  sed -i '/^\[lib\]$/a crate-type = ["cdylib"]' plugins/*/Cargo.toml
  cargo build --release --target-dir target/dll --workspace --exclude elainahub --exclude elaina-plugin --features dll
  git checkout -q plugins
  mkdir -p dist/plugins
  for dir in plugins/*/; do
    id=${dir#plugins/} id=${id%/}
    cp "target/dll/release/${id//-/_}.dll" "dist/plugins/$id.dll"
  done
}

"$@"

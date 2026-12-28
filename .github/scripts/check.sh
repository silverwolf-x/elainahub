# 编译和打包，由 ci.yml 调用。先 check.sh restore，再 check.sh job_名字，main 上最后 check.sh save。
# target/ 连同增量数据跨运行复用。cargo 按修改时间判断要不要重编，而检出的文件时间都是现在，
# 所以存缓存时记下每个文件的 git 哈希，恢复后把没变的文件和目录改回很早的时间。
set -euo pipefail

seen=target/seen.txt
# 编译环境：工具链、Cargo.lock 和这一套的编号 deps。只有 REFRESH 的运行（手动）换它，其他运行都用缓存里的这一套。
rust=/d/rust
refresh=
if [[ $REFRESH == true ]]; then refresh=1; fi
# 这次要存缓存：main 上的运行接着旧的编，REFRESH 从头编。
keep=
if [[ $SAVE == true ]]; then keep=1; fi

# 这些一变，依赖就可能要重编。脚本里只算带编译参数的行，改别的不影响。
inputs() {
  rustc -vV
  cat Cargo.lock
  git ls-tree -r HEAD | grep -E $'\t(.*Cargo\\.toml|\\.cargo/.*)$'
  env | grep -E '^(CARGO_(BUILD|INCREMENTAL|PROFILE|TARGET)|RUSTFLAGS)' | LC_ALL=C sort
  grep -E '^[^#]*(cargo |CARGO_[A-Z]|link-arg)' .github/scripts/check.sh
}

# 工具链在 C 盘，第一次读要十几秒，比编译还慢。所以单独存一份缓存，恢复到 D 盘。
toolchain() {
  local home installed
  home=$(cygpath -u "$USERPROFILE")/.rustup
  installed=$home/update-hashes/stable-x86_64-pc-windows-msvc
  if [[ -f $rust/installed ]]; then PATH=$rust/bin:$PATH; fi
  if [[ -n $refresh || ! -f $rust/installed ]]; then
    bash .github/scripts/toolchain.sh
    rm -f "$rust/Cargo.lock" "$rust/deps"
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
}

# 依赖的版本。编译结果和编译环境是同一套时用编译结果里的，它带着后来新加的依赖。
# 两边都没有编号的是改流程之前存的缓存，它们也是同一套。
lockfile() {
  local ours='' theirs=''
  if [[ -f $rust/deps ]]; then ours=$(< "$rust/deps"); fi
  if [[ -f target/deps ]]; then theirs=$(< target/deps); fi
  if [[ -f target/Cargo.lock && $ours == "$theirs" ]]; then
    cp target/Cargo.lock Cargo.lock
  elif [[ -f $rust/Cargo.lock ]]; then
    cp "$rust/Cargo.lock" Cargo.lock
  else
    cargo generate-lockfile
    cp Cargo.lock "$rust/Cargo.lock"
    echo "$GITHUB_RUN_ID" > "$rust/deps"
  fi
}

restore() {
  local size
  toolchain
  # 换依赖时从头编，不用上一套的任何东西。
  if [[ -n $refresh ]]; then
    rm -rf target
  elif [[ ! -f $seen ]]; then
    echo "::warning::没有编译缓存，这次从头编，要几分钟"
    echo "没有编译缓存，这次从头编。main 上的运行通过后就又有了，也可以手动跑：gh workflow run ci.yml --ref main" >> "$GITHUB_STEP_SUMMARY"
  fi
  lockfile
  # 一次次接着编，旧产物会越积越多。比从头编那次大出一半，就再从头编一次，依赖版本不变。
  if [[ -n $keep && -f target/size.txt ]]; then
    size=$(du -sm target | cut -f1)
    echo "target/ 现在 $size MB，从头编那次是 $(< target/size.txt) MB"
    if ((size * 2 > $(< target/size.txt) * 3)); then rm -rf target; fi
  fi
  if [[ -f $seen ]]; then
    git ls-tree -rt HEAD | grep -Fxf "$seen" | cut -f2 | xargs -d '\n' touch -c -d 2000-01-01
    if inputs | cmp - target/inputs.txt; then return; fi
  fi
  echo "从头编，或者工具链、依赖、构建参数变了，依赖可能要重编"
  # 缓存里的源码不全，删掉后 cargo 会从 registry/cache 重新解开。
  rm -rf "$CARGO_HOME/registry/src"
}

# 缓存只留 PR 编译用得到的：发布版、插件 DLL 和以前 clippy 的产物都删掉。
drop_unused() {
  if [[ -d target/x86_64-pc-windows-msvc || -d target/dll || -d target/ltocache ]]; then
    rm -rf target/x86_64-pc-windows-msvc target/dll target/ltocache target/size.txt
  fi
  # clippy 只留下 .rmeta，旁边没有同名的 .rlib。
  find target/debug/deps -name 'lib*.rmeta' -printf '%f\n' | sed 's/\.rmeta$//' | LC_ALL=C sort > target/rmeta.txt
  find target/debug/deps -name 'lib*.rlib' -printf '%f\n' | sed 's/\.rlib$//' | LC_ALL=C sort > target/rlib.txt
  LC_ALL=C comm -23 target/rmeta.txt target/rlib.txt | sed 's|.*|target/debug/deps/&.rmeta|' | xargs -r -d '\n' rm -f
  rm target/rmeta.txt target/rlib.txt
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
  drop_unused
  git ls-tree -rt HEAD > "$seen"
  inputs > target/inputs.txt
  cp Cargo.lock target/Cargo.lock
  # 旧流程存的工具链没有编号，在这里补上。
  if [[ ! -f $rust/deps ]]; then
    cp Cargo.lock "$rust/Cargo.lock"
    echo "$GITHUB_RUN_ID" > "$rust/deps"
  fi
  cp "$rust/deps" target/deps
  echo "deps=$(< "$rust/deps")" >> "$GITHUB_OUTPUT"
  trim_sources
  find target -name '*.pdb' -delete
  if [[ ! -f target/size.txt ]]; then du -sm target | cut -f1 > target/size.txt; fi
}

# tests/ 里的测试并在库的测试程序里（见 src/lib.rs 末尾），本仓库的代码只编一遍，只链接一个程序。
# 线上只编译。编好的东西放进 dist/build，由 .github/scripts/test-local.mjs 在本机下载来测。
job_build() {
  local root
  # 这些目标在清单里写了 test = false，里面的单元测试不会编，也不会报错。
  if git grep -nE '#\[(cfg\(test|(tokio::)?test)' -- 'plugins/*/src/*' 'sdk/src/*' src/main.rs; then
    echo "::error::上面的单元测试不会跑。先删掉它的 Cargo.toml 里的 test = false，再删掉这条检查里的路径"
    return 1
  fi
  mkdir -p dist/build
  cargo test --workspace --tests --features sample --no-run --message-format=json-render-diagnostics > dist/build.json
  # tests/plugin.rs 要用这个 DLL。
  cargo rustc -p sample --features dll,elaina-plugin/clock,serde_json/raw_value --crate-type cdylib
  cargo build --bin elainahub
  root=$(cygpath -m "$PWD")
  # 每个测试程序和它的包目录（测试时的工作目录）。
  jq -s --arg root "$root" '[.[] | select(.profile.test and .executable)
    | {file: (.executable | gsub("\\\\"; "/") | split("/") | last),
       dir: (.manifest_path | gsub("\\\\"; "/") | sub("/Cargo\\.toml$"; "") | ltrimstr($root) | ltrimstr("/"))}]' \
    dist/build.json > dist/build/tests.json
  jq -e 'length > 0' dist/build/tests.json > /dev/null || { echo "::error::没有编出测试程序"; return 1; }
  jq -r 'select(.profile.test and .executable) | .executable | gsub("\\\\"; "/")' dist/build.json | tr -d '\r' |
    xargs -d '\n' cp -t dist/build
  cp target/debug/sample.dll target/debug/elainahub.exe LICENSE README.md THIRD_PARTY_NOTICES.md dist/build/
  touch dist/build/portable.txt
}

# 发布用的主程序只有这一种编法。
# 跨 crate 的优化由 rust-lld 在链接时做，结果按模块存在 target/ltocache，没变的模块不重做。
# 依赖各编成一个单元。本仓库的 crate 分成 256 个，开增量，改一处只重编那几个。
# ltocache 超过 300 MB 就删最久没用的。
# import-instr-limit 是跨模块内联的上限。默认 100，改一个常用的小函数要重做几百个模块。
job_exe() {
  # 缓存里依赖的源码只剩入口文件，发布版要从头编它们，先删掉，让 cargo 从 registry/cache 重新解开。
  rm -rf "$CARGO_HOME/registry/src"
  export CARGO_INCREMENTAL=1 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=rust-lld
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-Ctarget-feature=+crt-static -Clinker-plugin-lto"
  cargo rustc --release --bin elainahub --target x86_64-pc-windows-msvc --config 'profile.release.package."*".codegen-units=1' -- \
    "-Clink-arg=-lldltocache:$(cygpath -m "$PWD")/target/ltocache" -Clink-arg=-lldltocachepolicy:prune_interval=0s:cache_size_bytes=300m \
    -Clink-arg=-opt:lldlto=3 -Clink-arg=-opt:lldltojobs=all -Clink-arg=-mllvm:-import-instr-limit=30
}

# 插件 DLL 按 Cargo.toml 的 [profile.release] 编，用系统自带的链接器。增量编译和 fat LTO 不能同时用。
# 单独一个目录：和主程序的编译参数不同，放在一起会互相顶掉。
# 清单里平时不写 cdylib，否则编译主程序时每个插件都会多链接一个 DLL。
job_dll() {
  local id
  local -a ids=() pick=()
  export CARGO_INCREMENTAL=0
  unset CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
  # 只编随安装包和便携版发的外部插件：有特性、又没写进 default 的。dist/external.txt 里是名单。
  mapfile -t ids < dist/external.txt
  for id in "${ids[@]}"; do pick+=(-p "$id"); done
  sed -i '/^\[lib\]$/a crate-type = ["cdylib"]' plugins/*/Cargo.toml
  cargo build --release --target-dir target/dll "${pick[@]}" --features dll
  git checkout -q plugins
  mkdir -p dist/app/data/plugins
  for id in "${ids[@]}"; do cp "target/dll/release/${id//-/_}.dll" "dist/app/data/plugins/$id.dll"; done
}

"$@"

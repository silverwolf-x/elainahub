# 编译命令，由 ci.yml 和 check.yml 调用：check.sh job_名字。工具链和依赖缓存由公用动作管。
set -euo pipefail

# job_build 和 job_check 共用：编哪个平台、哪些目标和特性。
TARGET=x86_64-pc-windows-gnullvm
WORKSPACE=(--locked --target $TARGET --workspace --tests --keep-going --features sample,sample/dll,notify)

# 本仓库的 crate 用多线程的编译前端，线程数等于核数。-Zthreads 还没转正，靠 RUSTC_BOOTSTRAP=1 打开。
# 只在 rustc 自己的进程里设，依赖和它们的构建脚本看不到。cargo 探测编译器时没有 CARGO_CRATE_NAME，原样放行。
# 编译器更新后出问题，删掉这个函数和两处调用就恢复。
parallel_frontend() {
  mkdir -p dist
  cat > dist/rustc-wrapper <<'EOF'
#!/bin/sh
[ -z "$CARGO_CRATE_NAME" ] || exec env RUSTC_BOOTSTRAP=1 "$@" -Zthreads=0
exec "$@"
EOF
  chmod +x dist/rustc-wrapper
  export RUSTC_WORKSPACE_WRAPPER=$PWD/dist/rustc-wrapper
}

# 增量数据单独存取，放在 target 外面，见工作流。
link_incremental() {
  mkdir -p ~/incremental target/$TARGET/debug
  rm -rf target/$TARGET/debug/incremental
  ln -s ~/incremental target/$TARGET/debug/incremental
}

# check.yml 用：只做语法、类型和借用检查，不生成代码、不链接。
job_check() {
  # 版本号只要能编过。固定值不用完整历史，也不让增量数据每次作废。
  export ELAINA_VERSION=0.0.0-check
  link_incremental
  parallel_frontend
  # 报错印在日志里，同时标到 GitHub 页面的文件和行上。同一处在主目标和测试目标各报一次，只留一份。
  cargo check "${WORKSPACE[@]}" --message-format=json-diagnostic-rendered-ansi |
    jq -rs '
      def esc: gsub("%"; "%25") | gsub("\r"; "%0D") | gsub("\n"; "%0A");
      [.[] | select(.reason == "compiler-message") | .message | select(.level == "error" or .level == "warning")]
      | unique_by(.rendered)[]
      | .rendered,
        (.message as $text | .spans[] | select(.is_primary)
          | "::error file=\(.file_name),line=\(.line_start),col=\(.column_start)::\($text | esc)")'
}

# 版本号只在这里算，规则见 docs/agents/release.md。参数是要编的提交。
# 基础版本取工作区的 Cargo.toml：和最近的标签相同就补丁号加一。
version() {
  local desc rest hash count tag cargo
  desc=$(git describe --tags --long --abbrev=7 --match 'v*' --exclude '*-*' "$1") ||
    { echo "::error::从 $1 往前找不到 v* 标签，算不出版本号。检出要带完整历史和标签" >&2; return 1; }
  hash=${desc##*-g} rest=${desc%-g*}
  count=${rest##*-} tag=${rest%-*}
  tag=${tag#v}
  if [ "$count" = 0 ]; then echo "$tag"; return; fi
  cargo=$(sed -n '/^\[package\]/,/^\[features\]/s/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml)
  [[ $tag =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $cargo =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
    { echo "::error::标签 v$tag 或 Cargo.toml 的版本 '$cargo' 不是 x.y.z" >&2; return 1; }
  [ "$(printf '%s\n' "$tag" "$cargo" | sort -V | tail -n 1)" = "$cargo" ] ||
    { echo "::error::Cargo.toml 的版本 $cargo 比标签 v$tag 旧" >&2; return 1; }
  if [ "$cargo" = "$tag" ]; then cargo=${tag%.*}.$((${tag##*.} + 1)); fi
  echo "$cargo-dev.$count+g$hash"
}

# build.rs 读 ELAINA_VERSION。PR 检出的是临时合并提交，HEAD_SHA 是分支自己的提交。
export_version() {
  # 标签构建直接用标签名，beta 的后缀才带得进程序。
  if [ "${GITHUB_REF_TYPE:-}" = tag ]; then ELAINA_VERSION=${GITHUB_REF_NAME#v}; else ELAINA_VERSION=$(version "${HEAD_SHA:-HEAD}"); fi
  export ELAINA_VERSION
  echo "版本 $ELAINA_VERSION"
}

# 发版标签的检查。参数是 Cargo.toml 的版本；通过就打印给 GITHUB_OUTPUT 的两行。
job_tag() {
  local tag=${GITHUB_REF_NAME#v} branch=main pre=false
  if [[ $tag =~ ^(.*)-beta\.[1-9][0-9]*$ ]]; then tag=${BASH_REMATCH[1]} branch=dev pre=true; fi
  [[ $GITHUB_REF_NAME == v* && $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $tag == "$1" ]] ||
    { echo "::error::标签是 $GITHUB_REF_NAME，Cargo.toml 里是 $1。只认 v$1 和 v$1-beta.N" >&2; return 1; }
  git merge-base --is-ancestor HEAD "origin/$branch" ||
    { echo "::error::$GITHUB_REF_NAME 的提交不在 origin/$branch 里" >&2; return 1; }
  printf 'version=%s\nprerelease=%s\n' "${GITHUB_REF_NAME#v}" "$pre"
}

# tests/ 编成一个测试程序（见 tests/main.rs），主库只编一遍。
# 线上只编译。dist/build 是组包器使用的 Rust 组件。
job_build() {
  # 符号表占 exe 的近一半，去掉后链接、上传和下载都快。代价是调用栈里没有函数名，panic 的文件和行号还在。
  export CARGO_PROFILE_DEV_STRIP=symbols
  export_version
  # 这些目标在清单里写了 test = false，里面的单元测试不会编，也不会报错。
  if git grep -nE '#\[(cfg\(test|(tokio::)?test)' -- 'crates/*/src/*' 'plugins/*/src/*' 'sdk/src/*' 'src/*'; then
    echo "::error::上面的单元测试不会跑。先删掉它的 Cargo.toml 里的 test = false，再删掉这条检查里的路径"
    return 1
  elif [ "$?" -ne 1 ]; then
    return 1
  fi
  mkdir -p dist/build
  link_incremental
  parallel_frontend
  # 默认不开的插件也要编进来，否则到打包时才发现编不过。集成测试会顺带编出 elainahub.exe。
  # tests/plugin.rs 要用 sample.dll，在这里一起编。单独编一次，特性组合不同，几个依赖要重编。
  local failed=0
  cargo build "${WORKSPACE[@]}" --timings --message-format=json-render-diagnostics > dist/build.json || failed=$?
  # 成败都把耗时报告里最慢的 20 个单元印在日志里：编译失败、或后面的步骤失败时，不传产物。
  sed -n '/^const UNIT_DATA = /,/^\];$/p' target/cargo-timings/cargo-timing.html | sed '1s/.*= //; $s/;$//' |
    jq -r 'sort_by(-.duration)[:20][] | "\(.start) 秒开始，用 \(.duration) 秒：\(.name)\(.target)"'
  [ "$failed" = 0 ] || return "$failed"
  # 取回的增量数据里，换了编号的 crate 留着旧目录，rustc 不会删。这次没用到的删掉，不然每存一次就多一批。
  local dir
  for dir in ~/incremental/*/; do
    [ "$dir" -nt dist/rustc-wrapper ] || rm -rf "$dir"
  done
  # 每个测试程序和它的包目录（测试时的工作目录）。
  jq -s --arg root "$PWD" '[.[] | select(.profile.test and .executable)
    | {file: (.executable | split("/") | last),
       dir: (.manifest_path | sub("/Cargo\\.toml$"; "") | ltrimstr($root) | ltrimstr("/"))}]' \
    dist/build.json > dist/build/tests.json
  jq -e 'length > 0' dist/build/tests.json > /dev/null || { echo "::error::没有编出测试程序"; return 1; }
  jq -r 'select(.profile.test and .executable) | .executable' dist/build.json |
    xargs -d '\n' cp -t dist/build
  # sample 是当依赖编的，cargo 不会把它的 DLL 放到 debug 目录下，路径从编译记录里取。
  jq -r 'select(.target.name == "sample") | .filenames[]? | select(endswith("/sample.dll"))' dist/build.json |
    xargs -d '\n' cp -t dist/build
  cp target/$TARGET/debug/elainahub.exe target/cargo-timings/cargo-timing.html dist/build/
}

# 发布用的主程序只有这一种编法，从头编，不用缓存。
# 跨 crate 的优化（ThinLTO）由 rust-lld 在链接时做。依赖各编成一个单元，本仓库的 crate 各 16 个。
# import-instr-limit 是跨模块内联的上限，默认 100，沿用原来的 30。
job_exe() {
  export_version
  export CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS="-Clink-self-contained=yes -Clinker-plugin-lto"
  cargo rustc --release --bin elainahub --target x86_64-pc-windows-gnullvm --timings --config 'profile.release.package."*".codegen-units=1' -- \
    -Clink-arg=--thinlto-jobs=all -Clink-arg=-mllvm -Clink-arg=-import-instr-limit=30
  mkdir -p dist/program
  cp target/x86_64-pc-windows-gnullvm/release/elainahub.exe target/cargo-timings/cargo-timing.html dist/program/
}

# 插件 DLL 按 Cargo.toml 的 [profile.release] 编（fat LTO）。
# 单独一个目录：和主程序的编译参数不同，放在一起会互相顶掉。
# 除了 sample，清单里平时不写 cdylib，否则编译主程序时每个插件都会多链接一个 DLL。
job_dll() {
  local id
  local -a ids=() pick=() manifests=()
  export CARGO_INCREMENTAL=0
  # 只编随安装包和便携版发的外部插件：有特性、又没写进 default 的。装好后都没启用。
  mapfile -t ids < <(cargo metadata --no-deps --format-version 1 |
    jq -r '.packages[] | select(.name == "elainahub") | .features | keys - .default - ["default", "sample"] | .[]')
  [ "${#ids[@]}" -gt 0 ] || { echo "::error::没有找到外部插件"; return 1; }
  for id in "${ids[@]}"; do pick+=(-p "$id") manifests+=("plugins/$id/Cargo.toml"); done
  sed -i '/^\[lib\]$/a crate-type = ["cdylib"]' "${manifests[@]}"
  cargo build --release --target x86_64-pc-windows-gnullvm --target-dir target/dll "${pick[@]}" --features dll
  git checkout -q plugins
  mkdir -p dist/program/plugins
  for id in "${ids[@]}"; do cp "target/dll/x86_64-pc-windows-gnullvm/release/${id//-/_}.dll" "dist/program/plugins/$id.dll"; done
}

"$@"

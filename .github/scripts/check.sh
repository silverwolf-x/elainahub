# 编译命令，由 ci.yml 调用：check.sh job_名字。工具链和依赖缓存由公用动作管。
set -euo pipefail

# 版本号只在这里算，规则见 docs/ci.md。参数是要编的提交。
# 基础版本取工作区的 Cargo.toml：和最近的标签相同就补丁号加一。
version() {
  local desc rest hash count tag cargo
  desc=$(git describe --tags --long --abbrev=7 --match 'v*' "$1") ||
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
  ELAINA_VERSION=$(version "${HEAD_SHA:-HEAD}")
  export ELAINA_VERSION
  echo "版本 $ELAINA_VERSION"
}

# tests/ 编成一个测试程序（见 tests/main.rs），主库只编一遍。
# 线上只编译。dist/build 是组包器使用的 Rust 组件。
job_build() {
  local root
  export_version
  # 这些目标在清单里写了 test = false，里面的单元测试不会编，也不会报错。
  if git grep -nE '#\[(cfg\(test|(tokio::)?test)' -- 'plugins/*/src/*' 'sdk/src/*' src/main.rs; then
    echo "::error::上面的单元测试不会跑。先删掉它的 Cargo.toml 里的 test = false，再删掉这条检查里的路径"
    return 1
  elif [ "$?" -ne 1 ]; then
    return 1
  fi
  mkdir -p dist/build
  # 默认不开的插件也要编进来，否则到打包时才发现编不过。集成测试会顺带编出 elainahub.exe。
  cargo build --locked --workspace --tests --keep-going --features sample,notify --message-format=json-render-diagnostics > dist/build.json
  # tests/plugin.rs 要用这个 DLL。
  cargo rustc --locked -p sample --features dll,elaina-plugin/clock,serde_json/raw_value --crate-type cdylib
  root=$(cygpath -m "$PWD")
  # 每个测试程序和它的包目录（测试时的工作目录）。
  jq -s --arg root "$root" '[.[] | select(.profile.test and .executable)
    | {file: (.executable | gsub("\\\\"; "/") | split("/") | last),
       dir: (.manifest_path | gsub("\\\\"; "/") | sub("/Cargo\\.toml$"; "") | ltrimstr($root) | ltrimstr("/"))}]' \
    dist/build.json > dist/build/tests.json
  jq -e 'length > 0' dist/build/tests.json > /dev/null || { echo "::error::没有编出测试程序"; return 1; }
  jq -r 'select(.profile.test and .executable) | .executable | gsub("\\\\"; "/")' dist/build.json | tr -d '\r' |
    xargs -d '\n' cp -t dist/build
  cp target/debug/sample.dll target/debug/elainahub.exe dist/build/
}

# 发版的主程序和插件 DLL 都没有缓存可用，编译参数只写在 Cargo.toml 的 [profile.release]。
# 两次编译同一个目标目录、同样的参数，编 DLL 时同时选上主程序的库，依赖特性和主程序一致，一个都不重编。
target=x86_64-pc-windows-msvc

job_exe() {
  export_version
  export AWS_LC_SYS_CC=clang-cl
  cargo build --release --target "$target" --bin elainahub --timings
}

# 清单里平时不写 cdylib，否则编译主程序时每个插件都会多链接一个 DLL。
job_dll() {
  local id
  local -a ids=() pick=()
  # 只编随安装包和便携版发的外部插件：有特性、又没写进 default 的。dist/external.txt 里是名单。
  mapfile -t ids < dist/external.txt
  for id in "${ids[@]}"; do pick+=(-p "$id"); done
  # 只改要出 DLL 的插件：主程序链接着的插件改成 cdylib 会编不过。
  printf 'plugins/%s/Cargo.toml\n' "${ids[@]}" | xargs sed -i '/^\[lib\]$/a crate-type = ["cdylib"]'
  cargo build --release --target "$target" -p elainahub "${pick[@]}" --lib --features dll
  git checkout -q plugins
  mkdir -p dist/app/data/plugins
  for id in "${ids[@]}"; do cp "target/$target/release/${id//-/_}.dll" "dist/app/data/plugins/$id.dll"; done
}

"$@"

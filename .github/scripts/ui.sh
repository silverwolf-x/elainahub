# 把 ui/ 打包成静态网页放进 dist/ui，由 ci.yml 调用。要求 nsh 在 PATH 里。不编任何 Rust。
set -euo pipefail

out=$PWD/dist/ui-out
rm -rf dist/ui "$out"
mkdir -p dist
cd ui
nsh --version
nsh check
nsh build
# 没有测试文件时 nsh test 会报错退出。
if [[ -n $(git ls-files -co --exclude-standard -- '*.test.ts' '*.test.tsx') ]]; then
  nsh test
else
  echo "::notice::ui/ 里没有测试文件，这次没有跑 nsh test"
fi
# 不让打包工具用本机的 Rust 重编运行器。
CARGO=none nsh package --target web -o "$out"
cd ..
# 打包结果在以应用名命名的子目录里，应当只有一个。
mv "$out"/*/ dist/ui
test -f dist/ui/index.html
nsh --version > dist/ui/nsh-version.txt

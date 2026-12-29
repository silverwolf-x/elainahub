# 把 ui/ 打包成静态网页放进 dist/ui，托盘面板放进 dist/tray，由 ci.yml 调用。要求 nsh 在 PATH 里。不编任何 Rust。
set -euo pipefail

out=$PWD/dist/ui-out
rm -rf dist/ui dist/tray "$out"
mkdir -p dist
cd ui
nsh --version
nsh check
node ../.github/scripts/i18n.mjs
nsh build
# 没有测试文件时 nsh test 会报错退出。
if [[ -n $(git ls-files -co --exclude-standard -- '*.test.ts' '*.test.tsx') ]]; then
  nsh test
else
  echo "::notice::ui/ 里没有测试文件，这次没有跑 nsh test"
fi
# 不让打包工具用本机的 Rust 重编运行器。
export CARGO=none
nsh package --target web -o "$out"
# 不装它也能打包，但程序会大 20 MB。
nsh component add windows-linker
# 不给 PATH，找不到 Inno Setup，就不会顺手做一个用不上的安装包。
env -u 'ProgramFiles(x86)' PATH= "$(command -v nsh)" package Tray.tsx --target windows --name elainahub-tray -o "$out/tray"
cd ..
# 打包结果在以应用名命名的子目录里。
mv "$out/elainahub" dist/ui
mv "$out/tray/elainahub-tray" dist/tray
test -f dist/ui/index.html
(cd ui && node ../.github/scripts/first-screen.mjs ../dist/ui)
test -f dist/tray/elainahub-tray.exe
nsh --version > dist/ui/nsh-version.txt

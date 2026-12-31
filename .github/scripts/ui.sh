# 把 ui/ 打包成静态网页放进 dist/ui，托盘面板放进 dist/tray，由 ci.yml 调用。不编任何 Rust。
# PR 在 Linux 上打，NSH 由这里装。发布版在 Windows 上打，要求 nsh 在 PATH 里。区别见 docs/ci.md。
set -euo pipefail

if [ "$(uname)" = Linux ]; then
  # Windows 包里有托盘的运行库，Linux 包里没有。先定下版本，两个包才一定配套。
  base=https://github.com/longbridge/nsh/releases
  tag=$(curl -fsSI --retry 3 -o /dev/null -w '%{redirect_url}' $base/latest)
  base=$base/download/${tag##*/}
  root=$PWD kit=$RUNNER_TEMP/nsh-kit
  mkdir -p "$kit/nsh/runtime"
  cd "$kit"
  # 两个包同时下，都校验官方的 sha256。Windows 包只有托盘要用，放在后台，打托盘前等它。
  (
    curl -fsSL --retry 3 --remote-name-all "$base"/nsh-windows-x86_64.zip{,.sha256}
    sha256sum -c nsh-windows-x86_64.zip.sha256
    unzip -q nsh-windows-x86_64.zip 'nsh/runtime/windows/*' -x '*-host.exe' '*dxcompiler*'
    # nsh 只有在 Windows 上才能往程序里写版本信息和 manifest，这里让链接器带进去。-debug:none 去掉符号表。
    printf '\n"%s"\n' "$root/ui/tray.res" -Xlink=-debug:none >> nsh/runtime/windows/nsh-windows-app.link/link.rsp
  ) & windows=$!
  # nsh 在包的末尾，整个包都要读，所以边下边解。
  curl -fsSLO --retry 3 "$base/nsh-linux-x86_64.tar.gz.sha256"
  curl -fsSL --retry 3 "$base/nsh-linux-x86_64.tar.gz" | tee -p nsh-linux-x86_64.tar.gz | tar -xzf - nsh/bin/nsh
  sha256sum -c nsh-linux-x86_64.tar.gz.sha256
  cd "$root"
  PATH=$kit/nsh/bin:$PATH
  # 官方的 windows-linker 也是 rust-lld，用工具链自带的就不用再下。
  NSH_LLD=$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld
  export PATH NSH_LLD
fi

out=$PWD/dist/ui-out
rm -rf dist/ui dist/tray "$out"
mkdir -p dist
cd ui
nsh --version
# 打网页要用的组件，边检查边装。
nsh component add web & web=$!
# 里面会跑 nsh check。打包不查类型，靠它拦。
node ../.github/scripts/i18n.mjs
wait $web
# 不让打包工具用本机的 Rust 重编运行器。
export CARGO=none
nsh package --target web -o "$out"
# 没有链接器也能打包，但程序会大 20 MB。
if [ -n "${NSH_LLD:-}" ]; then wait $windows; else nsh component add windows-linker; fi
# 不给 PATH，找不到 Inno Setup，就不会顺手做一个用不上的安装包。
env -u 'ProgramFiles(x86)' PATH= "$(command -v nsh)" package Tray.tsx --target windows --name elainahub-tray -o "$out/tray"
cd ..
# 打包结果在以应用名命名的子目录里。
mv "$out/elainahub" dist/ui
mv "$out/tray/elainahub-tray" dist/tray
test -f dist/ui/index.html
# 链接失败时 nsh 只警告，换成预编的程序，它没有版本信息和 manifest。没有 manifest，托盘在高分屏上会糊。
node -e '
  const exe = require("node:fs").readFileSync("dist/tray/elainahub-tray.exe");
  const lost = [["manifest", "Common-Controls"], ["版本信息", Buffer.from("VS_VERSION_INFO", "utf16le")]].filter(([, mark]) => !exe.includes(mark));
  if (lost.length) { console.log("::error::托盘程序里没有" + lost.map(([name]) => name).join("和") + "，看上面 nsh 的警告"); process.exit(1); }
'
nsh --version > dist/ui/nsh-version.txt
# 它的结果写在标准错误里。
nsh component list 2>&1 | tee dist/ui/nsh-components.txt
test -s dist/ui/nsh-components.txt
# 复用旧产物时，界面和 Rust 不是同一次编的，组包时从这里读界面用的环境。
printf '{"node":"%s","runner":"%s"}\n' "$(node --version)" "${ImageVersion:-$OSTYPE}" > dist/ui-build.json
(cd ui && node ../.github/scripts/first-screen.mjs ../dist/ui)

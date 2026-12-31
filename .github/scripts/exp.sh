# 临时试验，合并前删掉。同一台机器上依次从零编，参数：名字…
set -euo pipefail
source <(sed '$d' .github/scripts/check.sh)
export_version
cat > "$RUNNER_TEMP/threads" <<'EOF'
#!/bin/sh
[ -z "$CARGO_CRATE_NAME" ] || exec env RUSTC_BOOTSTRAP=1 "$@" -Zthreads=0
exec "$@"
EOF
chmod +x "$RUNNER_TEMP/threads"
mkdir -p dist/exp
if [ "$(uname)" = Linux ]; then
  target=x86_64-pc-windows-gnullvm var=GNULLVM static="-Clink-self-contained=yes"
  grep -m1 'model name' /proc/cpuinfo
  opt=(-Clink-arg=--thinlto-jobs=all -Clink-arg=-mllvm -Clink-arg=-import-instr-limit=30)
  cache=(-Clink-arg=--thinlto-cache-dir=)
else
  target=x86_64-pc-windows-msvc var=MSVC static="-Ctarget-feature=+crt-static"
  echo "$PROCESSOR_IDENTIFIER"; powershell -c '(Get-CimInstance Win32_Processor).Name'
  opt=(-Clink-arg=-opt:lldlto=3 -Clink-arg=-opt:lldltojobs=all -Clink-arg=-mllvm:-import-instr-limit=30)
  cache=(-Clink-arg=-lldltocache:)
fi
rustc -vV; nproc
export CARGO_TARGET_X86_64_PC_WINDOWS_${var}_LINKER=rust-lld
flags=CARGO_TARGET_X86_64_PC_WINDOWS_${var}_RUSTFLAGS
for name; do
  (
    export "$flags=$static -Clinker-plugin-lto" CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    args=("${opt[@]}")
    case $name in
      old) export CARGO_INCREMENTAL=1 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256
        dir=$PWD/target/ltocache; [ $var = GNULLVM ] || dir=$(cygpath -m "$dir")
        args+=("${cache[0]}$dir") ;;
      cold) ;;
      threads) export RUSTC_WORKSPACE_WRAPPER=$RUNNER_TEMP/threads ;;
      thin) export "$flags=$static" CARGO_PROFILE_RELEASE_LTO=thin; args=() ;;
    esac
    start=$SECONDS
    cargo rustc --release --bin elainahub --target $target --target-dir target/$name --timings \
      --config 'profile.release.package."*".codegen-units=1' -- "${args[@]}" 2> dist/exp/$name.log || { cat dist/exp/$name.log; echo "::error::$name 失败"; exit 0; }
    echo "== $name $((SECONDS - start)) 秒 $(stat -c %s target/$name/$target/release/elainahub.exe) 字节"
    cp target/$name/cargo-timings/cargo-timing.html dist/exp/$name.html
    cp target/$name/$target/release/elainahub.exe dist/exp/$name.exe
  )
done

#!/usr/bin/env bash
# Build RECA (daemon + popup) in its Nix build shell, then run it.
#   ./run.sh                 build and run the assistant in the foreground
#   ./run.sh build           only build
#   ./run.sh <command> ...   build, then run `reca <command> ...` (e.g. install-service)
set -euo pipefail

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd -- "$project_dir"

if [[ "${RECA_DEV_SHELL:-}" != 1 ]]; then
    if ! command -v nix-shell >/dev/null 2>&1; then
        echo 'RECA: building requires Nix (nix-shell).' >&2
        exit 1
    fi
    printf -v launch '%q ' bash "$project_dir/run.sh" "$@"
    exec nix-shell "$project_dir/shell.nix" --run "$launch"
fi

cargo build --release --workspace
if [[ -n "${RECA_POPUP_LD_LIBRARY_PATH:-}" ]] && command -v patchelf >/dev/null 2>&1; then
    patchelf --add-rpath "$RECA_POPUP_LD_LIBRARY_PATH" target/release/reca-popup
fi
if [[ ! -f build/popup/build.ninja ]]; then
    cmake -S popup -B build/popup -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$project_dir/target/release"
fi
cmake --build build/popup

[[ "${1:-}" == build ]] && exit 0
exec "$project_dir/target/release/reca" "$@"

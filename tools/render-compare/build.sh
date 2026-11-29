#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
: "${CC:=i686-w64-mingw32-gcc}"
# LDFLAGS can supply the MinGW static thread runtime library directory.
# shellcheck disable=SC2086
"$CC" -std=c11 -O2 -Wall -Wextra -Werror -static -shared camera_hook.c \
  -o camera_hook.dll ${LDFLAGS:-} -ld3d11 -ldxgi -ldxguid -lm
# shellcheck disable=SC2086
"$CC" -std=c11 -O2 -Wall -Wextra -Werror -static viewport.c \
  -o viewport.exe ${LDFLAGS:-}
# Keep the input helper from creating its own console window.
# shellcheck disable=SC2086
"$CC" -std=c11 -O2 -Wall -Wextra -Werror -static -mwindows walk_client.c \
  -o walk_client.exe ${LDFLAGS:-}
# shellcheck disable=SC2086
"$CC" -std=c11 -O2 -Wall -Wextra -Werror -static replay_ssao.c \
  -o replay_ssao.exe ${LDFLAGS:-} -ld3d11 -ldxgi -ldxguid
cargo build --release --manifest-path reference-server/Cargo.toml

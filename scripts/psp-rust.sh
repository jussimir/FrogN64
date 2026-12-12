#!/usr/bin/env bash
# Native macOS build. Use installed toolchains and the local Cargo cache only.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
if [[ $(uname -s) != Darwin ]]; then
    echo "A build deste projeto deve ser executada diretamente no Mac." >&2
    exit 1
fi
export CARGO_NET_OFFLINE=true RUSTUP_AUTO_INSTALL=0 PYTHONDONTWRITEBYTECODE=1
export TMPDIR="$root/dist/tmp"
mkdir -p "$TMPDIR"
size_check() {
    local used
    used="$(du -sk . | awk '{print $1}')"
    printf 'FrogN64  %s KiB em disco (limite total de 10 GB)\n' "$used"
    # Keep headroom for changes made while the compiler is running.
    if (( used * 1024 + $1 > 10000000000 )); then
        echo "Margem insuficiente para o limite do projeto." >&2
        exit 1
    fi
}
size_check 500000000
for tool in cargo rustfmt cargo-psp mips-linux-gnu-as mips-linux-gnu-objcopy zip unzip shasum; do
    command -v "$tool" >/dev/null || { echo "Ferramenta local ausente  $tool" >&2; exit 1; }
done

fingerprint() {
    shasum -a 256 rust/{core,psp}/Cargo.{toml,lock} rust/{core,psp}/src/*.rs \
        rust/core/examples/*.rs rust/diagnostic/*.{S,rs} rust/psp/Psp.toml \
        Source/SysPSP/Resources/frogn64/{icon0,pic1}.png scripts/psp-rust.sh \
        | shasum -a 256 | awk '{print $1}'
}
export FROGN64_BUILD="$(fingerprint)"
[[ "$FROGN64_BUILD" =~ ^[a-f0-9]{64}$ ]]
export CARGO_TARGET_DIR="$root/rust/core/target"
host=("--offline" "--locked" "--manifest-path" "rust/core/Cargo.toml")
cargo fmt --manifest-path rust/core/Cargo.toml --check
cargo fmt --manifest-path rust/psp/Cargo.toml --check
cargo clippy "${host[@]}" --all-targets -- -D warnings
cargo test "${host[@]}" --quiet
cargo test "${host[@]}" --release --quiet

stage="$root/dist/rust"
game="PSP/GAME/FrogN64Rust"
out="$stage/$game"
mkdir -p "$out/Roms" "$out/Tests" "$out/licenses"
mips-linux-gnu-as -EB -march=vr4300 -mabi=32 -o "$TMPDIR/hardware.o" rust/diagnostic/hardware.S
mips-linux-gnu-objcopy -O binary -j .text "$TMPDIR/hardware.o" "$out/Tests/Hardware.z64"
cargo run "${host[@]}" --quiet --release --example pond -- "$out/Roms/Frog Pond.z64"
cargo run "${host[@]}" --quiet --release --example hardware -- "$out"

export CARGO_TARGET_DIR="$root/rust/psp/target"
(
    cd rust/psp
    cargo +nightly-2026-04-13 psp --release --offline --locked
)
[[ "$(fingerprint)" == "$FROGN64_BUILD" ]] || { echo "Fontes alteradas durante a build." >&2; exit 1; }
cp "$CARGO_TARGET_DIR/mipsel-sony-psp/release/EBOOT.PBP" "$out/"
cp rust/LEIA-ME.txt "$out/"
cp copying.txt "$out/licenses/COPYING.txt"
cp Data/licenses/FrogGBA.txt rust/licenses/FrogN64Rust.txt rust/licenses/Rust-deps.txt "$out/licenses/"
revision="$(git rev-parse HEAD)"
{
    printf 'FrogN64 Rust 0.2.0\nRevision: %s\nSource-SHA256: %s\n' "$revision" "$FROGN64_BUILD"
    echo "Revision identifies the base commit. Source-SHA256 identifies the local inputs."
    rustc +nightly-2026-04-13 --version
    (cd "$out" && shasum -a 256 EBOOT.PBP 'Roms/Frog Pond.z64' Tests/Hardware.z64)
} > "$out/BUILD-INFO.txt"
# A fresh archive and an explicit file list exclude previous builds, recents and saves.
(
    cd "$stage"
    temp="$(mktemp -d "$TMPDIR/pack.XXXXXXXX")"
    zip -q -X "$temp/FrogN64Rust.zip" "$game/EBOOT.PBP" "$game/Roms/Frog Pond.z64" \
        "$game/Tests/Hardware.z64" "$game/LEIA-ME.txt" "$game/BUILD-INFO.txt" \
        "$game/licenses/COPYING.txt" "$game/licenses/FrogGBA.txt" \
        "$game/licenses/FrogN64Rust.txt" "$game/licenses/Rust-deps.txt"
    unzip -tq "$temp/FrogN64Rust.zip"
    mv "$temp/FrogN64Rust.zip" "$root/dist/FrogN64Rust-PSP.zip"
    rmdir "$temp"
)
size_check 0
shasum -a 256 dist/FrogN64Rust-PSP.zip

#!/bin/sh
# Clippy for Linux, Windows and Mac, all on Linux. Nothing is linked, so the C and assembler parts of the
# libraries are not needed: a compiler that writes empty files stands in for the real one.
set -eu
cd "$(dirname "$0")/.."
fake=$(mktemp -d)
trap 'rm -r "$fake"' EXIT
cat > "$fake/cc" <<'C'
#!/bin/sh
while [ $# -gt 0 ]; do
    [ "$1" = -o ] && : > "$2"
    shift
done
C
cat > "$fake/ar" <<'C'
#!/bin/sh
for a; do
    case "$a" in *.a) : > "$a" ;; esac
done
C
chmod +x "$fake/cc" "$fake/ar"
windows=x86_64-pc-windows-gnu
mac=aarch64-apple-darwin
rustup target add $windows $mac
cargo clippy --locked --all-targets -- -D warnings
for t in $windows $mac; do
    v=$(echo $t | tr - _)
    env "CC_$v=$fake/cc" "AR_$v=$fake/ar" cargo clippy --locked --all-targets --target $t -- -D warnings
done

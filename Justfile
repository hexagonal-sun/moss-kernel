#!/usr/bin/env just --justfile

create-image:
    ./scripts/create-image.sh

run:
    #!/usr/bin/env sh
    # Create moss.img if it doesn't exist
    if [ ! -f moss.img ]; then
    just create-image
    fi
    cargo run --release -- --init /bin/ash

test-unit *args:
    #!/usr/bin/env sh
    host_target="$(rustc --version --verbose | awk -F': ' '/^host:/ {print $2; exit}')"
    cargo test --package libkernel --all-features --target "$host_target" {{args}}

test-kunit:
    cargo test --release

test-userspace:
    cargo run -r -- --init /bin/usertest

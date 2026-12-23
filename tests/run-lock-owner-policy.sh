#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mkdir -p .tmp/policy-tests
rustc --edition=2021 --test .tmp/smithay-0.7.0/src/wayland/session_lock/ownership.rs -o .tmp/policy-tests/session-lock-ownership
.tmp/policy-tests/session-lock-ownership

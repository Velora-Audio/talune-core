#!/bin/sh
set -eu
git config core.hooksPath .githooks
chmod +x .githooks/* 2>/dev/null || true
echo "Git hooks instalados em $(git rev-parse --show-toplevel)/.githooks"

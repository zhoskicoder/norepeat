#!/bin/sh
# Tries the programs in bin/ through the scripts there, the way the plugin starts them.
set -e
version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
sh bin/norepeat --version | grep "^norepeat $version"
sh bin/blendpeek --version | grep "^blendpeek $version"
sh bin/blendpeek blendpeek/fixtures/scene.blend | grep "contains: 2 scenes"
export NOREPEAT_DATA="$PWD/target/data"
echo '{"session_id":"s","hook_event_name":"SessionStart","source":"startup"}' |
  sh bin/norepeat hook | grep "Spend fewer tokens"

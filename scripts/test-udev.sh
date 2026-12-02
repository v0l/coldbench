#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
rules=packaging/linux/60-coldbench.rules

command -v udevadm >/dev/null || { echo "udevadm is required"; exit 1; }
udevadm verify --no-style "$rules"

registry=${CARGO_HOME:-$HOME/.cargo}/registry/src
signer_sources=$(ls crates/hww/src/jade.rs "$registry"/*/coldcard-*/src/lib.rs \
  "$registry"/*/trezor-client-*/src/transport/mod.rs)

ids=$(grep -oE 'idVendor\}=="[0-9a-f]{4}", ATTRS?\{idProduct\}=="[0-9a-f]{4}"' "$rules" \
  | sed -E 's/.*idVendor\}=="([0-9a-f]{4})".*idProduct\}=="([0-9a-f]{4})"/\1 \2/' | sort -u)
[ -n "$ids" ]

status=0
while read -r vid pid; do
  if ! grep -qiE "\(0x$vid, 0x$pid\)|VID: u16 = 0x$vid|PID: u16 = 0x$pid" $signer_sources; then
    echo "$vid:$pid is in the rules but in no supported signer"
    status=1
  fi
done <<< "$ids"

for jade in $(grep -oE '\(0x[0-9a-f]{4}, 0x[0-9a-f]{4}\)' crates/hww/src/jade.rs | tr -d '(),' | sed 's/0x//g' | tr ' ' ':'); do
  grep -qi "idVendor}==\"${jade%:*}\", ATTRS{idProduct}==\"${jade#*:}\"" "$rules" \
    || { echo "jade $jade has no rule"; status=1; }
done
exit $status

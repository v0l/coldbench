# coldbench

A Bitcoin wallet for hardware signers, in the [bench suite](https://github.com/v0l/bench-suite)
look. It keeps only public keys; every payment is checked and signed on the device.

Pages follow Sparrow's: transactions, send, receive, addresses, UTXOs and settings.

## Logging and settings

The app writes through the `tracing` facade with `tracing-subscriber`. The file is written by
`logroller`, so rotation and the kept count are the library's, and nothing here formats or writes a
line by hand. What this repo writes is the panic hook, the redaction, the startup block, the `log`
commands and the settings store.

| library | licence | last release | platforms | build cost |
|---|---|---|---|---|
| logroller 0.1.12 | MIT | July 2026 | any Rust target, no platform code | one crate, pulls chrono for its age based rotation, cold build a few seconds |
| tracing-appender 0.2.6 | MIT | December 2026 | any Rust target | one crate, but its rotation is by day only, so a busy day is one file and a quiet month is none |
| flexi_logger 0.32.1 | MIT or Apache-2.0 | December 2026 | Linux, macOS, Windows | four crates, `log` rather than `tracing`, so a bridge would be needed |

`logroller` is the pick: it rotates by size and keeps a count, which is what a wallet log needs,
and it takes any `Write`. A file rolls at the biggest a measured session ever wrote, rounded up to
the file system block size (`coldbench burst` measures and remembers it, `log/burst.bytes` holds
it), and `log_keep` settings, five by default, say how many stay (`coldbench keep`).
`coldbench log export` gives one file back.

The log is `DIR/log/coldbench.log`, in the wallet folder (`--dir DIR`, or
`~/.local/share/coldbench`). The level is `COLD_BENCH_LOG` or `RUST_LOG` at start, then `log_level`
in the settings, so `coldbench log level debug` changes the next run and a window that is open.

Settings live in `DIR/config.json`, written on every change and read on every start: the store is
the source of truth while the app runs, and a window never writes settings back anywhere else. A
`config.seed.json` beside it is read once, for a folder that came from an older build, and left
there. The store holds no key and no password.

## Command line

Everything an agent has to check is a command, and each takes `--dir DIR` and `--json`. An
argument that is not understood never opens the window.

```sh
coldbench help
coldbench status [NAME]        # what the wallets hold, and the last sync
coldbench devices              # plugged in devices
coldbench check                # the log, the settings, the wallets and the devices, in one go
coldbench fees [NAME]          # what the network asks for a transaction
coldbench address NAME [--new] # the address to be paid at, and its path
coldbench sync NAME [--limit N]
coldbench sign FILE [--wallet NAME]
coldbench config get|set|export|import
coldbench log path|tail|export|level
coldbench burst [BYTES]          # the biggest a log file gets, measured or measured again
coldbench keep [FILES]          # how many log files stay
```

Exit codes: 0 yes, 1 no or wrong, 2 the arguments were not understood.

## Devices

| device | connection | tested |
|---|---|---|
| Blockstream Jade | USB serial, PIN through Blockstream's blind pin server | in use |
| Coldcard Mk3, Mk4, Q | USB HID | builds, not yet on hardware |
| Trezor Model T, Safe 3, One | WebUSB | builds, not yet on hardware |

The devices are driven by `crates/hww`, written here. It does not use Python HWI: each call
reports what the person must do on the device (`PinOnDevice`, `Confirm(..)`) and can be cancelled
while it waits.

On Linux the udev rules in `packaging/linux/60-coldbench.rules` give the logged in user the
device with no group or root (`uaccess`). The deb installs them to `/usr/lib/udev/rules.d/` and
the tarball carries the file: copy it there and run `sudo udevadm control --reload` then
replug the device. `cargo test --test manifest` checks the file with `udevadm verify` where it exists.

## Use

```sh
coldbench                 # open the window
coldbench --devices       # list plugged in devices and exit
coldbench --add           # open straight into adding a wallet
coldbench --dir DIR       # keep wallets in DIR instead of the data folder
```

1. Plug in and unlock the device, press **add wallet**, pick the script type and read the keys.
2. The wallet scans its history. By default each address is asked of one public server
   operator only (Esplora and Electrum, about ten operators on mainnet), picked by a secret salt
   the wallet keeps, so no single server sees the whole wallet. Up to 8 requests run at once,
   4 per server. Confirmations are checked with merkle proofs against headers with real proof of
   work. Every server still sees your IP; list your own servers in settings to use those instead.
3. **send**: fill in the payment, create it, check it, press **sign on device** and approve on the
   device, then **broadcast**. A Coldcard used air-gapped works through **save psbt** and dropping
   the signed file back on the window.

### Coming from Sparrow

In Sparrow, open the wallet and pick **File → Export Wallet → Labels**. In coldbench, add the
same device and account, sync, then use **import labels** in settings (or the menu), or drop the
`.jsonl` file on the window. Transaction, address and coin labels come over, and so do frozen
coins. **export labels** writes the same BIP329 format back, for Sparrow or any wallet that reads
it. Labels for another account in the file are left out, and the window says how many.

Wallets are JSON files in the data folder (`~/.local/share/coldbench/wallets` on Linux), one per
account, with labels inside.

### Privacy review

The heuristics a chain analyst uses (change detection, common input ownership, coinjoin detection, wallet fingerprinting, payout shapes) are ported to `src/engine/analysis.rs` and run on your own transactions. They come from [TRACEY](https://github.com/L0laL33tz/TRACEY.diy) (MIT), which cites mempool.space's coinjoin rules and Ishaana Misra's [wallet fingerprinting](https://github.com/ishaanam/wallet-fingerprinting) work.

## Without a device

```sh
cargo run --example seed_demo /tmp/wdemo
coldbench --dir /tmp/wdemo
```

writes watch-only wallets of the public BIP84 test seed, one with real history and one with made
up coins.

### Regtest

To try sending, confirming and bumping a fee with nothing at stake, `scripts/regtest.sh up` starts
a bitcoind and an Esplora server in Docker, with 101 blocks mined. Then:

```sh
cargo run --example regtest_demo /tmp/wreg      # a regtest wallet of the test seed, prints an address
scripts/regtest.sh fund ADDRESS 0.5             # pay it, unconfirmed
coldbench --dir /tmp/wreg
scripts/regtest.sh mine                         # confirm what is pending
scripts/regtest.sh down
```

The example can also stand in for the device: `regtest_demo /tmp/wreg sign FILE.psbt` signs a
saved PSBT with the test seed. `cargo test --test regtest -- --ignored` runs the whole flow.

## Build

```sh
cargo test --workspace
cargo run --release
```

Linux needs `libudev-dev` and `libusb-1.0-0-dev`.

## Licence

GPL-3.0-or-later. Copyright © 2026 Kieran Harkin. You may share and change it under the terms of
the GNU General Public License, version 3 or any later version; see [LICENSE](LICENSE). Releases
before 0.2.0 were published under MIT and stay available under it.

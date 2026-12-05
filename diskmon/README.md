# diskmon

A terminal system monitor for FreeBSD, inspired by `htop`, with disk activity meters, memory breakdown, swap usage, and per-process statistics.

## Features

- Per-disk Read/Write activity meters (green/red by default; optional white/red palette)
- RAM meter with separate Active/Used, File Cache, Buffer Cache, Wired, and Free segments
- Swap usage meter
- Process table with CPU, resident memory, and process I/O counters using FreeBSD `ps` and `procstat`
- Sort cycling with `F6`; reverse order with `r`
- Setup screen with `F2`; settings saved to `~/.config/diskmon/diskmon.toml`
- `k` sends SIGTERM to the selected process

## Build on FreeBSD

Install Rust and a C toolchain, then:

```sh
cargo build --release
sudo install -m 755 target/release/diskmon /usr/local/bin/diskmon
diskmon
```

Process I/O is reported as block operations per second (`procstat` inblock/oublock), not bytes per second. Run as root if you need visibility into other users' process data.

## Keys

- `F2`: Setup
- `F6`: cycle sort key (CPU, memory, read, write, PID)
- `Up` / `Down`: select process
- `r`: reverse sort order
- `k`: send SIGTERM to selected process
- `F10` or `q`: quit
- `s` inside Setup: save settings
- `Left` / `Right` inside Setup: change selected setting
- `Enter` inside Setup: toggle selected boolean option

## Configuration

The configuration file is created when you press `s` in the Setup screen:

`~/.config/diskmon/diskmon.toml`

## Notes on memory accounting

The memory categories are sourced from FreeBSD VM counters. `vfs.bufspace` is displayed as a subset of wired memory (it is subtracted from the Wired segment), not added on top of physical RAM. The visual segments are an explanatory breakdown; exact accounting can vary by FreeBSD version and kernel configuration.

The disk bars are a relative visual comparison of read/write throughput among currently reported devices. They are not a percentage of device saturation. The numeric rates are the more meaningful measurement.

## Limitations

- Disk sampling uses the FreeBSD invocation `iostat -x -d -w 0.5 -c 2`, matching the working 0.1.0 collector. Output formatting can still vary by FreeBSD release and storage driver.
- Per-process I/O uses FreeBSD `procstat -r -a`; its `inblock` and `oublock` counters represent block operations, not transferred bytes.
- Search (`F3`) is reserved but not implemented in this initial rewrite.
- This project has not been compiled or tested on a real FreeBSD host in this environment. Treat this as an initial implementation and verify with `cargo check` on the target machine.


## 0.2.1 changes

- Process enumeration now uses FreeBSD `ps` (`pid`, CPU%, RSS, command), rather than relying on sysinfo's process list.
- When `swapinfo -k` reports no configured swap devices, the swap panel displays `Swap disabled / not configured`.

Per-process read/write columns are labeled `ops/s` to make clear they count block operations rather than bytes. The process list and CPU/RSS values come from FreeBSD `ps`.

# Station runbook

How to install, run, watch and size `anyshake-spsc-bridge` on the station PC
under systemd. Everything here is exercised by
[`tools/service_check/run.sh`](../tools/service_check/run.sh), which CI runs
under real systemd on x86-64 and AArch64 Linux on every push.

```text
AnyShake Explorer --serial--> AnyShake Observer --Forwarder TCP :30000--> anyshake-spsc-bridge (systemd)
                                                                              |-- journal: triggers, PPSD, H/V, health
                                                                              |-- /var/lib/private/anyshake-spsc-bridge/
                                                                              '-- optional uplink --> wal_sink on another host
```

Observer is installed and configured as AnyShake documents it, with its
Forwarder service enabled on port 30000. The daemon never writes to Observer.

## 1. Install (Debian or Ubuntu; any systemd Linux works the same way)

On the station PC, as a user with sudo:

```bash
sudo apt-get install -y build-essential git curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
. "$HOME/.cargo/env"
git clone https://github.com/Nayan991111/anyshake-spsc-bridge
cd anyshake-spsc-bridge
git checkout v0.8.2
cargo build --release
sudo install -m 0755 target/release/anyshake-spsc-bridge /usr/local/bin/
sudo install -m 0644 deploy/systemd/anyshake-spsc-bridge.service /etc/systemd/system/
sudo install -m 0644 deploy/systemd/anyshake-spsc-bridge.conf /etc/anyshake-spsc-bridge.conf
sudo systemctl daemon-reload
sudo systemctl enable --now anyshake-spsc-bridge
```

The service then starts at every boot and is restarted 5 s after a crash or
a kill. It runs as an unprivileged account that systemd creates for it
(`DynamicUser=yes`), with no capabilities, a read-only view of the system,
no access to home directories, and a system-call allowlist;
`systemd-analyze security` rates its exposure 1.2 ("OK"; 0 is the floor, 10
the worst).

## 2. Configure

All flags live on one line in `/etc/anyshake-spsc-bridge.conf`:

```bash
BRIDGE_ARGS="--addr 127.0.0.1:30000 --channels EHZ --ppsd EHZ,EHN,EHE --ppsd-out ppsd --hvsr EHN,EHE,EHZ --hvsr-out hvsr --wal spool.wal"
```

After an edit: `sudo systemctl restart anyshake-spsc-bridge`. Relative paths
(`spool.wal`, `ppsd/`, `hvsr/`) are inside the state directory,
`/var/lib/private/anyshake-spsc-bridge/`, which survives restarts and
reboots; read it with `sudo`. `anyshake-spsc-bridge --help` lists every flag.

To deliver the log to a remote sink, add `--uplink HOST:PORT` and run
`examples/wal_sink.rs` on that host. The uplink is plain TCP with no
authentication or encryption: across any network you do not control, carry
it inside a VPN or an SSH tunnel.

Changing `--wal-mb` after the log exists is refused (see section 5): move the
old log aside first, or keep the size it was created with.

## 3. Check that it is healthy

```bash
systemctl status anyshake-spsc-bridge          # active (running), restarts
journalctl -u anyshake-spsc-bridge -f          # live lines
journalctl -u anyshake-spsc-bridge -b          # since this boot
```

Lines to expect:

| Line | Meaning |
|---|---|
| `wal  path=... generation=N` | The log is open. Printed at every start; `N` goes up by one each start. |
| `connect addr=...` | A session with Observer's Forwarder is starting. |
| `realtime status=confirmed samples_per_packet=25` | Observer honoured the per-packet request. |
| `trigger_on` / `trigger_off` | STA/LTA trigger with onset time. |
| `ppsd` / `hvsr` | A PPSD window or an H/V report was written. |
| `uplink_up ... sink_have=N send_from=M` | Connected to the sink; resending from `M`. |

Lines that need action:

| Line | What it means | What to do |
|---|---|---|
| `session_err ... retry_in_s=` repeating | Observer's Forwarder cannot be reached; the daemon retries with backoff doubling from 1 s up to 60 s, so once Observer is up the first session can start up to a minute later. | Check that Observer runs and its Forwarder is enabled on the port in `--addr`. |
| `realtime status=unconfirmed` | Only 1 s packets arrive. | Detection still works with 1 s latency; see the reason in the line. |
| `gap chan=... missing_samples=N` | Samples were lost before they reached the daemon (Observer or the serial link). | Check Observer's own logs and the Explorer connection. |
| `session_end ... checksum_errors=N` or `parse_errors=N` above 0 | Damaged lines on the Forwarder link. | Same as a gap. |
| `session_end ... ring_overflows=N` above 0 | The processing thread fell behind. | The PC is overloaded; check other load. |
| `uplink_down ... error=` repeating | The sink is unreachable; records wait in the log. | Fix the link or the sink; delivery resumes on its own. |
| `wal_end ... undelivered=N` above 0 | At stop, N durable records had not reached the sink. | They are delivered at the next start. |
| `wal_end ... evicted=N` above 0 | An outage outlasted the log; the oldest unacknowledged records were dropped. | Make the log larger (section 6). |
| `wal_end ... queue_full=N` above 0, or `wal_failed` | Blocks never reached the log: the disk is too slow, full or failing. | Check the disk; restart once fixed. |
| `wal_set_aside ... moved_to=...` | The log could not be opened (cut short at creation, or a damaged header). It was kept under that name and replaced. | Keep the set-aside file if the data matters; otherwise delete it. |

## 4. Stop, restart, upgrade

`sudo systemctl stop anyshake-spsc-bridge` sends SIGTERM: the daemon ends its
session, makes every queued block durable and gives the sink up to
`--drain-s` seconds (default 10) before it exits; whatever the sink has not
acknowledged stays in the log. The unit allows 45 s for this
(`TimeoutStopSec=45`); if you raise `--drain-s`, keep it below that.

To upgrade, build the new release as in section 1, then:

```bash
sudo systemctl stop anyshake-spsc-bridge
sudo install -m 0755 target/release/anyshake-spsc-bridge /usr/local/bin/
sudo systemctl start anyshake-spsc-bridge
```

The log carries over: logs written by 0.8.0 and later open unchanged.

## 5. When it will not start

`systemctl status` shows `status=2/INVALIDARGUMENT` for a configuration
error, and the service is not restarted (a bad configuration would only fail
again). The reason is the last journal line:

- `error: unknown option` and the usage text: a typo in `BRIDGE_ARGS`.
- `is a complete N-byte log, not M bytes`: `--wal-mb` was changed after the
  log was created. Start with the size the message names, or stop the
  service and `sudo mv` the log aside to start a new one.

## 6. Sizing the log

Each block is one record of 24 bytes of header plus
`2 + len(channel code) + 14 + 4 × samples`, padded up to a multiple of 8.
Records per second are channels × (1000 / packet interval in ms),
whatever the sample rate. When the log is full, eviction frees an eighth of
it at a time, so at least seven eighths always hold records. For 6 channels
(geophone and accelerometer), 100 ms packets and three-letter channel codes,
the outage the log rides out with nothing evicted is at least:

| Sample rate | Samples per record | Record | Bytes per second | `--wal-mb 256` (default) | `--wal-mb 1024` |
|---|---|---|---|---|---|
| 50 SPS | 5 | 64 B | 3 840 | 17.0 h | 68.0 h |
| 100 SPS | 10 | 88 B | 5 280 | 12.4 h | 49.4 h |
| 250 SPS | 25 | 144 B | 8 640 | 7.6 h | 30.2 h |
| 500 SPS | 50 | 248 B | 14 880 | 4.4 h | 17.5 h |

The 250 SPS row is the configuration of the end-to-end runs through the
official Observer (25 samples per record, as recorded there). The log file
takes its full size on disk from the first start.

## 7. Remove

```bash
sudo systemctl disable --now anyshake-spsc-bridge
sudo rm /etc/systemd/system/anyshake-spsc-bridge.service /etc/anyshake-spsc-bridge.conf /usr/local/bin/anyshake-spsc-bridge
sudo systemctl daemon-reload
```

The state directory stays until you remove it:
`sudo rm -r /var/lib/private/anyshake-spsc-bridge` deletes the log and all
PPSD and H/V output.

## What CI proves about this unit

On every push, under real systemd on x86-64 and AArch64:

1. It starts, runs as a non-root dynamic user, creates the log in the state
   directory, gets realtime confirmed by a stand-in Observer, and records
   reach a sink.
2. After `SIGKILL`, systemd restarts it once, the log reopens as generation
   2, and the restarted service streams again: a new confirmed session and
   new records at the sink.
3. `systemctl stop` drains: `wal_end` shows `undelivered=0`, the last life
   appended data, the exit status is 0, and the sink holds every record from
   1 to the last acknowledged one exactly once, across the kill.
4. With an unknown flag it fails with exit status 2 and is not restarted.

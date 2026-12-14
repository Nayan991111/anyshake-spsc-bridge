# Station commissioning log

Station: Purba Medinipur, West Bengal, India. The Phase 1 site is recorded in
the dated entries below.
Instrument: AnyShake Explorer (E-C111G), sponsored by SensePlex Limited.

This station is an independent research initiative in collaboration with the
AnyShake Project, with the AnyShake Explorer sponsored by SensePlex Limited. It
marks the first AnyShake Explorer research station sponsored by SensePlex
Limited in India.

Entries are added as each step happens, newest last. Nothing is recorded here
before it has happened, and no station data exists until the first entry that
says so.

## Phase 1 gate (agreed with the AnyShake Team)

1. Install the Explorer running unmodified AnyShake Observer.
2. A public live feed fit to be listed on anyshake.org.
3. At least 10 consecutive days of monitoring.
4. An initial technical report on uptime, waveform continuity, background
   noise and timing stability.

## Shipment

From the courier's tracking log (times as shown by the tracker, IST):

| Date | Event |
|---|---|
| 2026-11-27 | Shipment information received |
| 2026-11-30 | Arrived at sort facility, Hong Kong |
| 2026-12-01 | Departed origin |
| 2026-12-02 | Arrived in India |
| 2026-12-03 11:36 | Cleared customs |
| 2026-12-04 to 2026-12-05 | Domestic forwarding from Delhi airport |
| 2026-12-09 | Received at the station |

Duty charged on delivery: to be recorded.

## 2026-12-09: received and unpacked

Contents as unpacked and photographed:

- Main board with GNSS antenna connector and a DB9 serial port
- Three geophones, labelled Z, E and N, each on a two-pin terminal connector
- GNSS antenna (GPS, BDS and GLONASS) with its cable
- DB9 serial cable
- Mains power adapter with interchangeable plug adapters
- Clear enclosure panels, fasteners, small tools
- Printed quick guide and safety information sheet

Still to record: the board's serial number, the duty charged, and a check of
every item against the packing list in the printed guide.

Not yet done: assembly, installation on the pier, Observer, the live feed.

## 2026-12-12: assembled, not yet powered

The geophones, board and clear enclosure were assembled following the
AnyShake assembly guide. The instrument has not been powered on.

The kit also holds an ST-LINK V2 programmer with jumper wires. It is for
firmware flashing only and is not used during Phase 1; the firmware is not
changed during the baseline.

Phase 1 site: changed from Pier A-01 to a first-floor (G+1) room in the
operator's home in Purba Medinipur, where mains backup and an internet
connection are available. Pier A-01 stood on an upper deck of a building,
while AnyShake's setup guide recommends ground-level or basement concrete;
the room's floor is also above ground, so the Phase 1 report states the floor
level and treats wind-driven building motion as a known contributor to the
horizontal channels.

Before first power-on: check geophone polarity (red to +, black to -) on all
three channels, set the DIP switches, align the board's north arrow to true
north with a compass held well away from the geophone magnets, and place the
GNSS antenna where it sees open sky.

Still needed before Phase 1 can start: a USB to RS-232 (DB9) adapter for the
host, since the board's data link is RS-232 and the host has no serial port,
and a computer that can run Observer continuously for 10 days.

## 2026-12-13: switch settings, host selected, acceptance gates

Correction to the 12 Dec entry: no separate USB to RS-232 adapter is
needed. AnyShake confirmed that the USB cable supplied with the kit is itself
a USB to RS-232 adapter (it plugs into the board's left-hand DB9 port).

Acquisition settings, from AnyShake (12 Dec 2026), for 250 SPS, 115200 baud,
GNSS time and all six channels:

| Switch | Setting |
|---|---|
| SW5 (baud rate) | 1 OFF, 2 ON (115200) |
| SW3 (sample rate) | 1 OFF, 2 OFF (250 SPS) |
| OPTIONS | 1 OFF, 2 ON, 3 ON (GNSS, 6 channels) |
| BOOT0, BOOT1 | 0, 0 (normal acquisition) |

Observer's hardware endpoint must use the same baud rate (115200).
AnyShake's storage estimate at this rate is 400 to 800 MB of database per
day; the plan budgets 1 GB per day and sets retention in Observer's Archiver.

Host selection. A spare Android phone (Oppo A3s, Android 8.1, not rooted)
was tested first and rejected:

* Observer v4.12.0 (`linux_arm64_v8a`) runs on it inside a user-space Linux
  environment; the binary's SHA-256 matched the published digest.
* Without root, Android reaches a USB serial adapter only through a
  USB-to-TCP bridge app. The bridge app installed for the test (USB Serial
  Telnet Server, Play Store build) has no raw mode, so it would double every
  0xFF byte in the Explorer's binary frames.
* The DontKillMyApp benchmark, 8 hours with the screen off on Wi-Fi, scored
  39% in total (work 6%, main 6%, alarm 72%): the phone suspends most
  background work, which for a station means data loss.

Selected host: Raspberry Pi Zero 2 W with Raspberry Pi OS Lite. AnyShake
confirmed that its 512 MB is enough for Observer running 24/7 at 250 SPS on
six channels with the web dashboard, and advised against memory-heavy work
such as daily helicorder plotting.

Before the 10-day baseline starts, the hardware must pass
`examples/station_check` on a bench test from a Mac (Observer's macOS build,
direct serial), then again on the Pi: all six channels at 250 SPS, no
unparseable lines, no gaps or overlaps, no flat channel, packet time within
5 s of the host's clock, and, at rest with the board level, an accelerometer
gravity reading of 0.90 to 1.10 g (16 384 counts per g from Observer's
E-C111G scale).

## 2026-12-14: bench test moves to the family PC

Plan change, nothing bought yet: the first power-on will be a bench test on
the family Windows 11 PC, which has the USB-A port the kit's cable needs and
is already on the UPS and the home network, instead of the Mac named in the
13 Dec entry. Procedure: [bench-test-windows.md](bench-test-windows.md).
The Raspberry Pi and its card are bought only if that test passes.

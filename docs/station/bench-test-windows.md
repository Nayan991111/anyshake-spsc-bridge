# Bench test on a Windows PC

The first power-on of the Explorer is a bench test on a Windows 11 PC that
is already on the station's UPS and network. It proves the hardware with
`examples/station_check` before anything is bought for the 10-day host.
Observer runs on the PC; `station_check` runs on a second computer (here a
Mac) on the same network.

Release used: Observer v4.12.0, `windows_amd64.zip`. Its `observer.exe` has
SHA-256 `eb9de34f9848a249b355495bdb7190e397050bc2bdd09187b0801209c9456000`,
the value published in `windows_amd64.dgst` (checked 14 Dec 2026).

## Before power

* DIP switches set as in the [commissioning log](commissioning-log.md)
  entry of 13 Dec 2026 (115200 baud, 250 SPS, GNSS, 6 channels,
  BOOT0 = BOOT1 = 0).
* The kit unpowered. The GNSS antenna outside a window with open sky: in
  GNSS mode the board sends no data until it has a fix.
* The board on a firm floor, away from fans, the fridge and walking paths.
  Nobody touches it during the gravity check.

## 1. Install (PowerShell on the PC)

```powershell
$ProgressPreference = 'SilentlyContinue'
New-Item -ItemType Directory -Force C:\AnyShake | Out-Null; Set-Location C:\AnyShake
Invoke-WebRequest https://github.com/anyshake/observer/releases/download/v4.12.0/windows_amd64.zip -OutFile windows_amd64.zip
Expand-Archive -Force windows_amd64.zip .
(Get-FileHash .\observer.exe -Algorithm SHA256).Hash
Unblock-File .\observer.exe
```

The hash must read
`EB9DE34F9848A249B355495BDB7190E397050BC2BDD09187B0801209C9456000`.
If it does not, stop.

## 2. Find the serial port

With only the kit's USB cable plugged into the PC (board still unpowered):

```powershell
[System.IO.Ports.SerialPort]::GetPortNames()
```

Unplug the cable and run it again: the name that disappears is the kit's
port (for example `COM3`). Device Manager, under "Ports (COM & LPT)",
shows the same name with the adapter's chip. If the adapter appears under
"Other devices" with a warning sign, Windows has no driver for it yet.

## 3. Configure

Replace `COM3` with the port found above:

```powershell
$c = Get-Content .\assets\config.json -Raw | ConvertFrom-Json
$c.hardware.endpoint = "serial://COM3?baudrate=115200"
$c.database.database = "C:/AnyShake/observer.db"
$c | ConvertTo-Json -Depth 10 | Set-Content .\config.json
(Get-Content .\config.json -Raw | ConvertFrom-Json).hardware
```

The last line must show the endpoint with `115200`, protocol `v3` and model
`E-C111G`. The baud rate must match SW5.

## 4. Power on and start Observer

1. Cable from the kit's DB9 port to the PC, antenna at the window.
2. Power adapter into the kit; board power switch ON.
3. In PowerShell: `.\observer.exe -config .\config.json`. Allow it through
   Windows Firewall on private networks when asked.
4. Wait for `time synchronized with Explorer built-in GNSS module` in the
   log. The first fix can take several minutes.

The dashboard is at `http://127.0.0.1:8073` on the PC, and at
`http://<PC address>:8073` from the Mac.

## 5. Let the Mac read the stream

Observer's Forwarder listens on `localhost` by default. In the dashboard,
set the Forwarder service's "Listen Host" to `0.0.0.0` (restart
`observer.exe` if the change does not take effect), and find the PC's
address:

```powershell
Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.InterfaceAlias -notmatch 'Loopback' } | Select-Object InterfaceAlias, IPAddress
```

Set "Listen Host" back to `localhost` after the test.

## 6. Acceptance check (Terminal on the Mac)

The kit must stay untouched for the full 10 minutes:

```sh
cd ~/Projects/anyshake-spsc-bridge && cargo run --release --example station_check -- --addr <PC address>:30000 --seconds 600 --gravity
```

`station_check: PASS` requires all six channels at 250 SPS, no unparseable
lines, no gaps or overlaps, no flat channel, packet time within 5 s of the
Mac's clock, and 0.90 to 1.10 g on the accelerometer. The full printout,
PASS or FAIL, goes into the commissioning log.

## 7. Stop

`Ctrl+C` in the PowerShell window, then board power switch OFF.

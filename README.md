# MC3000 Monitor

A native macOS app for the **SkyRC MC3000** universal battery charger. It shows live data and graphs for all four slots, edits and sends charge programs, changes the charger's settings, and checks its firmware, over **USB** or **Bluetooth**.

> Unofficial. This project is not affiliated with or endorsed by SkyRC. "SkyRC" and "MC3000" are trademarks of their owner.

![Monitor](docs/screenshots/monitor.png)

## Features

- **Live monitor**: voltage, current, capacity, temperature, power, energy, internal resistance and average voltage for each slot, with graphs. Occupied slots are highlighted.
- **Slot detail view**: click *Details* on a slot (or its graph) to see every step of the process (charge, rest, discharge) with duration, voltages and mAh, run statistics, the full program and large graphs.
- **Program library**: create, copy, reorder, import and export programs, and filter the list by text, battery type and mode. It covers all 10 battery types (LiIon, LiFe, LiIo4.35, NiMH, NiCd, NiZn, Eneloop, RAM, LTO, Na-ion) and all modes (Charge, Refresh, Storage / Break-in, Discharge, Cycle), using the terms from the charger's manual.
- **Send programs to slots** and start or stop them, per slot over Bluetooth or all at once over USB.
- **Cell detection**: shows whether a slot holds a cell and guesses its kind from the resting voltage. It warns when that doesn't match the slot's program.
- **Drag and drop**: drag a program from the library onto a slot, or drag a slot onto another slot to copy its program. It is sent when you press Send or Start. The start button names the slots it will start and their programs.
- **Slot labels**: in the slot list next to the programs, a slot with a cell is marked *Cell*, *Ready* once it also has a program, and *Wrong* (blinking red) when the cell does not fit the battery type set for it.
- **Safety checks**: warns about unusual settings (such as a charge current that is too high for the cell) and asks for confirmation before sending or starting. While charging, a red bar shows temperature, voltage and charger alarms, and can stop all slots automatically.
- **Charger settings over Bluetooth**: temperature unit, beep, backlight, screensaver, fan and lowest input voltage. Factory reset and calibration reset are also available.
- **Firmware check and update**: reads the firmware version from the charger and compares it with the newest version on skyrc.com. Over USB the app can install firmware itself, the newest or a checked older version (now V1.27 or V1.25): it downloads SkyRC's official update tool from skyrc.com, takes the chosen firmware file out of it and checks it against a known SHA-256 before anything is sent (no firmware is stored in this repository). SkyRC's own tool remains the fallback; it cannot reach the charger while this app is connected to it, so quit the app first.
- **Recognise a cell with Claude** (optional): click *Recognise a cell with Claude…* below the program list, or drop photos on the app. Add up to 5 photos of one cell (from different sides when the label goes round it); Claude reads them together and suggests a program. *Create program for this cell* adds it to your library with those photos. This needs your own Anthropic API key, which is stored in the macOS Keychain.
- **Photos with a program**: add up to 5 photos of the cell to a library program (*+ Add* under *Photos* in the editor). The app keeps a smaller copy without location data; the original file is left alone.
- **Community database**: the *Community* tab shows cells and charge programs that other users shared ([mc3000-cells](https://github.com/JacquesToT/mc3000-cells)), with photos, search and filters. *Add to my library* copies a program; it stays marked "from community database – unchecked" until you have compared it with the label on the cell. Nobody checks the community database: always compare before you charge.
- **Share to the community database**: right-click a program and choose *Share to community database…*. Sign in with GitHub, describe the cell and add 1 to 5 photos of it (made smaller and saved without location data); the program's own photos are already filled in. The app sends it as a pull request; an automatic check adds it or shows why not. Your own cells and programs can be edited or deleted from the Community tab.
- **Demo**: *Try the demo* on the Monitor tab (or start with `--demo`) shows the app with a simulated charger, for when no charger is connected. Nothing is sent to a real charger.
- **Export** readings as CSV.

| Slot detail | Programs | Charger |
|---|---|---|
| ![Slot detail](docs/screenshots/slot-detail.png) | ![Programs](docs/screenshots/programs.png) | ![Charger](docs/screenshots/charger.png) |

![Community database](docs/screenshots/database.png)

## Install

Download the latest `.dmg` from [Releases](../../releases), open it and drag **MC3000 Monitor** to Applications.

The first time you switch on Bluetooth, macOS asks for permission. Allow it, or turn it on later under *System Settings → Privacy & Security → Bluetooth*.

## Build from source

You need [Rust](https://rustup.rs) on macOS 11 or later.

```sh
cargo build --release
cargo test --release
./target/release/mc3000-monitor            # runs from the terminal (USB works; Bluetooth relaunches as an app)
scripts/package-macos.sh                   # makes dist/MC3000 Monitor.app and a .dmg (ad-hoc signed)
```

### Signed and notarized release

1. Store your notarization credentials once. They go into your login keychain, never into this repo.

   ```sh
   xcrun notarytool store-credentials mc3000-notary --apple-id <apple id> --team-id <TEAMID>
   ```

2. Build, sign with your Developer ID, notarize and staple:

   ```sh
   DEVELOPER_ID="Developer ID Application: <Name> (<TEAMID>)" \
   NOTARY_PROFILE=mc3000-notary \
   scripts/package-macos.sh --universal
   ```

   `--universal` builds for both Apple Silicon and Intel.

## Command-line options

| Option | What it does |
|---|---|
| `--programs`, `--charger` | Open on that tab |
| `--slot <1-4>` | Open the detail view of a slot |
| `--database` | Open on the *Community* tab |
| `--share` | Open the *Share to the community database* window for the selected program |
| `--bluetooth` | Start with Bluetooth on |
| `--demo` | Start with a simulated charger (no USB or Bluetooth) |
| `--screenshot <file.png>` | Draw one frame, save it and quit |
| `--icon <file.png>`, `--icns <file.icns>` | Write the app icon |

## How it talks to the charger

[docs/PROTOCOL.md](docs/PROTOCOL.md) documents the USB HID and Bluetooth LE protocol. It was worked out for interoperability by observing how SkyRC's own PC and Android apps talk to the charger. This repository contains no SkyRC code.

## Safety

Charging batteries can be dangerous. Always check that the battery type and the currents match the cell before you start, and never leave charging batteries unattended. This software comes with **no warranty** (see [LICENSE](LICENSE)). The cell guess from voltage is only a hint: the charger cannot measure chemistry.

## Status

| Feature | Tested |
|---|---|
| Live monitoring over Bluetooth | On a real charger |
| Sending programs and starting over Bluetooth | Built like SkyRC's Android app; little testing so far |
| USB on macOS | Not yet |
| Settings, resets, per-slot start/stop and firmware read | Not yet on hardware; built from the protocol |
| Firmware update over USB | Tested on hardware (V1.24 → V1.25, hardware 2.2) |

Reports are welcome. Run the app with *Connection log* on and attach the log to an issue.

## License

[MIT](LICENSE)

The app includes the [Inter](https://rsms.me/inter/) typeface, licensed under the SIL Open Font License 1.1 (see [assets/fonts/Inter-LICENSE.txt](assets/fonts/Inter-LICENSE.txt)).

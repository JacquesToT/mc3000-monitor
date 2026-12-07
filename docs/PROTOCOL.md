# SkyRC MC3000 protocol

Notes for interoperability, worked out from observing the official apps. Values marked *estimated* have not been confirmed.

## USB (HID)

The charger is a HID device with 64-byte reports.

**Request layout:**

`[0]=0x00 report id, [1]=0x0F, [2]=len, [3]=cmd, [4]=0x00, [5]=slot, …, [n]=checksum, [n+1]=0xFF, [n+2]=0xFF`

- `len = n - 2`.
- `checksum = sum(bytes 3..n) & 0xFF`.

Replies are indexed below as `in[k]`, where `in[0]` is the report id.

| Cmd | Meaning |
|---|---|
| `0x11` | Write a slot program (data starts at byte 6) |
| `0x5F` | Read a slot program |
| `0x55` | Live status of a slot |
| `0x5A` | System data and machine info (sent with slot byte 4) |
| `0x05` | Start all slots: `00 0F 03 05 00 05 FF FF` |
| `0xFE` | Stop all slots: `00 0F 03 FE 00 FE FF FF` |
| `0xF0` | Write acknowledge (reply) |

### Program data (0x11)

These fields follow in order. 16-bit values are big-endian.

1. Type
2. Capacity (2 bytes)
3. Mode
4. Charge current (2)
5. Discharge current (2)
6. Discharge end voltage (2)
7. Charge end voltage (2)
8. Charge end current (2)
9. Discharge end current (2)
10. Cycles
11. Charge rest
12. Discharge rest
13. Cycle mode
14. Peak (mV)
15. Trickle (mA / 10)
16. 0
17. Cut temperature
18. Cut time (2)
19. Restart voltage (2)

### Status reply (0x55)

The reply is valid when `sum(in[1..63]) & 0xFF == in[64]`.

| Bytes | Field |
|---|---|
| `in[2]` | Slot |
| `in[3]` | Type |
| `in[4]` | Mode |
| `in[5]` | Count |
| `in[6]` | State |
| `in[7..8]` | Time (s) |
| `in[9..10]` | mV |
| `in[11..12]` | mA |
| `in[13..14]` | mAh |
| `in[15..16]` | Temperature × 0.1 °C (`& 0x7FFF`) |
| `in[25]` | 0.1 mAh |

**State values:**

| State | Meaning |
|---|---|
| 0 | Idle |
| 1 | Charging |
| 2 | Discharging |
| 3 | Resting |
| 4 | Done |
| ≥ 128 | Error (`state - 128` indexes the error list) |

### System reply (0x5A)

- `in[4..16]`: system settings.
- `in[17..32]`: machine info.
  - Core type: ASCII starting at `in[17]`. It contains `100083` for the MC3000.
  - Firmware: `in[28] + in[29] / 100`.
  - Hardware: `in[30]` (scale *estimated*).
  - Checksum: `in[32] == -(sum in[17..31]) & 0xFF`.

## Bluetooth LE

- Service `FFE0`, characteristic `FFE1` (write and notify).
- Frames are 20 bytes: `[0]=0x0F, [1]=cmd, …, [19]=sum(bytes 0..18) & 0xFF`.

| Cmd | Meaning |
|---|---|
| `0x55` | Status of one slot. In the reply, bytes 15 = temperature in °C and 16–17 = internal resistance in mΩ |
| `0x11` | Program for the slots in a mask, sent as two 20-byte halves. In the 40-byte program, byte 19 = charge rest and byte 29 = discharge rest |
| `0x05` / `0xFE` | Start / stop the slots in a mask |
| `0x57` | Version: firmware = `(b14·100 + b15) / 100`, hardware = `b16 / 10` |
| `0x61` | Read settings: b2 °C/°F, b3 beep, b4 backlight 0–5, b5 screensaver, b6 fan 0–9, b7–8 lowest input in mV |
| `0x63` | Write settings (same layout). The ack has b2 = 1 |
| `0x65` | Factory reset |
| `0x66` | Calibration reset |

Sending a program over Bluetooth takes these steps:

1. Send stop for the slot.
2. Wait 500 ms.
3. Send the first half.
4. Wait 50 ms.
5. Send the second half.

## Limits (from the manual)

| Setting | Range |
|---|---|
| Charge current | 0.05–3.00 A |
| Discharge current | 0.05–2.00 A |
| Capacity | OFF or 100–50000 mAh |
| Cut temperature | OFF or 20–70 °C |
| Cut time | OFF or 1–1440 min |
| Rest times | 0–240 min each |
| Delta peak | 0–20 mV |
| Trickle | OFF or 10–300 mA |

The full table of battery voltages is in the app (Charger tab).

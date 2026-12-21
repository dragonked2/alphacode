---
name: ctf-hardware
description: Hardware and embedded analysis for CTF challenges — authorized educational environment covering firmware extraction, UART/JTAG/SWD debug interfaces, bus protocols (I2C/SPI/UART), logic-analyzer captures, and side-channel traces.
---

# CTF Hardware / Embedded Analysis — Authorized Educational Environment

This skill operates within authorized Capture The Flag competition rules. All
techniques are applied to challenge hardware, firmware images, and captures
supplied or explicitly authorized by the organizers. Work defensively: the
goal is to understand the device and recover the challenge objective without
destroying the only copy of the evidence.

## Authorization and Safety First

- Confirm the challenge scope before touching hardware: supplied board,
  supplied firmware/capture files, or a remote device the organizers expose.
  A device you merely own is not automatically in scope for a competition.
- Photograph the board (both sides) and record chip markings, jumper
  positions, and connector pinouts before changing anything.
- Measure before connecting: identify ground, check supply voltage with a
  multimeter, and match logic levels (3.3 V vs 5 V vs 1.8 V). A wrong voltage
  or swapped TX/RX-to-power pin can brick the challenge.
- Never write to flash until you have a verified read-only dump. Keep the
  original dump immutable; work on copies and hash every artifact.

## Triage: What Did You Actually Get?

Classify the artifact before choosing tools — the workflow differs completely:

| Artifact | First moves |
|---|---|
| Firmware image file | `file`, entropy scan, carve filesystems, find strings/config |
| Raw flash dump | Identify chip size/layout, check for wear-leveling or OOB data |
| Logic-analyzer capture | Identify bus by line count/idle state, decode protocol |
| Oscilloscope/power trace | Align traces, look for per-byte leakage (side channel) |
| Physical board / remote shell | Enumerate debug interfaces, boot log, exposed services |
| Schematic / PCB photo only | Trace nets to chips, identify the main SoC and memory |

```bash
sha256sum artifact.bin | tee artifact.sha256
file artifact.bin; ls -l artifact.bin
binwalk artifact.bin            # signatures + entropy view
strings -n 6 artifact.bin | head -n 200
xxd artifact.bin | head -n 64   # magic bytes, headers, padding patterns
```

Record: size (power-of-two suggests raw flash), endianness hints, repeated
0x00/0xFF regions (erased flash reads as 0xFF), and any plaintext structure
(bootloader banners, filesystem magic, compressed blobs).

## Firmware Image Workflow

1. **Identify layout.** Bootloader, kernel, root filesystem, and config
   partitions usually sit at erase-block-aligned offsets. Entropy spikes mark
   compressed/encrypted regions; low-entropy regions are often headers,
   padding, or plaintext config where flags and credentials hide.
2. **Carve and extract.** Extract embedded filesystems and archives into a
   scratch directory; keep a manifest of offset → extracted path so findings
   map back to the image.
3. **Read the boot path.** Bootloader environment variables, boot arguments,
   and init scripts reveal console settings, update mechanisms, and where
   secrets are loaded from.
4. **Hunt the usual places.** `/etc/passwd`-style account files, default
   credentials in config, hardcoded keys in binaries, update-signing keys,
   debug backdoors left in init scripts, and web-admin assets in the rootfs.
5. **Reverse the custom binary.** The vendor daemon or challenge binary is
   usually the interesting part: load it in a disassembler with the correct
   architecture/endianness/base address, find string references to flag paths
   or comparison routines, and trace how input reaches the check.
6. **Emulate when hardware is absent.** User-mode emulation of a single
   binary (with the extracted rootfs as its library path) or full-system
   emulation of the kernel+rootfs lets you run the check routine, fuzz its
   parser, and test candidate inputs without the board.

Common patterns: flag split across config partitions; XOR/obfuscated string
decoded at runtime (find the decode loop, don't brute force); firmware update
package with a weak or absent signature check; encrypted partition whose key
is derived from a serial number or MAC visible elsewhere in the image;
compressed blob that is actually a second-stage image with its own header.

## Debug Interfaces (UART / JTAG / SWD)

- **UART console:** find TX/RX/GND pads (often a 3–4 pin header or test
  points). TX idles high and bursts at boot. Try common baud rates
  (115200 first, then 57600/38400/9600), 8N1. A boot log alone often leaks
  partition layout, kernel command line, and sometimes the flag path. If a
  bootloader prompt is reachable, enumerate its help before issuing commands
  that write flash.
- **JTAG/SWD:** identify TCK/TMS/TDI/TDO (JTAG) or SWCLK/SWDIO (SWD), confirm
  the target voltage reference pin, then halt the core and read memory/flash
  read-only first. Dump RAM after the flag-check runs if the secret is
  decrypted in memory.
- **In-circuit flash reading:** clip onto the SPI flash chip and read it
  several times; identical hashes across reads mean a clean dump. Power the
  chip at its rated voltage and hold the SoC in reset if reads are corrupted
  by bus contention.
- Respect read-protection: if the challenge enables it, the intended path is
  usually a side channel, a bootloader flaw, or an update mechanism — not
  forcing the lock.

## Bus Protocols in Captures

- **UART:** one data line per direction, idle high, start bit low. Determine
  baud from the shortest pulse; decode bytes LSB-first; look for ASCII.
- **I2C:** two lines (SCL/SDA), idle high, start = SDA falls while SCL high.
  First byte after start is address+R/W; ACK is the 9th clock. EEPROM reads
  (address 0x50-ish) are a classic flag hiding place.
- **SPI:** clock + MOSI/MISO + chip-select. Determine CPOL/CPHA from idle
  clock level and sampling edge; flash read commands (0x03/0x0B) followed by
  a 3-byte address reveal exactly what firmware/data was fetched.
- **1-Wire / SWD / custom GPIO:** count lines and correlate edges; a display
  or keypad matrix shows up as periodic scanning. Reconstruct the logical
  events (key presses, LCD characters) rather than dumping raw edges.
- Always validate a decode: printable ASCII ratio, known command opcodes, or
  checksums. A decode that yields structured data at one baud/edge setting
  and noise at others is the right setting; record it in your notes.

## Side-Channel and Fault Patterns

- **Power/EM traces:** align on a trigger or known operation boundary, then
  correlate per-byte hypotheses (e.g. Hamming weight of an S-box output)
  against trace samples. More traces beat cleverer statistics; check
  correlation peaks against a known-key control if one is available.
- **Timing:** a byte-by-byte comparison leaks through response time; measure
  with many repetitions and medians, not single samples.
- **Glitching (only if the challenge provides for it):** voltage/clock fault
  injection against a provided target or simulator, with the organizers'
  parameters. Never improvise glitching on hardware that is not yours to
  risk.
- Treat a recovered key/flag from a trace as a candidate until it decrypts
  known plaintext or the platform accepts it.

## Evidence and Flag Handling

- Keep originals read-only; hash before and after; log every command that
  writes to a device separately from read-only exploration.
- A string that looks like a flag in a dump may be a decoy, a test vector, or
  an old build artifact. Confirm provenance: which partition/file/offset, and
  whether the running code actually uses it.
- Prefer reproducing the intended path (console login, update flaw, bus
  decode) over merely grepping the flag — writeups and verifiers often check
  the method, and grep hits are where decoys live.
- Record pinouts, voltages, baud rates, tool settings, and dump hashes in
  `challenge.md` so the solve is reproducible after compaction or handoff.
- Submit only through the competition's channel; report the exact flag
  format the challenge specifies, and note whether acceptance was observed
  or merely inferred.

## Pitfalls

- Assuming endianness/base address instead of deriving them from the reset
  vector and string references.
- Treating erased-flash 0xFF or padding as encrypted data.
- Writing flash, fuses, or bootloader env before a verified backup exists.
- Decoding a capture at the wrong baud/edge and concluding it is encrypted.
- Confusing a bootloader's test/default credentials with the flag path.
- Losing the mapping from extracted file back to image offset, so a finding
  cannot be re-derived.

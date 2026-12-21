---
name: ctf-mobile
description: Mobile application analysis for CTF challenges — authorized educational environment covering Android (APK/AAB, DEX, native libraries) and iOS (IPA, Mach-O) static analysis, runtime instrumentation on challenge devices/emulators, and mobile API interaction.
---

# CTF Mobile Analysis — Authorized Educational Environment

This skill operates within authorized Capture The Flag competition rules. All
techniques are applied to challenge applications, devices, emulators, and
backends the organizers supply or explicitly authorize. Analyze defensively:
understand what the app trusts, where it stores secrets, and which check the
challenge intends you to defeat.

## Authorization and Setup

- Work on the supplied APK/IPA, emulator image, or test device — not on
  production apps or other users' accounts. Backend interaction stays within
  the challenge's stated scope and rate limits.
- Hash the package on receipt and keep the original untouched; unpack and
  patch copies.
- Prefer an emulator or dedicated test device you can snapshot and reset.
  Note OS version, architecture (arm64 vs x86_64 emulator), and whether the
  environment is rooted/jailbroken, since checks behave differently in each.
- Use challenge-provided test accounts. If the app talks to a backend, record
  endpoints and request shapes before modifying traffic.

## Triage: What Did You Actually Get?

| Artifact | First moves |
|---|---|
| APK / AAB | Manifest, permissions, components, DEX + native libs inventory |
| IPA | Bundle layout, Info.plist, Mach-O binaries, embedded frameworks |
| Installed app on device | Package id, version, data directory, exported components |
| Backend URL + app | Capture normal traffic first; map auth and object ids |
| Obfuscated/ packed sample | Identify packer/protector, plan runtime dumping |

```bash
sha256sum challenge.apk
unzip -l challenge.apk | head -n 100        # DEX, .so, assets, resources
# Android: decode manifest/resources, decompile DEX to readable code
# iOS: unzip the IPA, inspect Payload/<App>.app/ and its Info.plist
strings -n 6 <binary-or-dex> | grep -iE 'flag|ctf|secret|key|token' | head
```

Record: package/bundle id, version, min OS, permissions, exported
components, deep links, native libraries, and any hardcoded URLs or keys.
That inventory decides whether the challenge is static-only, runtime, or
backend-focused.

## Android Static Analysis

1. **Manifest first.** Exported activities/services/receivers/providers are
   the attack surface: an exported component that trusts caller-supplied
   extras or URIs is a classic intended flaw. Note `debuggable`, backup
   flags, cleartext-traffic settings, and custom permissions.
2. **Decompile the DEX.** Read the entry activity and follow the flag-check
   path: where input is read, transformed (hash, XOR, AES, native call), and
   compared. Search for string constants, crypto API use, and reflection or
   dynamic code loading that hides the real check.
3. **Native libraries.** `.so` files often hold the actual comparison or key
   derivation. Identify architecture, exported JNI functions, and string
   references; reverse the check the same way as any native binary, noting
   the JNI boundary where Java passes input in.
4. **Resources and assets.** Layouts, raw assets, bundled databases, and
   config files regularly contain endpoints, keys, or flag fragments.
   Obfuscated resource names do not change file contents.
5. **Storage design.** Where would the app put secrets at runtime —
   preferences, SQLite, files, keystore? That tells you what to pull from a
   test device after running it.

Common patterns: flag assembled from string fragments across classes;
comparison against a hash (recover the input space, don't attack the hash);
key hidden in native code or derived from package signature/device id;
root/emulator/debugger checks gating the real code path; exported provider
leaking a database; deep link that skips an auth screen.

## iOS Static Analysis

1. **Bundle layout.** `Info.plist` gives bundle id, URL schemes, background
   modes, and transport-security exceptions. URL schemes and universal links
   are the deep-link surface.
2. **Mach-O binaries.** Check architectures, encryption status (challenge
   IPAs are usually already decrypted), linked frameworks, and Objective-C /
   Swift class and method names — they often name the check directly.
3. **Resources.** Plists, storyboards, asset catalogs, bundled databases, and
   config files mirror the Android asset hunt.
4. **Keychain and storage expectations.** Note what the app would store in
   the keychain, user defaults, or files, to target runtime extraction.
5. **Swift/ObjC reversing.** Follow the view-controller or view-model that
   owns the flag check; look for crypto calls, string construction, and
   jailbreak/debugger checks along that path.

## Runtime Analysis (Challenge Device / Emulator)

- **Observe before modifying.** Run the app normally, exercise the flag-check
  UI, and watch logs, filesystem changes, and network traffic. Many checks
  log their own intermediate values in challenge builds.
- **Pull app data.** On a test device/emulator, extract the app's private
  storage (preferences, databases, files) after use and diff against a fresh
  install to see what the check wrote or read.
- **Instrument the check.** Hook the comparison/crypto functions to log
  inputs and outputs rather than patching blindly: seeing the expected value
  or the derived key at runtime settles what static analysis guessed at.
  Hook at the narrowest boundary (the compare call, the decrypt return) to
  keep output readable.
- **Bypass environment checks deliberately.** Root/jailbreak, emulator,
  debugger, and certificate-pinning checks are usually the gate, not the
  goal. Identify each check, neutralize it in your test environment, and
  record which ones existed — a writeup that skips this cannot be reproduced.
- **Patch as a last resort.** If you patch a branch to reach the success
  path, confirm what the unpatched check compared; a patched "success"
  screen without the real flag value is not a solve.
- **Packed/protected apps:** let the app unpack itself in memory, then dump
  the decrypted DEX/binary from the running process on your test device.

## Mobile Backend Interaction

- Capture the app's normal API traffic (through a proxy you control, on your
  test device) before sending anything unusual. Map auth tokens, object ids,
  and which parameters the server actually validates.
- Typical intended flaws mirror web/API challenges with a mobile twist:
  object ids the app never exposes in UI, admin endpoints hidden in code but
  callable directly, weak token checks, or a flag endpoint that trusts a
  client-supplied "solved" flag.
- Replay and modify requests only against the challenge backend, with your
  test account, and keep request/response evidence for the writeup.
- If pinning blocks your proxy, that is a designed step: locate the pinning
  code statically, then decide between instrumentation and patching in your
  test environment.

## Evidence and Flag Handling

- Keep the original package hash, decompiler output, hook scripts, and
  captured traffic together; note app version and device/emulator build for
  every runtime observation.
- A flag-shaped string in resources or strings output may be a decoy or a
  test fixture. Confirm it is the value the check compares against, the
  server returns, or the platform accepts.
- Distinguish three states in notes: candidate found statically, value
  observed at runtime, and flag accepted by the platform. Only the last is
  a confirmed solve.
- Do not exfiltrate data from devices or accounts outside the challenge;
  test-account data you created is the evidence set.
- Submit through the competition channel in the exact specified format.

## Pitfalls

- Reading decompiled code as ground truth when obfuscation renamed or
  inlined the real logic — verify against runtime behavior.
- Attacking a hash comparison instead of finding the input construction.
- Forgetting native code: the Java/Swift layer may only be a shell.
- Assuming emulator behavior matches a physical device for integrity checks.
- Patching to a success screen and reporting a flag never actually seen.
- Losing track of which backend responses came from your test account versus
  seeded challenge data.

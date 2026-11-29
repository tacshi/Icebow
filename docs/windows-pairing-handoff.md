# Pairing on Windows: what to test

Handoff, 2026-11-29. Pairing by 8 digits is built and tested on macOS and in the iOS simulator.
On Windows it compiles and passes clippy, and nothing has run there yet. This is what to check
on a real Windows PC, and what to send back.

How pairing works is in [protocol.md](protocol.md), "Pairing by code". In short: a host that
shows a code announces itself on its network by Bonjour; a device given the digits looks for
it, and the two check the digits with SPAKE2. The digits only work on the host's own network. A
computer elsewhere pairs by the long code instead.

## What is new on Windows

- `crates/tern-link/src/nearby/windows.rs`: Bonjour through Windows' own DNS-SD
  (`DnsServiceRegister`, `DnsServiceBrowse`, `DnsServiceResolve` in `dnsapi.dll`, from
  Windows 10 1809). The DNS Client service does the talking, so `ternd` doesn't share the
  mDNS port with it.
- A Windows host announces itself while a code is up, as `_tern._udp`, named `tern-` and the
  start of its key. The record holds its key (`id`) and its addresses (`at`). Its SRV names the
  computer's own host name (`MyPC.local`): the DNS Client answers no other name with an
  address, and a record whose host has no address never resolves.
- A Windows computer that is given another computer's digits looks for it the same way.

## What you need

- A Windows 10 (1809 or later) or Windows 11 PC, with Rust and this repository.
- An iPhone with Tern on it. Build it from a Mac with `scripts/run-ios.sh`.
- An Android phone with Tern on it, if you can. There's no script yet, so use
  `nsh package --target android` and install with `adb`. Android finds hosts with its own
  NsdManager, which hasn't run on a real phone yet either.
- All of them on the same Wi-Fi, on a network that isn't a guest network keeping devices apart.
- A Mac on that network helps: `dns-sd -B _tern._udp local.` there shows which Tern hosts are
  announcing.

## 1. The automatic tests

In the repository on the PC:

```powershell
cargo test -p tern-link
cargo build -p ternd --examples
cargo test -p ternd --test computers --test errands
```

The second line builds the scripted agent the `ternd` tests start. Asked for by `--test`,
cargo builds no examples.

- `nearby::tests::a_host_that_announces_itself_is_heard_until_it_stops` announces a host
  through DNS-SD, looks for it, and checks it goes when dropped.
- `one_call_pairs_two_computers_both_ways_and_says_why_when_it_cannot` pairs two hosts on
  the PC by their digits.
- CI runs both on `windows-latest`. A failure there is worth looking at first.

## 2. A Windows host and a phone, by digits

Start a host on the PC with relays off, so that nothing leaves the network:

```powershell
$env:TERN_RELAY = "off"; cargo run -p ternd -- serve
```

In a second PowerShell window:

```powershell
cargo run -p ternd -- invite
```

It prints the digits (`1234 5678`), and a long code under them.

1. **The firewall.** The first time `ternd` listens, Windows asks whether to allow it. Allow
   it on private networks. If nothing asked, or it was denied, phones can't reach the host.
   First check that the Wi-Fi is a private network: `Get-NetConnectionProfile` says
   `NetworkCategory`. If it says `Public`, a rule for private networks does nothing there. Set
   it to Private in Settings (Network & internet, Wi-Fi, the network, Network profile type).
   Then add a rule, from an administrator's PowerShell, and try again:
   ```powershell
   New-NetFirewallRule -DisplayName "Tern host" -Direction Inbound -Action Allow -Profile Private -Program (Resolve-Path target\debug\ternd.exe)
   ```
2. **Seen on the network.** On the Mac, `dns-sd -B _tern._udp local.` lists `tern-…` from the
   PC while the code is up. It should be gone within a few seconds of the code being used.
3. **iPhone.** Open Tern on the phone (it shows "Pair with your computer"), allow local network
   access when asked, and type the digits. Expected: "Pairing…" for two or three seconds, then
   the host's name at the top with a teal dot.
4. **Android.** The same, with a code made by another `ternd invite`.
5. **Wrong digits.** Make a new code and type wrong digits three times. Expected: "That is not
   the code the computer shows. 2 tries left.", then "1 try left.", then "it was the last try".
   After that the right digits find no computer, and the `dns-sd` listing loses the host.
6. **After pairing.** Stop and start `ternd serve` again. The phone should come back by itself,
   with no code.

## 3. Two computers, both ways

On a Mac running `ternd serve` on the same network:

- On the PC, `cargo run -p ternd -- pair 1234 5678` with the Mac's digits. Expected: "… and this
  computer now see each other's sessions."
- The other way round: a new code on the PC, then `ternd pair` with its digits on the Mac.
- Each computer's Settings, under Devices, should then show the other.

## 4. A long code from another network

Put the phone on mobile data, or use a computer on another network. Start the PC's host
without `TERN_RELAY=off`, so that it uses a relay. Then:

- Digits typed there should fail with "No computer on this network is showing a pairing code."
- The long code that `ternd invite` printed, pasted on the other computer (Settings, Add a
  computer…, Paste a long code; or `ternd pair <long code>`), should pair it.

## What could go wrong

- **Memory and callbacks in `windows.rs`.** Records made with `DnsServiceConstructInstance`
  are freed only after `DnsServiceDeRegister` says it's done. If `ternd` crashes when a code
  ends, is used, or the host stops, look there first.
- **Group policy.** Some company PCs turn mDNS off (`EnableMDNS` = 0 under
  `HKLM\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient`). Then nothing is announced, and
  only the long code works.
- **More than one network adapter** (VPN, Hyper-V, WSL). The DNS Client answers the host's
  name with its address on the network the question came in on. Tern's own `at` holds
  loopback and one more address: the one a packet to the internet leaves by. A phone on a
  network that isn't that one times out. Note which adapters the PC has, and which one
  `Find-NetRoute -RemoteIPAddress 192.0.2.1` names.
- **The DNS Client service** (`Dnscache`) must be running.

## What to send back

For each numbered step: passed or failed, with what was shown. Also include:

- the Windows version (`winver`);
- the output of `ternd serve` and `ternd invite`;
- the `dns-sd -B` listing, if there was a Mac;
- screenshots from the phones.

## What happened on the first Windows PC, 2026-11-29

Windows 11 Pro 26H2 (build 26300). Wi-Fi, plus Tailscale, WSL's Hyper-V adapter and some
link-local ones; the Wi-Fi is the way out. DNS Client running, no mDNS policy. No phone and
no Mac: a short Python script that asks `_tern._udp.local` by multicast on the Wi-Fi stood in
for `dns-sd -B`, and two or three hosts on the PC, each with its own `TERN_HOME`, stood in for
the other computers.

**Step 1 failed, and is fixed.** `a_host_that_announces_itself_is_heard_until_it_stops` heard
nothing. The host was announced and heard, but never resolved. The SRV named `tern-….local`,
which the DNS Client answers no address for, and `DnsServiceResolve` waits for an address, so
every resolve was cancelled after its second. The record now names the computer's own host
name, and gives no address of its own. It would likely have stopped Android too, since
NsdManager resolves the host's address as well; that is not tried. CI's Windows runner passed
this test with the old record, so the two Windows don't answer alike.

Also fixed on the way:

- `ternd pair` panicked on every system ("Cannot start a runtime from within a runtime"):
  `main` runs in tokio, and pairing waits on the link's own runtime. It now pairs on a thread
  of its own. The computers test pairs through the `ternd` program now, so this is tested.
- The `ternd` tests looked for `examples/scripted_agent`, which on Windows is
  `scripted_agent.exe`, and the scripted agent read the folders it was given with `/` only.
  CI's Windows job failed on the first, before it reached any of the pairing tests.
- On Windows and Linux, `nearby`'s `Said` was never used: a warning, an error under clippy's
  `-D warnings`.

After the fixes, on this PC:

| Step | |
| --- | --- |
| 1. `tern-link` | 16 passed. The nearby test, 4 runs out of 4. |
| 1. `computers`, `errands` | 6 passed. |
| 2. Firewall | Not tried. No rule for `ternd.exe` was made, and this PC's Wi-Fi is Public. |
| 2. Seen on the network | Passed: PTR, SRV (`<host>.local:<port>`), TXT `id` and `at`, A on the Wi-Fi. Gone within a second of a pairing. |
| 2. iPhone, Android | Not tried: no phones. |
| 2. Wrong digits | Passed, between two hosts on the PC: "2 tries left.", "1 try left.", "it was the last try". Then not announced, and the right digits find no computer. |
| 2. After pairing | Not tried. |
| 3. Two computers | Passed, two hosts on the PC: `ternd pair` with the digits, 1.7 s. The other way round says "This device already sees that computer." |
| 4. Long code | Passed on the same PC with relays off, 0.2 s. Not tried from another network. |

Then the rest of CI's Windows job, which has nothing to do with pairing, also fixed:

- A file attached to a session reached the agent as `file://C%3A%5CUsers…`, an address no agent
  can follow. It is `file:///C:/Users/…` now, and `file://nas/share/…` for a shared folder.
  Paths the host resolves lose the `\\?\` Windows begins them with, so a folder attached where
  it is reads as `C:\…` to the agent and to devices. The scripted agent reads a `file:` address
  properly too.
- An agent named by its own command went by its program's file name: on Windows
  `scripted_agent.exe`, or `claude.cmd`. On Windows a name ending in `.exe`, `.cmd` or `.bat`
  is said without it.

`cargo test -p tern-proto -p tern-link -p tern-client -p ternd`, as CI runs it: 99 passed, 1
ignored (it needs iroh's public relays), none failed, on this PC. Clippy and fmt are clean.

Still to do with a phone and a Mac: steps 2 to 4 as written above.

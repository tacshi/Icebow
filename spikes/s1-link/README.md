# Spike S1: the link

Run on 2026-11-28 with iroh 1.5.0 and NSH 0.7.2. Throwaway code.

**Question.** Can a device reach its host over iroh and get the three things
Mayfly needs from it: the host's terminal, a page served on the host, and a
signed surface package, with pairing by a secret and no service in between?

**Answer.** Yes between two processes on the Mac, and between the Mac and a
client app built with NSH. It also works in the iOS simulator, with one gap: the Return key did not
reach the shell there. Real phones on another network, sleep and wake on a
real device, and Android are not yet tried: they need a phone in hand.

![The host's terminal, a tunnelled page and a delivered surface in the iOS simulator](evidence/ios-terminal-page-surface.png)

## What was built

| Folder | What |
| --- | --- |
| `link/` | A library and two programs. `linkd` is the host: an iroh endpoint with no relay and no lookup service, a shell in a PTY shared by every device, a tunnel to one loopback port, and the signed packages from spike S0. `linkc` is a device with no screen, to test the link alone. |
| `app/` | A Rust NSH app, the device. One screen: NSH's `Terminal` view on the host's shell, a web view on a page served on the host, and the S0 surface slot fed by a package that arrived over the link. |

The protocol is the smallest that works: one connection per device, one
stream per thing. Every stream starts with a short header (`hello`, `term`,
`tcp`, `package`), then carries raw bytes.

```
device                                   host
  │  hello {secret from the ticket}  ─────▶  remembers the device's id
  │  term {cols, rows}               ◀────▶  the PTY: replay, then live
  │  tcp {port}   (one per connection) ◀──▶  127.0.0.1:port on the host
  │  package {name}                  ◀─────  the signed .nshpkg
```

## Results

| # | Check | Result | Evidence |
| --- | --- | --- | --- |
| 1 | Pair with the secret from the ticket; no account, relay or lookup service | Pass | `paired with studio-mac`; the endpoint is built with relays disabled and only the ticket's addresses |
| 2 | A device with the wrong secret is turned away | Pass | `LINK_WRONG_SECRET=1 linkc …` ends with `the host refused the pairing: no: wrong secret`; `host.rs` also refuses every stream but `hello` from an id it has not paired |
| 3 | The host's shell reaches the device, and typing reaches the shell | Pass | `linkc` typed `echo link-$((6*7))` and read `link-42`; the app logged `the terminal showed the answer to what was typed` |
| 4 | NSH's `Terminal` view shows it and reports its size | Pass on macOS | `terminal attached at 52x10`, the size the view measured |
| 5 | The shell never waits for a device | By design, not stressed | The PTY reader writes to a ring and a broadcast; a device that lags is sent the ring again. No slow device was simulated |
| 6 | A page on the host's loopback loads on the device through the tunnel | Pass | `linkc` fetched 110,740 bytes with `HTTP/1.0 200 OK`; with the app's web view the host logged `carrying a TCP connection to loopback port 4173` |
| 7 | A signed package arrives intact and verifies | Pass | `cmp` equal to the original; `nsh verify … valid` |
| 8 | That package runs as a surface on the device, with the root key from the pairing | Pass on macOS | `the package from the link verified; running …`, then the granted call and both refusals as in S0 |
| 9 | The same in the iOS simulator | Pass, except the Return key | `evidence/ios-terminal-page-surface.png`: paired, the Mac's shell in the terminal view (attached at 44x10), the prototype page loaded through the tunnel, and the surface from the delivered package. Characters typed in the simulator (`echo from-the-phone`) appeared at the Mac's prompt. Return, sent by the simulator tool as a key and as a newline, did not run the command |
| 10 | A device that drops comes back and sees the terminal as it is | By design, not exercised | The app dials again every 1.5 s and the host replays; no drop was forced |
| 11 | A real iPhone and an Android phone on another network, through sleep and wake | Not run | Needs devices, a signing identity, and a decision on relays |

## What we learned

- **iroh needs nothing in between for the same machine or network.** With
  relays and lookup off, the ticket's addresses are enough. Across networks a
  relay is needed for the first contact and when hole punching fails, which is
  the decision still to make: iroh's public relays, or one we run.
- **One QUIC stream per thing is as simple as hoped.** The tunnel is twenty
  lines: join the two halves of a stream and copy bytes both ways. Nothing
  about HTTP is parsed, so WebSockets and server-sent events pass.
- **The terminal view works over a network as designed.** It runs no
  program; bytes in, typed text out. The host keeps the last 64 KB and
  replays it on attach, which stands in for the real screen snapshot (S5).
- **Signals stay on the engine thread.** The link runs on its own tokio
  runtime in a thread and talks to the UI through two channels; NSH's
  `spawn` drains one on the engine thread.
- **Delivery and trust compose.** The ticket carries the host's signing
  root, so the device that pairs can verify surfaces at once: the S0 slot ran
  a package it had only just received.
- **Return on a phone is unresolved.** NSH's terminal view takes typed text through a hidden input and maps the Enter key for hardware keyboards. In the simulator, text arrived and Return did not. It may be how the test injected the key, or a gap in the view on iOS; a real keyboard on a real phone will tell, and it belongs to S5. The first tap, on an empty part of the view, also did not give it focus; a tap on a line of text did.
- **An honest gap:** the shell here is the spike's own. Whether an agent's
  commands can run in a shell the daemon owns is S2's question.

## Run it

```sh
cd spikes/s1-link/link && cargo build --features host
cd .. && ./link/target/debug/linkd ../s0-growing 4173     # needs something serving on 127.0.0.1:4173
./link/target/debug/linkc 4173 pulls-2.nshpkg             # the device with no screen
cargo run --manifest-path app/Cargo.toml                  # the device with one, on the Mac
(cd app && nsh run --target ios)                          # and in the iOS simulator
```

`linkd` writes `ticket.txt`, which stands in for the QR code. For a phone on
the same network, start `linkd` with `LINK_ADDR=<the Mac's address>`.

## Next

1. Run it on a real iPhone and an Android phone, on Wi-Fi and on mobile data,
   through sleep and wake. This needs a relay decision first.
2. Force the failure cases not yet forced: a stalled device, a dropped link.
3. Replace the 64 KB replay with a real screen snapshot (S5).

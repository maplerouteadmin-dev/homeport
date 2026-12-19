# Local play over your network

Status: on, always (as on a console). Animal Crossing 3.0.3: a whole
visit played between a PC and a Steam Deck, either one hosting
(December 2026; see "Known" below).

On a Switch, "local play" (Animal Crossing's airport, Pokémon's Y-Comm,
link trades and battles) uses `nn::ldn`: a wireless network the consoles
make between themselves. Homeport carries that network over your home
network instead, the way ldn_mitm does on a modded console, and speaks the
same protocol, so it plays with:

- other computers or Steam Decks running Homeport,
- consoles running ldn_mitm, and emulators in their ldn_mitm/LAN mode,

on the same network. Nintendo's servers are never contacted.

## Settings

Nothing to turn on: every game can use local play. Optional, in the
settings file (`input.toml` in `%APPDATA%\swrc` on Windows,
`~/.config/swrc` elsewhere):

```toml
[network]
# address = "192.168.1.5"     # optional: this machine's address
# peers = ["192.168.1.20"]    # optional: a friend's address to search
```

`SWRC_LDN=0` turns it off (for tests).

- Both sides need **the same game and the same update**. A Homeport game
  on another update is left out of the search (the log says which update
  it runs). Different DLC is allowed and only noted in the log.
- **Firewall:** the first time a game hosts or searches, Windows asks
  whether to let it through: allow it on **private** networks. Homeport
  does not add firewall rules itself. Linux and the Steam Deck need
  nothing by default.
- Ports: UDP and TCP 11452 (finding and joining), and the game's own UDP
  port.
- Wi-Fi "client isolation" (common on guest networks) stops it.

`peers` (or `--ldn-peer`) is for networks that carry no broadcasts, such
as some VPNs (Tailscale): searches also go to those addresses directly.

## Super Mario 3D World

On the map, press **R** (Local/Online) > **Local Wireless Play**. One
player chooses **Create Room**, the others **Join Game** and pick the room
from the list. Everyone chooses a character; the host presses A to start.
The host's save file is used, and progress is saved only to it.

- Everyone needs their own copy with update 1.2.2.
- Bowser's Fury has no local wireless play (two players share one
  machine there).

Tested in December 2026 with two copies on one PC: room found, joined, both
on the World 1 map as Mario and Luigi, World 1-1 played together with both
pictures matching, 60 fps on both. Not tested yet: two real machines, three
or four players, a whole level to the flag.

## Civilization VII

Choose **Multiplayer > Wireless**. No 2K account is needed.

- Everyone needs their own copy with the same update and DLC.
- Play on the same network, or on a VPN such as Tailscale that every player
  is on. On Windows, allow Homeport on private networks in the firewall.
- A player who drops can rejoin from the game list and gets their own seat
  back. If joining fails with "Host connection lost", try again.
- For long games, use a turn timer.

Tested in December 2026 with copies on one PC: two and three players, a game
to turn 40, a player dropping and rejoining, and a simulated VPN link (30-60
ms delay, 1-2% loss). Not tested yet: two real machines, Wi-Fi, a real VPN,
and the later ages.

## Privacy and safety

Only private (192.168.x.x, 10.x.x.x, 172.16-31.x.x), link-local, CGNAT
(100.64.0.0/10) and loopback addresses get an answer, and the game's
sockets only take packets from the machines in its local play session.
What goes on the wire is what a console sends: the game's own data and
the player name the game supplies. Between Homeport machines a small
extra packet carries the game's title ID, update version and DLC IDs,
nothing else.

## Two copies on one PC (testing)

```
SWRC_LDN=1 SWRC_LDN_IP=127.0.0.1                          swrc run ... --saves saveA
SWRC_LDN=1 SWRC_LDN_IP=127.0.0.2 SWRC_LDN_PEERS=127.0.0.1 swrc run ... --saves saveB
```

Each copy needs its own save; two copies of one save are one player, and
Animal Crossing does not list an island its player already lives on. With
`SWRC_LDN_IP` on 127.x and no peers named, a search asks 127.0.0.1-8. Log
lines starting `ldn:` (searches, joins, state changes) and `vsock:` (the
game's first packets each way) show what happens.

Over a VPN or a bad network, on one PC: `tools/link_sim.py` passes every
packet between the copies late, or drops it (its first lines say how to
start the copies). Each copy then has a 100.100.0.x address of its own, as
on Tailscale; `SWRC_ADDR_ALIAS` maps it to a loopback address, and local
play uses the same table for its own ports.

## Known

- Animal Crossing 3.0.3, two copies on one PC (December 2026): the host's
  "I want visitors > local play > Fling 'em open" creates the network and
  opens the game's UDP port (12345); the visitor's "I wanna fly > local
  play" scans and finds it ("Homeport, same version" in the log), but
  Orville says there are no islands: both copies ran one save, and the
  game hides an island its own player already lives on (Project Dodo saw
  the same). Testing a visit needs two saves with different islands.
- Pokémon Shield 1.3.2, two copies on one PC with local play on: from the
  overworld, Y-Comm hosts a two-player network and scans every couple of
  seconds; each copy finds the other's network. No joins were tried (one
  save on both sides). With local play off Shield boots and polls as
  before.
- The airport's inside is drawn black on this build (the scene renders,
  the final picture does not; the game runs and Orville can be talked to),
  with local play on or off: a graphics issue of its own.
- The game's network code beyond the scan (joining, Pia's traffic) has not
  run here yet; parts of it may not be recompiled ("jump to 0x..., which
  has no recompiled function").
- No settings page in the F1 menu or in Homeport yet.

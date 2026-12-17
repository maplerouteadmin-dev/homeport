# Away from home: save sync and online play

Two features reach past your home network: saves that sync between two
linked computers, and playing online with friends on a server one of you
hosts. Both work over a VPN; online play also works with ports forwarded
on the host's router. Homeport never opens ports itself, and no service
of ours or anyone else's sits in between.

**What is tested** (December 2026): save sync between two separate
networks simulated on one machine, and two copies of Smash playing an
arena match through simulated routers ("Testing" below). **Not yet
tested: a real second network.** The phone hotspot test below does that;
if you try it, tell us how it went.

## Saves

### Before you leave

Homeport's window says whether both computers have the same saves:

- **Saves are up to date on both**: leave.
- **Not synced since you last played**, **Not synced for 3 hours** and
  the like: switch both on at home and press **Sync now**.

### Syncing from elsewhere

Use a VPN that gives each computer a fixed address, such as Tailscale or
WireGuard, on both computers. With Tailscale there is nothing to type:
sync once at home with it on, and the two remember each other's VPN
addresses. With another VPN, open **Saves** > **Away from home**, type the
other computer's VPN address and press **Keep**. Once is enough on one of
the two: whichever finds the other, both end up in step.

The computer at home must be on, with Homeport or its sync helper running.
Ports: TCP 47821 for syncing, UDP 47820 for finding each other at home.
Don't forward them on a router; a VPN doesn't need that.

What happens to saves is the same as at home: a newer copy replaces an
older one after backing it up, and a save played on both is kept as two.

### How it is protected

- Linking makes a 256-bit secret from both computers' random halves, the
  code and a one-time key exchange (X25519), so a recording of the
  linking doesn't give it away.
- Every connection proves the secret both ways, makes new keys from it
  and another one-time exchange (HKDF-SHA-256), and is encrypted with
  ChaCha20-Poly1305, with a counter as the nonce and a key for each
  direction. A recording can't be read later, even by someone who gets
  the secret.
- **Links made with 0.2.0 or older: link the two again once both are
  updated.** 0.2.0 sent both halves in the open, so someone who recorded
  that minute on your Wi-Fi could try the million possible codes and pose
  as one of your computers. Recording alone never reads the encrypted
  traffic.
- The six-digit code protects the linking itself only against guessing
  and listening. Someone active on your home network in that very minute
  could still get between the two. Link at home, not on a public network.
- With a computer still on 0.2.0, sync works as before, checked but not
  encrypted, and only between home addresses (192.168.x.x and the like).
  Elsewhere Homeport says to update both.
- Compiling on a linked PC is checked against the same secret but isn't
  encrypted.

## Online play with friends

One player hosts: **Play online with friends** > **Host for friends**,
then **Friends in other homes**. There are two ways.

### With a VPN

1. Everyone who plays installs the same VPN (Tailscale: the host shares
   their computer with friends, or all join one network) and switches it
   on, friends on the host's own Wi-Fi too.
2. The host presses **Use this computer's VPN address**, then **Copy
   invite**, and sends it.
3. Friends open **Play online with friends**, paste it, **Join**, and
   start the game.

Players connect to each other directly, so every two of them must reach
each other over the VPN, not only the host.

### Without a VPN: forwarded ports

Only the host's router needs this. Forward these to the computer that
hosts, with the same port number outside and inside:

| Protocol | Ports | For |
|---|---|---|
| TCP | 8443 | Signing in, finding each other (encrypted) |
| UDP | 10025, 10125, 11025, 11125 | Checking routers (most games) |
| UDP | 33334, 33335, 34334, 34335 | Checking routers (some, such as Smash) |

Don't forward UDP 47822 (finding a host on the same Wi-Fi) or the
game's own port (the games open the way between themselves).

The host types their home's internet address (the router shows it; a
dynamic DNS name works too) and presses **Use this address**. Friends
paste the invite. Homeport tries the ports when they join, and says which
ones don't answer.

Once forwarded, anyone on the internet can knock. The server needs no
password: whoever finds it can see and join sessions on it. So switch
hosting off and remove the ports when you're done; a VPN avoids all this.

### When it can't work

- **The host's provider shares one internet address among customers**
  (CGNAT, DS-Lite; the router shows an address starting with 100.64 to
  100.127 or 10., or a website shows another one than the router): ports
  can't be forwarded. Use a VPN.
- **Strict networks.** Some routers and many phone networks use another
  outside port for each destination ("symmetric NAT"). From one, players
  can sign in but often can't reach the others: games guess the next
  port, which only helps when the router counts up (simulated: works) and
  not when it picks at random. Homeport says so when you join. Use a VPN.
- **The host's router changes port numbers** of outgoing connections.
  The server sits inside the host's home and can't see that; friends then
  sign in but can't join. Use a VPN.
- **IPv6 only**: not supported; a VPN works.
- **Firewall.** When Windows asks whether Homeport may use the network,
  allow it on private networks.

### The invite

`address#code`: the code is the first 128 bits of the fingerprint of the
host's certificate, so a friend's game talks to that server and no
other. With an address typed by itself, the server met first is the one
trusted from then on.

## The phone hotspot test

This shows whether it works between two real networks. You need a second
computer (a laptop or a Steam Deck), a phone with mobile data, and 20
minutes. Back up first if you worry about saves: Homeport does too.

**Save sync**

1. At home, update Homeport on both and link them again. Switch the VPN
   on on both. Press **Sync now**; both say **Saves are up to date on
   both**.
2. Switch on the phone's hotspot **with the phone's own Wi-Fi off**, and
   connect the second computer to it. Leave the VPN on.
3. Play a game there for a minute, save and close it. It should say
   **Saves are up to date on both** within two minutes, or after **Sync
   now**.
4. At home, open the game's saves: the new one is there. Continue it.
5. Switch the VPN off on the second computer and play again: it should
   say **Not synced since you last played**, and sync once the VPN is back.

**Online play**

1. The computer at home hosts, with the VPN's address. Copy the invite.
2. On the second computer (still on the hotspot, VPN on), paste it and
   join. No warning should show.
3. Start the same game with the same update on both, then meet: a Dodo
   Code in Animal Crossing, an arena in Smash. Play a few minutes.
4. Optional, without a VPN: forward the ports above, switch the VPN off
   on both, host with your home's internet address and send a new invite.
   Many phone networks are strict (Homeport says so when you join); then
   signing in works but playing doesn't. That is the network, not a fault:
   a friend's home Wi-Fi is the better test.
5. Remove the forwarded ports and switch hosting off.

If something fails, note what Homeport said and keep `server.log` (in
`online-server` in Homeport's settings folder) and both games'
`last_run.log`. They hold addresses and players' numbers: look through
them before you share them.

## Testing (for developers)

`tools/nat_sim.py` puts two players in two simulated homes on one PC,
each behind its own router (full cone, port restricted or symmetric), and
prints what got through:

```
swrc-server --https 127.0.0.1:18443 --data DIR --public 203.0.113.1
python tools/nat_sim.py --a port --b symmetric --https 18443
```

The host's home shares the server's "network"; the other player's
sign-in and packets pass a simulated router with its own address. Give the
server `SWRC_NEX_ALIAS=127.0.0.1=10.99.0.3,127.0.0.3=10.99.0.3,127.9.0.2=198.51.100.2`,
and each copy of the game its side's addresses (plus
`SWRC_NIFM_ONLINE=1 SWRC_LDN=1 SWRC_ONLINE_HTTPS_PORT=18443
SWRC_ONLINE_NAT2_OFFSET=1000`):

| | Home A (the host's) | Home B |
|---|---|---|
| `SWRC_ONLINE_SERVER` | `127.0.0.1` | `127.21.0.1` |
| `SWRC_LDN_IP` | `10.99.0.3` | `192.168.50.4` |
| `SWRC_ADDR_ALIAS` | `10.99.0.3=127.0.0.3,198.51.100.2=127.20.0.2` | `192.168.50.4=127.0.0.4,203.0.113.1=127.21.0.1` |

Homeport's command line does what its windows do: `swrc-gui --online host
ADDRESS`, `--online join INVITE`, `--online check INVITE` (which ports
answer), `--online off`; `--sync-now`, `--sync-status`, `--sync-address NAME
ADDRESS`. `SWRC_SYNC_PORT=N` moves save sync to port N (and N+1), to run
two copies on one machine with separate settings folders.

RESULTS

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

### Linking

On one computer click **Link another computer**, **Show a code**; on the
other, type the 8 numbers. A code works once, for 5 minutes, and for five
tries.

**Both need Homeport 0.4.4 or newer to link.** Computers linked before
stay linked and go on syncing, also when only one of them is updated; there
is nothing to do. What you see when one is older:

- The older one shows a code of 6 numbers: the newer one says to update
  Homeport on both.
- The newer one shows a code of 8 numbers: the older one says "The code has
  6 numbers". Update it, then try again.

### Letting a PC compile for others

A PC can compile games for a linked Steam Deck, many times faster than the
Deck alone. The PC's owner decides, under **Link another computer**: **Let
linked computers compile on this PC**. It's off on a new installation. If
you had linked computers before 0.4.4 it starts on, so nothing changes for
them; switch it off if you don't use it. When it's off, the other computer
says so when you press **Prepare game** there.

### How it is protected

- **The code gives nothing away.** Linking uses a password-authenticated
  key exchange (OPAQUE, RFC 9807, from Meta's `opaque-ke`, which was
  reviewed by outside experts). Someone on your network who listens, gets in
  between or pretends to be the other computer can only guess: one guess for
  each try, five tries for a code, out of a hundred million codes. Nothing
  they see helps them guess again later.
- What comes out is a 256-bit secret only the two computers have. Every
  connection proves it both ways, makes new keys from it and another
  one-time exchange (X25519, HKDF-SHA-256), and is encrypted with
  ChaCha20-Poly1305, with a counter as the nonce and a key for each
  direction. A recording can't be read later, even by someone who gets the
  secret.
- **Link again if Homeport says so.** Links made before 0.4.4 go on
  working, and Homeport shows **Link again for a safer connection** beside
  them. Update Homeport on both computers, then link them again with a new
  code. Your saves stay as they are.
- **Unlink** ends everything at once, also what is going on just then (a
  game being prepared goes on without the other computer). Do it
  when a linked computer is lost or stolen. If you play online, also ask
  your hosts to press **Let players sign in anew**, since that computer
  could still sign in as you.
- With a computer still on 0.2.0, sync works as before, checked but not
  encrypted, and only between home addresses (192.168.x.x and the like).
  Elsewhere Homeport says to update both.
- **Compiling for others.** What a linked computer sends is compiled on the
  PC, never run there. The PC refuses code that could make the compiler read
  the PC's own files (it lets through no preprocessor commands and no
  assembler commands that name files) and compiler options it doesn't know.
  What this can't rule out is a fault in the compiler itself, so leave the
  switch off for computers you don't trust. The traffic is checked against
  the link's secret but isn't encrypted.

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
each other over the VPN, not only the host. Hosting this way, the server
answers at the VPN's address only, not on your Wi-Fi.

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

Once forwarded, anyone on the internet can knock, but the server signs in
only players with your invite (see "Who can join"). Still switch hosting off
and remove the ports when you're done; a VPN avoids all this. Players who
join you learn each other's internet address: their games connect directly.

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

### Who can join

- **The invite is the key.** It is `address#code-key`. The code is the first
  128 bits of the fingerprint of the host's certificate, so a friend's game
  talks to that server and no other; the key is what the server signs
  players in with. Send it only to people you want to play with. Friends on
  the host's own Wi-Fi don't need it: they find the host by themselves and
  get the key with that.
- **Nobody can play as someone else.** The server remembers each player by
  a secret their Homeport keeps, and takes no one else for that player.
  Your linked computers share it. If a friend can't sign in any more after
  getting a new computer or losing their settings, the host presses **Who
  can join** > **Let players sign in anew**.
- **Each player needs a profile with a number of its own.** Without a
  profile, and with one that comes from before Homeport had profiles, you
  have the same number as everyone else like that; and so has someone who
  copied your settings folder. Two people with the same number count as one
  player, and the second can't sign in. If that happens, make a new profile
  under **Profiles** on one side and play with that one.

**If you hosted before 0.4.4**, your friends can go on playing as they are,
with the old Homeport and the old invite. Homeport replaces the running
server with the new one the next time a game starts. Then:

1. Ask your friends to update to 0.4.4 or newer.
2. Press **Copy invite** and send everyone the new one.
3. Under **Who can join**, switch off **Let in friends who joined before
   Homeport 0.4.4**. Until then, whoever finds your server can sign in, as
   before.

Who hosts for the first time with 0.4.4 has that switched off from the
start. Friends with an older Homeport then can't play: pasting a new invite
there says that part of it is missing, and with the address alone the game
gives a connection error. They need to update.

The server also has limits, far above what games need: on the size of a
request, on what it keeps for one player and in all, on connections from one
address, and on its log. The log holds players' numbers and addresses, but
no passwords, session codes or messages.

## The phone hotspot test

This shows whether it works between two real networks. You need a second
computer (a laptop or a Steam Deck), a phone with mobile data, and 20
minutes. Back up first if you worry about saves: Homeport does too.

**Save sync**

1. At home, update Homeport on both. Switch the VPN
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
answer, whether the invite is good), `--online old-friends on|off`,
`--online forget-players`, `--online off`; `--link CODE`, `--show-code`,
`--let-compile on|off`; `--sync-now`, `--sync-status`, `--sync-address NAME
ADDRESS`. `SWRC_SYNC_PORT=N` moves save sync to port N (and N+1), to run
two copies on one machine with separate settings folders.

RESULTS

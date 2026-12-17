"""Two homes behind routers, on one machine: a small NAT simulator for
testing online play (docs/away-from-home.md, "Testing").

Home A has the Homeport server (127.0.0.1) and one player (127.0.0.3); its
router forwards the server's ports. Home B has one player (127.0.0.4).
Nothing leaves this machine and no administrator rights are needed.

Every sender sees the other side's router at an address of its own:
  127.20.0.2  home B's router, seen from home A
  127.21.0.1  home A's router, seen from home B
  127.9.0.2   home B's router, seen from the server
so a packet's source is always what that router would really show.

  python nat_sim.py --a port --b symmetric [--ports-a same] [--ports-b random|next]
                    [--closed 33334,...] [--https 8443] [--server-ip 127.0.0.1]

Router types (how incoming packets are let in, what outgoing ones look like):
  full       one outside port per inside port; anyone may send to it
  port       the same, but only addresses and ports already written to may
             answer (most home routers)
  symmetric  another outside port for every address and port written to
             (many phone hotspots)
"""

import argparse
import random
import selectors
import socket
import threading
import time

NAT_PORTS = [p + o for o in (0, 1000) for p in (10025, 10125, 33334, 33335)]

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
for h in "ab":
    ap.add_argument("--" + h, choices=["full", "port", "symmetric"], default="port")
    # Most home routers keep the inside port when it is free. "next" counts
    # up: games guess the port a symmetric router gives next that way.
    ap.add_argument("--ports-" + h, choices=["same", "random", "next"], default="same" if h == "a" else "random", help="outside ports: the inside one kept, random, or counted up")
ap.add_argument("--closed", default="", help="server ports home A's router does not forward")
ap.add_argument("--https", type=int, default=8443)
ap.add_argument("--server-ip", default="127.0.0.1")
opt = ap.parse_args()
closed = {int(p) for p in opt.closed.split(",") if p}

SERVER = opt.server_ip
KIND = {"A": opt.a, "B": opt.b}
PORTS = {"A": opt.ports_a, "B": opt.ports_b}
INSIDE = {"127.0.0.3": "A", "127.0.0.4": "B"}
# (who looks, whose router) -> address
VIEW = {("A", "B"): "127.20.0.2", ("B", "A"): "127.21.0.1", ("S", "B"): "127.9.0.2"}
OTHER = {"A": "B", "B": "A"}

sel = selectors.DefaultSelector()
views = {}  # (viewer, router, outside port) -> socket
maps = {"A": {}, "B": {}}  # key -> [outside port, inside address, {(router, port) written to}]
by_port = {"A": {}, "B": {}}
counts = {}


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def count(what):
    counts[what] = counts.get(what, 0) + 1
    if counts[what] == 1:
        log(what)


def view(viewer, router, port):
    """The socket where `viewer` sees `router`'s outside `port`."""
    k = (viewer, router, port)
    if k not in views:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.bind((VIEW[viewer, router], port))
        s.setblocking(False)
        sel.register(s, selectors.EVENT_READ, k)
        views[k] = s
    return views[k]


def mapping(home, inside, dest):
    """The outside port home's router gives a packet from `inside` to `dest`."""
    key = (inside, dest) if KIND[home] == "symmetric" else inside
    m = maps[home].get(key)
    if m is None:
        port = inside[1]
        if PORTS[home] == "next":
            port = max(by_port[home], default=39999) + 1
        while PORTS[home] == "random" and port == inside[1] or port in by_port[home]:
            port = random.randrange(20000, 60000)
        m = maps[home][key] = [port, inside, set()]
        by_port[home][port] = m
        # Both the other home and the server may now hear from this port.
        view(OTHER[home], home, port)
        if home == "B":
            view("S", "B", port)
        # Games also write to the ports a symmetric router may give next;
        # that opens the writer's own router, so it has to be seen.
        for p in range(port + 1, port + 9) if KIND[home] == "symmetric" else ():
            view(OTHER[home], home, p)
        log(f"router {home} ({KIND[home]}): inside {inside[0]}:{inside[1]} is outside port {port}" + (f" towards {dest}" if KIND[home] == "symmetric" else ""))
    m[2].add(dest)
    return m


def let_in(home, port, source):
    """Who inside gets a packet to this outside port, if anyone."""
    m = by_port[home].get(port)
    if m is None or (KIND[home] != "full" and source not in m[2]):
        return None
    return m[1]


def deliver(home, port, source_router, source_port, data):
    """A packet on the internet reaches home's router at `port`."""
    if home == "A" and port in NAT_PORTS and port not in closed:
        view("S", source_router, source_port).sendto(data, (SERVER, port))
        return
    to = let_in(home, port, (source_router, source_port))
    if to is None:
        count(f"router {home} dropped: {source_router}:{source_port} -> port {port}")
        return
    view(home, source_router, source_port).sendto(data, to)
    count(f"through: {source_router}:{source_port} -> {home}:{port}")


def packet(k, s):
    viewer, router, port = k
    try:
        data, src = s.recvfrom(65536)
    except OSError:
        return  # Windows reports an earlier send nobody took
    if viewer == "S":
        # The server answers home B from one of its ports (through router A).
        if src[0] != SERVER:
            return
        to = let_in("B", port, ("A", src[1]))
        if to:
            view("B", "A", src[1]).sendto(data, to)
        return
    if INSIDE.get(src[0]) != viewer:
        return
    m = mapping(viewer, src, (router, port))
    deliver(router, port, viewer, m[0], data)


def relay(a, b):
    try:
        while d := a.recv(65536):
            b.sendall(d)
    except OSError:
        pass
    for s in (a, b):
        try:
            s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def https():
    """Home B signs in: TCP through both routers to the server."""
    l = socket.socket()
    l.bind((VIEW["B", "A"], opt.https))
    l.listen(16)
    while True:
        c, _ = l.accept()
        s = socket.socket()
        try:
            s.bind((VIEW["S", "B"], 0))
            s.connect((SERVER, opt.https))
        except OSError as e:
            log("the server is not there:", e)
            c.close()
            continue
        for x, y in ((c, s), (s, c)):
            threading.Thread(target=relay, args=(x, y), daemon=True).start()


for p in NAT_PORTS:
    view("B", "A", p)
if opt.https not in closed:
    threading.Thread(target=https, daemon=True).start()
log(f"home A: {KIND['A']}, home B: {KIND['B']}, outside ports {opt.ports_a}, {opt.ports_b}")
try:
    while True:
        for key, _ in sel.select(1):
            packet(key.data, key.fileobj)
except KeyboardInterrupt:
    pass

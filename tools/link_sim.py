#!/usr/bin/env python3
"""Local play between copies on one PC as over a VPN or a bad network: every
packet between them passes here, late or never.

    python tools/link_sim.py CONTROL 2 [UDP PORT...]

Copy N (1, 2, ...) has the address 100.100.0.N in the game and 127.0.1.N on
this PC; what it sends to copy M goes to 127.1.N.M, which is copy M as copy N
sees it. Start copy N with

    SWRC_LDN=1 SWRC_LDN_IP=100.100.0.N SWRC_LDN_PEERS=<127.1.N.M, for each M>
    SWRC_ADDR_ALIAS=100.100.0.N=127.0.1.N,<100.100.0.M=127.1.N.M, for each M>

The ports are the discovery port (UDP and TCP 11452) and the game's own UDP
ports. CONTROL is a file read again and again: "DELAY_MS LOSS_PERCENT
JITTER_MS", or "off" (nothing passes; TCP waits, as on a real network). The
delay is for one way. Counters are printed every 10 seconds.
"""
import heapq
import random
import selectors
import socket
import sys
import threading
import time

PORT = 11452


class Link:
    def __init__(self, control):
        self.control, self.delay, self.loss, self.jitter, self.up = control, 0.0, 0.0, 0.0, True
        self.passed = self.lost = 0

    def read(self):
        try:
            v = open(self.control).read().split()
        except OSError:
            return
        if v and v[0] == "off":
            self.up = False
        elif len(v) >= 3:
            self.delay, self.loss, self.jitter, self.up = float(v[0]) / 1000, float(v[1]) / 100, float(v[2]) / 1000, True

    def late(self):
        return self.delay + random.random() * self.jitter


def pump(link, src, dst):
    """One direction of a TCP connection: whole and in order, only late."""
    queue, done = [], threading.Event()

    def send():
        while True:
            if not queue:
                if done.is_set():
                    break
                time.sleep(0.002)
                continue
            at, data = queue[0]
            if time.time() < at or not link.up:
                time.sleep(0.002)
                continue
            queue.pop(0)
            try:
                dst.sendall(data)
            except OSError:
                break
        try:
            dst.shutdown(socket.SHUT_WR)
        except OSError:
            pass

    threading.Thread(target=send, daemon=True).start()
    while True:
        try:
            data = src.recv(65536)
        except OSError:
            data = b""
        if not data:
            break
        queue.append((time.time() + link.late(), data))
    done.set()


def tcp(link, n, m):
    s = socket.socket()
    s.bind((f"127.1.{n}.{m}", PORT))
    s.listen()
    while True:
        c, _ = s.accept()
        o = socket.socket()
        try:
            o.bind((f"127.1.{m}.{n}", 0))
            o.settimeout(2)
            o.connect((f"127.0.1.{m}", PORT))
            o.settimeout(None)
        except OSError:
            c.close()
            continue
        for a, b in ((c, o), (o, c)):
            threading.Thread(target=pump, args=(link, a, b), daemon=True).start()


def main():
    link, count = Link(sys.argv[1]), int(sys.argv[2])
    ports = [PORT] + [int(p) for p in sys.argv[3:]]
    sel, socks = selectors.DefaultSelector(), {}
    for n in range(1, count + 1):
        for m in range(1, count + 1):
            if n == m:
                continue
            threading.Thread(target=tcp, args=(link, n, m), daemon=True).start()
            for p in ports:
                s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                s.setblocking(False)
                s.bind((f"127.1.{n}.{m}", p))
                socks[n, m, p] = s
                sel.register(s, selectors.EVENT_READ, (n, m, p))
    waiting, order, checked, told = [], 0, 0.0, time.time()
    while True:
        now = time.time()
        if now - checked > 0.1:
            link.read()
            checked = now
        if now - told > 10:
            print(f"passed {link.passed} lost {link.lost} up {link.up}", flush=True)
            told = now
        while waiting and waiting[0][0] <= now:
            _, _, (n, m, p), data = heapq.heappop(waiting)
            try:
                socks[m, n, p].sendto(data, (f"127.0.1.{m}", p))
            except OSError:
                pass
        for key, _ in sel.select(0.001):
            while True:
                try:
                    data, frm = key.fileobj.recvfrom(65536)
                except OSError:
                    break
                if not link.up or random.random() < link.loss:
                    link.lost += 1
                    continue
                link.passed += 1
                order += 1
                heapq.heappush(waiting, (time.time() + link.late(), order, key.data, data))


main()

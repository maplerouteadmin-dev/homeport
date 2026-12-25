# Warmshare on Docker

`swrc-warmshare` shares confirmed pipeline warm-up lists between players. It
stores confirmed keys and, while a key is waiting, shortened random uploader
IDs, the day, and how many IPv4 and IPv6 networks sent it. It never writes player IP addresses to disk. By default a key is shared
only after two different uploaders send it.

## Unraid

Build the image from the repository root in the Unraid terminal:

```sh
docker build -f deploy/warmshare/Dockerfile -t swrc-warmshare:local .
```

In **Docker > Add Container**, use:

- Repository: `swrc-warmshare:local`
- Port: host `8787`, container `8787`, TCP
- Path: container `/data`, host `/mnt/user/appdata/homeport-warmshare`, read/write
- Extra Parameters: `--restart=unless-stopped`
- Post Arguments: `--listen 0.0.0.0:8787 --data /data --min-uploaders 2`

Apply the container, then test it:

```sh
curl http://localhost:8787/
curl http://localhost:8787/warm/v1/01008db008c2c000/A16802625E7826BF83B6F9708E475B912A9AB7DF
```

The first command returns `swrc-warmshare`. The second is a valid title/build
request and returns HTTP 200 with `"keys":[]` until confirmed keys exist. An
unsupported title or build returns HTTP 404.

Game stats (off unless started with `--stats`): see GAME-STATS.md.

## Compose and HTTPS

From this directory, run `docker compose up -d --build`. Data is kept in
`./data`.

Players must reach the service through HTTPS. `Caddyfile.example` shows a
reverse proxy for `warm.example.org`; put Caddy and warmshare on the same
Docker network. Caddy passes `X-Forwarded-For`; start warmshare with
`--behind-proxy --trusted-proxy <Caddy's container address>` so it believes
that header from Caddy (give Caddy a fixed address on the network). Without
it, every player looks like the proxy and shares one rate limit. Never pass
`--behind-proxy` when players can reach port 8787 directly.

## Recommended `docker run` (hardened, public behind Tailscale Funnel)

The service is reached from the internet through a Tailscale sidecar that
shares this container's network (`--network container:homeport-warmshare`)
and proxies to `http://127.0.0.1:8787`. So the service only needs to listen
on loopback inside the container, and no port has to be published at all:

```sh
docker run -d --name homeport-warmshare \
  --restart unless-stopped \
  --init \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges \
  --memory 1g --memory-swap 1g \
  --cpus 1 \
  --pids-limit 128 \
  --log-opt max-size=10m --log-opt max-file=3 \
  -v /mnt/user/appdata/homeport-warmshare:/data \
  swrc-warmshare:local \
  --listen 127.0.0.1:8787 --data /data --min-uploaders 2 \
  --behind-proxy --max-storage-mb 256
```

What each part is for:

- No `-p`: nothing is open on the home network; the only way in is the
  sidecar (which sits in the same network namespace, so `--behind-proxy`
  believes its `X-Forwarded-For` because it comes from 127.0.0.1).
- `--init`: a small init as PID 1, so `docker stop` ends the service at once
  instead of after the 10 s kill timeout (changes are written every 10 s;
  at most the last few seconds of uploads are lost on a stop).
- `--read-only`, `--cap-drop ALL`, `no-new-privileges`: the image already
  runs as the unprivileged `warmshare` user; the only writable place is
  `/data`.
- `--memory 1g` (no swap), `--cpus 1`, `--pids-limit 128`: bounds. The
  service keeps at most `--max-storage-mb` of keys (about that much on disk,
  about 1.5 times it in memory), reads at most 4 uploads at once (some tens
  of MB each), and runs at most 64 connections (one thread each).
- `--log-opt`: the log is one line per upload and never names an address,
  but Docker's log file must not grow without end either.
- `--max-storage-mb 256`: all game builds together. A game makes at most
  about 13 000 keys of under 600 bytes (some 8 MB), so this is room for
  every supported game many times over. When full, the network with the
  most waiting keys loses its older half to make room for others; a network
  that has the most itself gets no more (logged once). Keys already waiting
  can still be confirmed.

`/mnt/user/appdata/homeport-warmshare` must be writable by the image's
`warmshare` user (it is, if the container has written there before).

The sidecar names the warmshare container by its id
(`--network container:<id>`): after recreating `homeport-warmshare`, recreate
the sidecar too (`homeport-warm-ts`, same settings), or it keeps the old,
gone network.

Built-in limits besides the above (see `Limits` in
`crates/swrc-server/src/warmshare.rs`): requests over 16 MB are refused;
the request head must arrive within 10 s and the whole request within 60 s;
per address (IPv6: per /64) 6 uploads and 60 downloads per 10 minutes, per
uploader id 3 uploads per 10 minutes, at most 2 uploads being read at once;
per game build 100 000 confirmed and 100 000 waiting keys and 64 MB, of
which one network may have at most 20 000 waiting; one network at most 32 MB
of waiting keys, all game builds together; at most 256 game builds, of which
one network may have 24 that nobody else sent yet (build ids can be made
up; when all 256 are taken, one without a confirmed key makes room). A key
that no other network sent in 30 days is forgotten.

A key is served only after `--min-uploaders` uploaders from as many
different networks (IPv4 /24, IPv6 /48) sent it, so one person inventing
uploader ids can't confirm keys alone. A home that has both IPv4 and IPv6 is
on one network of each kind, and the service can't see that the two belong
together. So it doesn't add them up: two IPv4 networks confirm a key, or two
IPv6 ones, but one of each doesn't. What remains: someone with two internet
connections (a home and a phone, say) counts as two, and since networks are
never stored, a network counts anew after a restart. Raise
`--min-uploaders` to 3 once there are enough players.

With `--behind-proxy`, an upload that comes without the player's address
(no usable `X-Forwarded-For` from this computer or a `--trusted-proxy`) is
refused with 400, since it can't be told apart from others.

## Updating a running service

Data files work both ways: a new version reads the old files (keys waiting
in them get 30 days from then on), and the version before reads new ones.

1. Look in the log for `first request from the internet`. If it says
   another kind of address, the proxy doesn't pass players' addresses on:
   sort that out first, or uploads will be refused.
2. Build the new image under a new tag and keep the old one.
3. Copy the data folder.
4. Stop and recreate the container with the same settings, then the
   sidecar (see above).
5. Check the log's first line (game builds and MB kept, as before), a
   download, and after a while that uploads are counted and no
   `no player address` lines come.
6. To go back: recreate with the old image, same data folder.

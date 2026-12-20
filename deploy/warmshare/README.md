# Warmshare on Docker

`swrc-warmshare` shares confirmed pipeline warm-up lists between players. It
stores confirmed keys and, while a key is waiting, shortened random uploader
IDs. It never writes player IP addresses to disk. By default a key is shared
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

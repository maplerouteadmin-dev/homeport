# Game stats: putting it on the server

For whoever runs the server, once the project's owner has agreed. Game
stats are a part of `swrc-warmshare` that is off until it is started with
`--stats`; the code is `crates/swrc-server/src/gamestats.rs`, the players'
page is `docs/privacy-stats.md`.

**Order:** the server first, then the release of Homeport that asks the
question. (An app without a server to answer keeps its reports for a week
and drops them.) After adding games or words to the lists in `swrc-profiles`,
update the server before the app too: it names a game it doesn't know by
its title ID ("Unsupported game 0100... v65536") and refuses a crash kind it
doesn't know. From consent 2 (0.4.4) a report may carry `"version"` beside
`"update":"other"`: the version number of a game or update the app's table
doesn't have. The server takes only 16 lowercase hex digits as an `id` (or
"other") and only a number as `version`; 0.4.3's server refuses that field,
so it must be updated before 0.4.4 goes out.

From consent 3 (0.4.6) a failure carries `code`, `exit`, `compiler`,
`compiler_major`, `memory_free_gb`, `memory_low_gb`, `disk_free_gb` and
`file`; a report carries `os`; a crash in the game carries `trace` (six
addresses or nulls); there are new steps ("version check"), reasons and
crash kinds. And `POST /v1/stats/log` takes "Send the log": `{"report":
<a report>, "log": "<at most 48 KB>"}` (strict schema, 3 an hour per address,
100 a day), scrubbed again and posted as a text file beside the report's
line. 0.4.4's server refuses all of that (and "dump can't be opened", for
its apostrophe), so it must be updated before 0.4.6 goes out. The switch
script for the live server is kept beside the release notes.

## 1. The channel and its webhook

1. A Discord channel only the people who should see the stats can read.
   Check its permissions as someone who shouldn't.
2. Channel settings > Integrations > Webhooks > New webhook. Copy its
   address. **It is a secret**: whoever has it can post in the channel or
   delete the webhook. It goes in one file on the server and nowhere else:
   not in the repository, an environment variable, a command line or a chat.

## 2. The file on the server

The service runs as the image's `warmshare` user. Find its number, then
make the file readable to it alone. The address is pasted, so that it isn't
in the shell's history:

```sh
docker build -f deploy/warmshare/Dockerfile -t swrc-warmshare:stats .
docker run --rm --entrypoint id swrc-warmshare:stats        # uid=<UID>
mkdir -p /mnt/user/appdata/homeport-stats-secret
cat > /mnt/user/appdata/homeport-stats-secret/webhook       # paste, Enter, Ctrl+D
chown -R <UID> /mnt/user/appdata/homeport-stats-secret
chmod 500 /mnt/user/appdata/homeport-stats-secret
chmod 400 /mnt/user/appdata/homeport-stats-secret/webhook
```

## 3. Try it beside the live one

A second container, with its own empty data folder and no way in from
outside:

```sh
docker run -d --name stats-try --init --read-only --cap-drop ALL \
  --security-opt no-new-privileges --memory 256m --tmpfs /data:mode=1777 \
  -v /mnt/user/appdata/homeport-stats-secret:/run/stats:ro \
  swrc-warmshare:stats --listen 127.0.0.1:8787 --data /data \
  --stats --stats-webhook-file /run/stats/webhook
docker exec stats-try curl -s -w '%{http_code}\n' -H 'Content-Type: application/json' \
  --data-raw '{"v":1,"homeport":"0.0.1","system":"linux","cpu":"other","memory_gb":16,"game":{"id":"other","update":"other"},"session":{"minutes":5,"mods":false,"run":{"freezes":0,"longest_freeze_ms":0,"shaders_made":0},"end":"crashed","crash":{"kind":"unknown","in":"other"}}}' \
  http://127.0.0.1:8787/v1/stats
```

It answers `ok` and `200`. Within ten seconds the channel shows the report
as one line: "**Other game other** · Homeport 0.0.1 · Linux · other, 16 GB ·
5 min · no frame rate, no freezes, 0 shaders made · crashed: unknown in
another program's code (**new kind of crash**)".
Delete that message, then `docker rm -f stats-try`. If nothing comes,
`docker logs stats-try` says why (never the address).

## 4. The live server

1. Copy the data folder (`/mnt/user/appdata/homeport-warmshare`).
2. Stop and remove `homeport-warmshare`, and start it again with the
   `docker run` in README.md, with the image `swrc-warmshare:stats` and
   three additions:
   `-v /mnt/user/appdata/homeport-stats-secret:/run/stats:ro` before the
   image's name, and `--stats --stats-webhook-file /run/stats/webhook` at
   the end.
3. Recreate the Tailscale sidecar (README.md says why).
4. Check from outside that shader sharing still answers, and that
   `/v1/stats` answers a GET with 405 (without `--stats`: 404).
5. `docker logs homeport-warmshare` says "game stats are taken too".

Reports are in `/data/stats/<date>.jsonl` (UTC) for 30 days. Each one is
posted as it comes (at most 20 messages a minute; past that, several
reports share a message), and one line with the day's totals soon after
midnight UTC. The server deletes its own posts after 30 days (it keeps their
ids in `/data/stats/state.json`; posts made before that file are not
deleted by it). A backup of the data folder must
not keep those files longer than the 30 days players are promised: leave
`stats` out of it.

## Changing or stopping

- **Another channel, or the webhook got out:** delete the webhook in
  Discord, make a new one, replace the file. It is read at every post; no
  restart.
- **Stop posting, keep collecting:** remove the file. (Then old posts aren't
  deleted either until it is back: delete them by hand if it stays off.)
- **Stop:** start the container without `--stats`, and delete
  `/data/stats`. Apps keep trying for a week per report and nobody notices.
- **Made-up reports:** anyone can send some. Limits: 6 in ten minutes per
  address, 2000 a day in all, and only values from the lists. They can
  bend the numbers and fill the channel with lines made of list words, not
  write their own words in it.

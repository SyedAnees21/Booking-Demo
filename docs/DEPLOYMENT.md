# Deployment

One process on one Linux host. Never run two instances against the same database.

The systemd unit and backup commands below are a starting point: test them on the target host before relying on them.

## Build and install

```bash
cargo build --release --locked
```

Copy `target/release/gym-booking` and the `static/` directory to the host, for example to `/opt/gym-booking`, owned by root. Templates and migrations are compiled into the binary.

## Configuration

`.env.example` lists every setting. In production:

- Set `GYM_ENV=production` as a real environment variable. `.env` files are then ignored.
- `GYM_DATABASE_PATH` is required. Use a local disk, outside the static directory.
- Set `GYM_HSTS_ENABLED=true` only once the whole site is served over HTTPS.

Invalid or missing settings stop the server at startup.

## systemd

```ini
[Unit]
Description=Gym class booking
After=network.target

[Service]
User=gym-booking
Group=gym-booking
WorkingDirectory=/opt/gym-booking
ExecStart=/opt/gym-booking/gym-booking
Environment=GYM_ENV=production
Environment=GYM_DATABASE_PATH=/var/lib/gym-booking/gym.db
Environment=GYM_LOG_DIR=/var/log/gym-booking
StateDirectory=gym-booking
StateDirectoryMode=0700
LogsDirectory=gym-booking
LogsDirectoryMode=0700
UMask=0077
Restart=on-failure
# Longer than the server's own shutdown limit of 12s, plus 5s for the database.
TimeoutStopSec=25
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

Before the first start, run `gym-booking init-db` once as the service user with the same environment.

## Network exposure

The application serves plain HTTP on `127.0.0.1:3000` and does not provide HTTPS itself. Do not expose it to the internet as it is.

It limits request bodies (64 KB), request time (10 seconds) and concurrent requests (100). It does not limit idle connections or connections per client.

## Health checks

- `GET /health/live`: the process is running. Restart it if this fails.
- `GET /health/ready`: the database can be read. Do not restart on failure alone.

## Logs and metrics

Production writes `gym-booking.<date>.log` files with one JSON object per line, rotates them daily in UTC, and keeps 14. Warnings, errors and info events also go to standard output. Under extreme load, file log lines are dropped rather than slowing requests.

Every line logged while handling a request carries its `request.id`, inside the `span` or `spans` objects. The same ID is sent as the `x-request-id` header and shown on error pages, so a user can quote it.

For Grafana, a collector such as Alloy can ship these files to Loki. With `GYM_METRICS_ENABLED=true`, Prometheus can scrape `http://127.0.0.1:3000/metrics`. That page has no login, so keep it off public addresses. Trace export is not implemented: spans currently appear only in the logs.

## Backups

The database uses WAL mode, so copying `gym.db` alone from a running server can lose or corrupt data. Use SQLite's own backup, with a restrictive `umask`:

```bash
umask 077
sqlite3 /var/lib/gym-booking/gym.db "VACUUM INTO '/var/backups/gym-booking/gym-$(date +%F).db'"
sqlite3 /var/backups/gym-booking/gym-$(date +%F).db "PRAGMA integrity_check"
```

To restore: stop the server, move `gym.db`, `gym.db-wal` and `gym.db-shm` away, copy the backup to `gym.db` with the service user as owner and mode `0600`, then start the server and check `/health/ready`. Practise this before it is needed.

# Deployment Guide

For the desktop app, see [Desktop App](../guides/desktop.md). This page covers running Knik on a server.

## Build

```bash
npm run build                       # target/release/knik
npm --prefix apps/web run build     # apps/web/dist
```

`knik` is one program that holds every process and the database migrations. Copy it to the server; it needs no other files. Build it on the same operating system it will run on. On Linux it needs the ALSA library (`libasound2`) even when nothing is played.

`VITE_KNIK_API_URL` (default `http://localhost:8010`) and `VITE_KNIK_API_KEY` are baked into the frontend when it is built, so set them first. Treat the key as public: anyone who can load the page can read it.

## Configure

```bash
# AI provider: vertex, gemini, zhipuai, zai, zai_coding, custom or mock
KNIK_AI_PROVIDER=gemini
GEMINI_API_KEY=your-key

# Web API
KNIK_WEB_HOST=127.0.0.1                      # behind a reverse proxy on the same machine
KNIK_WEB_PORT=8010
KNIK_WEB_CORS_ORIGINS=https://yourdomain.com
KNIK_WEB_REQUIRE_API_KEY=true                # once the first key exists

# Database
KNIK_DB_HOST=localhost
KNIK_DB_NAME=knik
KNIK_DB_USER=knik
KNIK_DB_PASS=...
```

See [Environment Variables](../reference/environment-variables.md) for the rest. Run `knik migrate` once, and again after each upgrade.

## Run

```bash
knik --mode backend     # web API
knik --mode worker      # needed for scheduled workflows; the backend does not run them
knik --mode bot         # Telegram bot
```

Run one backend. Settings changes, tool switches and the AI client of each conversation live in the process, so several would drift apart. Several workers are fine: each due run is claimed in the database first.

A systemd unit, `/etc/systemd/system/knik-backend.service`:

```ini
[Unit]
Description=Knik web backend
After=network.target postgresql.service

[Service]
User=knik
WorkingDirectory=/opt/knik
EnvironmentFile=/opt/knik/knik.env
ExecStart=/opt/knik/knik --mode backend
Restart=always

[Install]
WantedBy=multi-user.target
```

An `EnvironmentFile` holds plain `KEY=value` lines, without `export`. Copy the unit for the worker and the bot.

Serve the frontend and pass `/api/` on, for example with Nginx:

```nginx
server {
    listen 443 ssl http2;
    server_name yourdomain.com;

    ssl_certificate /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;

    location / {
        root /opt/knik/web;    # the contents of apps/web/dist
        try_files $uri $uri/ /index.html;
    }

    location /api/ {
        proxy_pass http://127.0.0.1:8010;
        proxy_set_header Host $host;
        proxy_buffering off;   # or streamed replies arrive in one piece
    }
}
```

## Checklist

- [ ] A real AI provider and its credentials are set
- [ ] `KNIK_WEB_CORS_ORIGINS` names only your own domains
- [ ] `KNIK_WEB_REQUIRE_API_KEY` is on (create the first key while it is off; see [API keys](../reference/environment-variables.md#api-keys))
- [ ] `KNIK_WEB_TOOL_CONSENT` stays `deny`, unless the server serves one trusted user
- [ ] Tool groups web chats should not use are switched off (`PUT /api/admin/mcp-tools/{group}`)
- [ ] HTTPS is on, and port 8010 is not reachable from outside
- [ ] Knik runs as its own user, not as root
- [ ] Migrations are applied, and the worker runs if you use schedules
- [ ] `.env` files and keys are not in version control

Upgrading over migration `015_settings_key_value.sql` drops the settings saved on the old settings page. Enter them again.

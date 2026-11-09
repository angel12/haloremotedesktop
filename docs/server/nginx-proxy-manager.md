# Halo server behind Nginx Proxy Manager

These steps put the Halo server behind [Nginx Proxy Manager](https://nginxproxymanager.com/)
(NPM), which handles HTTPS. They assume both run with Docker on the same host and share a Docker
network (the example compose file calls it `proxy`).

## 1. Put both containers on one network

```sh
docker network create proxy            # once
docker network connect proxy <npm-container-name>
```

Start Halo with [`docker-compose.example.yml`](../../docker-compose.example.yml), which joins the
`proxy` network as `halo-server`. Don't publish port 8080 on the host; NPM reaches it over the
network.

## 2. Add the proxy host

In NPM, **Hosts → Proxy Hosts → Add Proxy Host**:

**Details**

- Domain names: your server's name, e.g. `halo.example.com`
- Scheme: `http`
- Forward hostname / IP: `halo-server` (the container name)
- Forward port: `8080`
- **Websockets Support: on** (the apps get change notifications over a WebSocket)
- **Block Common Exploits: on**

**SSL**

- SSL certificate: *Request a new SSL certificate* (Let's Encrypt)
- **Force SSL: on**
- **HTTP/2 Support: on**
- **HSTS Enabled: on** (browsers then refuse plain HTTP to this name; the admin's cookies are
  `Secure` and HTTPS-only anyway)

**Advanced** — in *Custom Nginx Configuration*:

```nginx
client_max_body_size 16m;
proxy_read_timeout 120s;
```

`client_max_body_size` lets the apps upload a full batch of changes (the server accepts up to
16 MiB); `proxy_read_timeout` keeps quiet WebSocket connections open between the server's pings.

## 3. Tell Halo about the proxy

Set two lines of `/data/config.toml` in the Halo data volume:

```toml
public_url = "https://halo.example.com"

# Only the proxy's network: Halo believes X-Forwarded-For / X-Real-IP from
# these addresses, for sign-in throttling and the device list.
trusted_proxies = ["172.20.0.0/16"]
```

The file is in the named volume (Compose prefixes its name with the project, so `docker volume ls`
shows `<project>_halo-data`, e.g. `halo_halo-data`), so edit it through the running container, which has `sed` and runs as the file's owner. These
replace the `public_url = …` and `trusted_proxies = …` lines the server wrote on first start
(the comments above them are left alone):

```sh
docker compose exec halo sed -i \
  -e 's|^public_url = .*|public_url = "https://halo.example.com"|' \
  -e 's|^trusted_proxies = .*|trusted_proxies = ["172.20.0.0/16"]|' \
  /data/config.toml
docker compose exec halo grep -E '^(public_url|trusted_proxies) = ' /data/config.toml
```

The last command should print exactly your two lines.

Narrow `trusted_proxies` to the network NPM reaches Halo on; the default (`172.16.0.0/12`, every
Docker bridge network) also trusts any other container on the host to claim any client address. To
find the `proxy` network's range:

```sh
docker network inspect proxy --format '{{range .IPAM.Config}}{{.Subnet}}{{end}}'
```

Then restart Halo (`docker compose restart halo`). Do this **before** using the first-run setup
link: links are built from `public_url`, and each start logs a fresh one (the one from the first
start points at `http://localhost:8080`).

## 4. Check it

- `https://halo.example.com/healthz` answers `ok`.
- `https://halo.example.com/admin` shows the sign-in page (or use the first-run setup link from the
  log, see [README.md](README.md)).
- Sign in from the Halo app; the Devices page in the admin shows your real IP address, not NPM's.
  If it shows NPM's, `trusted_proxies` doesn't include NPM's address.

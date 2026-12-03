# Self-hosting Offtray

Offtray is always self-hosted: the project runs no servers for you. This
section explains where to run `offtray-server`, how to reach it from your
devices, and how to keep it healthy.

> [!NOTE]
> Pre-release software. Build from source; nothing has been tested against a
> live mail provider yet ([status](../implementation-status.md)).

## Decide where it runs

| You want                                                 | Run                                                                                     | Read                                                        |
| -------------------------------------------------------- | --------------------------------------------------------------------------------------- | ----------------------------------------------------------- |
| To try it                                                | Demo mode on your Mac                                                                   | [demo mode](../getting-started/demo-mode.md)                |
| Mail on one Mac, nothing else to manage                  | The desktop app in host mode (syncs while that Mac is on and you are logged in)         | [desktop app](../getting-started/desktop-app.md)            |
| Mail syncing around the clock, used from several devices | `offtray-server run` on an always-on machine you control (a Mac mini, home server, NAS) | [server](server.md), then [remote access](remote-access.md) |
| A Linux host, natively                                   | `offtray-server` as a hardened systemd service (not yet run on a host)                  | [Linux](linux.md)                                           |
| A Linux host, in a container                             | Docker Compose with the hardened example (not yet built or run)                         | [container](container.md)                                   |

Whatever you choose, the server keeps an encrypted copy of your mail on its
disk, and your devices talk only to it. The machine needs outbound access to
your mail providers; it needs **no** inbound access from the internet.

## Decide how your devices reach it

| Option                            | Good for                                                         | Notes                                                                                      |
| --------------------------------- | ---------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| Same machine only                 | A desktop, or trying it out                                      | `http://127.0.0.1:8484`, nothing to configure                                              |
| **Tailscale Serve** (recommended) | Phones, laptops and other computers, anywhere                    | Private tailnet, valid HTTPS certificate, nothing exposed to the internet                  |
| Your own HTTPS reverse proxy      | A home network or VPN you already run                            | List the proxy in `access.trusted_proxies` for per-client rate limits (rate limiting only) |
| Built-in HTTPS listener           | A private network where you already have certificates for a name | TLS 1.3 only, your certificate and key                                                     |

Details and the security model: [remote access](remote-access.md). Never
expose the server to the public internet, and never use Tailscale Funnel for
it.

## The project website versus your server

`project.config.json` has no website yet. If the project publishes one, it
will carry documentation and releases only. Your server's address is yours
(for example `https://offtray.<your-tailnet>.ts.net` or
`https://mail.example.com`); the website never hosts, proxies or sees it.

## Pages in this section

1. [`server.md`](server.md): install from source, `init`, `run`, configuration
   reference, keys, backups and restore, upgrades, uninstall, `doctor`.
2. [`first-run.md`](first-run.md): claiming the server, recovery codes,
   passkeys, adding devices, getting back in.
3. [`remote-access.md`](remote-access.md): Tailscale Serve, reverse proxy,
   built-in HTTPS, registering origins and the relying-party ID.
4. [`linux.md`](linux.md): Linux, natively with systemd: install, keys,
   backup, upgrade, uninstall.
5. [`container.md`](container.md): Linux in a container with Docker Compose.

Then add your mail: [providers](../providers/README.md).

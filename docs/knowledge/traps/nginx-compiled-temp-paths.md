---
tags: [trap, nginx, cutover]
---
# Trap: nginx creates every temp directory it was compiled with, used or not

**Status: FIXED.** `infra/star-edge/nginx.conf` names all five temp
directories, not just the proxy's:

```nginx
client_body_temp_path /var/lib/star-edge/body;
proxy_temp_path /var/lib/star-edge/proxy;
fastcgi_temp_path /var/lib/star-edge/fastcgi;
uwsgi_temp_path /var/lib/star-edge/uwsgi;
scgi_temp_path /var/lib/star-edge/scgi;
```

**What went wrong.** The front edge proxies only — no FastCGI, no uwsgi,
no SCGI — so naming `proxy_temp_path` and `client_body_temp_path` looked
sufficient. But nginx creates **every** temp directory it was compiled
with at startup, whether or not a request ever uses it, and Debian's
build compiles the fastcgi/uwsgi/scgi defaults in, pointing into the
packaging's `/var/lib/nginx`. Run unprivileged (the check, the unit's
`User=nginx`) the startup dies:

```
[emerg] mkdir() "/var/lib/nginx/fastcgi" failed (2: No such file or directory)
```

**The rule.** A self-contained nginx configuration names all five temp
paths, and a config check that renders the shipped file must assert every
one of them — `tools/parity/star_edge_check.py` refuses to run if a
literal it substitutes has drifted out of the shipped configuration.

**Related.** [[decisions/pilot-rails-default-edge]].

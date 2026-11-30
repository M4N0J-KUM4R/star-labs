---
tags: [trap, nginx, cutover]
---
# Trap: nginx add_header stamps only 2xx/3xx answers

**Status: FIXED.** `infra/star-edge/nginx.conf` stamps the backend with
`always`:

```nginx
add_header x-star-edge-backend $star_edge_backend always;
```

**What went wrong.** The front edge identifies the answering backend with
`add_header`, and the plain form adds the header only when the response
code is 200, 201, 204, 206, 301, 302, 303, 304, 307 or 308. But Canvas
answers most unauthenticated API calls with 401, and every parity error
answer is a 4xx/5xx. An identification header that is missing exactly on
the error answers — the answers a rollback decision gets made on — is
worse than none: `curl -sD - | grep x-star-edge-backend` says nothing
about who answered a 401.

**The rule.** An identification header on a proxy carries `always`, and a
check pins it: `tools/parity/star_edge_check.py` asserts the stamp on the
pilot pair's 401 answer, and the negative control (the same configuration
without `always`) turns the check red on exactly that assertion.

**Related.** [[decisions/pilot-rails-default-edge]],
[[traps/front-door-delegation]].

#!/usr/bin/env python3
"""The two signed payloads an LTI 1.3 deep linking callback carries.

Canvas' deep linking response takes two JWTs, and they are signed by two
different parties with two different algorithms. Both are verified by the
pin, and both refusals are observable:

* `JWT` — the *tool's* state JWT. The tool signs it with its own private
  key; Canvas verifies it against the public JWK registered on the tool's
  developer key (`app/controllers/lti/ims/concerns/deep_linking_services.rb:103-126`).
  A wrong signature is refused with `JWT verification failure`.
* `data` — *Canvas'* own JWT, carrying the deep linking return parameters.
  Canvas signs it with the platform HS256 key and verifies it on the way
  back in (`lib/lti/deep_linking_data.rb:41-46`, `:57-78`). It is also
  single-use: the nonce is burned, so replaying the same `data` is refused
  with `Do not attempt to submit content items multiple times.`

Nothing here weakens a check. The platform key is read from the running
oracle at call time (`canvas_keys`), never stored, and the tool key pair is
generated locally for the test and registered on a disposable developer key.

Usage:
    from lti_jwt import data_jwt, lti_state_jwt, rsa_keypair, jwk_for
"""

from __future__ import annotations

import base64
import json
import time
import uuid

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import rsa

import jwt as pyjwt


def rsa_keypair(bits: int = 2048):
    """A fresh RSA key pair for a disposable tool."""
    key = rsa.generate_private_key(public_exponent=65537, key_size=bits)
    private_pem = key.private_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PrivateFormat.PKCS8,
        encryption_algorithm=serialization.NoEncryption(),
    )
    public_pem = key.public_key().public_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PublicFormat.SubjectPublicKeyInfo,
    )
    return private_pem, public_pem


def _b64u(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode("ascii").rstrip("=")


def jwk_for(public_pem: bytes, kid: str = "ext-int-key-1") -> str:
    """The public JWK, in the shape Canvas stores on a developer key.

    `JSON::JWK.new(hash)` is what the pin builds it from
    (`app/controllers/lti/ims/concerns/deep_linking_services.rb:206-211`),
    so the JWK needs the RSA members `kty`, `n` and `e`.
    """
    key = serialization.load_pem_public_key(public_pem)
    numbers = key.public_numbers()
    n = numbers.n.to_bytes((numbers.n.bit_length() + 7) // 8, "big")
    e = numbers.e.to_bytes((numbers.e.bit_length() + 7) // 8, "big")
    jwk = {"kty": "RSA", "n": _b64u(n), "e": _b64u(e), "kid": kid, "alg": "RS256", "use": "sig"}
    return json.dumps(jwk)


def data_jwt(platform_key: str, payload: dict | None = None, nonce: str | None = None) -> str:
    """The `data` parameter: Canvas' own signed deep linking return data.

    Mirrors `Lti::DeepLinkingData.jwt_from`
    (`lib/lti/deep_linking_data.rb:41-46`): a `nonce` plus the caller's
    payload, signed with the platform key. Canvas signs with
    `JSON::JWT#sign(key, :autodetect)`, which for a string key is HS256
    over the raw key bytes.
    """
    body = {"nonce": nonce or str(uuid.uuid4())}
    body.update(payload or {})
    return pyjwt.encode(body, platform_key, algorithm="HS256")


def lti_state_jwt(
    private_pem: bytes,
    issuer: str,
    audience: str,
    claims: dict | None = None,
    nonce: str | None = None,
    issued_at: int | None = None,
) -> str:
    """The `JWT` parameter: the tool's signed LTI 1.3 state.

    The pin reads the client id from the *unverified* `iss`
    (`app/controllers/lti/ims/concerns/deep_linking_services.rb:202-204`)
    and then verifies the signature against that client's registered public
    JWK, before checking `aud`, `exp` and `iat`
    (`lib/canvas/security/jwt_validator.rb:24-26`, `:57-80`).
    """
    now = int(time.time()) if issued_at is None else issued_at
    body = {
        "iss": issuer,
        "aud": audience,
        "nonce": nonce or str(uuid.uuid4()),
        "iat": now,
        "exp": now + 300,
    }
    body.update(claims or {})
    return pyjwt.encode(body, private_pem, algorithm="RS256")

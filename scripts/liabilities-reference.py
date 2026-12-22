#!/usr/bin/env python3
"""Implémentation de référence de l'arbre de passif (docs/LIABILITIES_B5.md §3-4).

Écrite depuis la spécification, sans lire le code Rust : elle fournit les
valeurs « golden » des tests de `pms-liabilities` (un test qui recalcule
l'attendu avec le code de prod ne prouverait rien).

Usage : python3 scripts/liabilities-reference.py
Affiche, pour la fixture ci-dessous, la racine et le total de chaque actif,
ainsi que le nonce et le chemin de chaque feuille.
"""

import hashlib
from decimal import Decimal

NONCE_TAG = b"pms-liabilities-nonce-v1"
LEAF_TAG = b"pms-liabilities-leaf-v1"
NODE_TAG = b"pms-liabilities-node-v1"


def lp(b: bytes) -> bytes:
    return len(b).to_bytes(4, "big") + b


def canon(d: Decimal) -> str:
    s = format(d, "f")
    if "." in s:
        s = s.rstrip("0").rstrip(".")
    return s


def asset_bytes(asset):
    return b"" if asset is None else asset.encode()


def nonce(salt: bytes, asset, identity: str) -> bytes:
    return hashlib.sha256(NONCE_TAG + salt + lp(asset_bytes(asset)) + lp(identity.encode())).digest()


def leaf(asset, identity: str, n: bytes, amount: Decimal) -> bytes:
    return hashlib.sha256(
        LEAF_TAG + lp(asset_bytes(asset)) + lp(identity.encode()) + n + lp(canon(amount).encode())
    ).digest()


def node(lh, ls, rh, rs):
    h = hashlib.sha256(NODE_TAG + lh + lp(canon(ls).encode()) + rh + lp(canon(rs).encode())).digest()
    return h, ls + rs


def build(asset, salt, balances):
    leaves = []
    for ident, amt in balances:
        n = nonce(salt, asset, ident)
        leaves.append((leaf(asset, ident, n, amt), amt, ident))
    leaves.sort(key=lambda x: x[0])
    levels = [[(h, s) for h, s, _ in leaves]]
    while len(levels[-1]) > 1:
        below, above = levels[-1], []
        for i in range(0, len(below), 2):
            if i + 1 < len(below):
                above.append(node(below[i][0], below[i][1], below[i + 1][0], below[i + 1][1]))
            else:
                above.append(below[i])
        levels.append(above)
    return leaves, levels


def path(levels, pos):
    steps = []
    for level in levels[:-1]:
        if pos % 2 == 1:
            steps.append(("left", level[pos - 1]))
        elif pos + 1 < len(level):
            steps.append(("right", level[pos + 1]))
        pos //= 2
    return steps


SALT = bytes(range(32))
FIXTURE = {
    None: [("alice", Decimal("150")), ("bob", Decimal("250.5")), ("carol", Decimal("0.001"))],
    "gold": [("dave", Decimal("7"))],
}

if __name__ == "__main__":
    for asset, balances in FIXTURE.items():
        leaves, levels = build(asset, SALT, balances)
        root_h, root_s = levels[-1][0]
        print(f"asset={asset} root={root_h.hex()} total={canon(root_s)} leaves={len(leaves)}")
        for pos, (_, amt, ident) in enumerate(leaves):
            steps = path(levels, pos)
            print(f"  {ident} pos={pos} amount={canon(amt)} nonce={nonce(SALT, asset, ident).hex()}")
            for side, (h, s) in steps:
                print(f"    {side} {h.hex()} {canon(s)}")

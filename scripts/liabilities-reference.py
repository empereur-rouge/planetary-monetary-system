#!/usr/bin/env python3
"""Implémentation de référence de l'arbre de passif (docs/LIABILITIES_B5.md §3-4).

Écrite depuis la spécification, sans lire le code Rust : elle fournit les
valeurs « golden » des tests de `pms-liabilities` (un test qui recalcule
l'attendu avec le code de prod ne prouverait rien).

Chaque solde est découpé en 2 à 4 parts (§3) : une preuve ne montre plus le
solde réel d'aucun autre détenteur.

Usage : python3 scripts/liabilities-reference.py
Affiche, pour la fixture ci-dessous, la racine, le total et le nombre de
feuilles de chaque actif, puis les parts, le nonce et le chemin de chaque
feuille.
"""

import hashlib
from decimal import Decimal, getcontext

getcontext().prec = 60  # sommes exactes, au-delà des 28 chiffres par défaut

NONCE_TAG = b"pms-liabilities-nonce-v1"
LEAF_TAG = b"pms-liabilities-leaf-v1"
NODE_TAG = b"pms-liabilities-node-v1"
SPLIT_TAG = b"pms-liabilities-split-v1"
CUT_TAG = b"pms-liabilities-cut-v1"
MAX_MANTISSA = 2**96 - 1
SHARE_SCALE = 8


def lp(b: bytes) -> bytes:
    return len(b).to_bytes(4, "big") + b


def u32(i: int) -> bytes:
    return i.to_bytes(4, "big")


def canon(d: Decimal) -> str:
    s = format(d, "f")
    if "." in s:
        s = s.rstrip("0").rstrip(".")
    return s


def asset_bytes(asset):
    return b"" if asset is None else asset.encode()


def mantissa_scale(d: Decimal):
    s = canon(d)
    scale = len(s.split(".")[1]) if "." in s else 0
    return int(s.replace(".", "")), scale


def share_scale(balances):
    """Échelle des parts d'un arbre : max(échelle la plus fine, 8), réduite
    (jamais sous l'échelle la plus fine) tant que le total ne tient pas sur
    96 bits à cette échelle. Arithmétique entière exacte."""
    finest = max(mantissa_scale(b)[1] for _, b in balances)
    total = sum(m * 10 ** (finest - sc) for m, sc in (mantissa_scale(b) for _, b in balances))
    S = max(finest, SHARE_SCALE)
    while S > finest and total * 10 ** (S - finest) > MAX_MANTISSA:
        S -= 1
    assert total * 10 ** (S - finest) <= MAX_MANTISSA
    return S


def split(salt: bytes, asset, ident: str, balance: Decimal, S: int):
    m, sc = mantissa_scale(balance)
    U = m * 10 ** (S - sc)
    h = hashlib.sha256(SPLIT_TAG + salt + lp(asset_bytes(asset)) + lp(ident.encode())).digest()
    n = min(2 + h[0] % 3, U)
    cuts, j = set(), 0
    while len(cuts) < n - 1:
        c = hashlib.sha256(CUT_TAG + salt + lp(asset_bytes(asset)) + lp(ident.encode()) + u32(j)).digest()
        cuts.add(int.from_bytes(c[:16], "big") % (U - 1) + 1)
        j += 1
    bounds = [0] + sorted(cuts) + [U]
    return [Decimal(bounds[i + 1] - bounds[i]).scaleb(-S) for i in range(n)]


def nonce(salt: bytes, asset, ident: str, share: int) -> bytes:
    return hashlib.sha256(NONCE_TAG + salt + lp(asset_bytes(asset)) + lp(ident.encode()) + u32(share)).digest()


def leaf(asset, ident: str, share: int, shares: int, n: bytes, amount: Decimal) -> bytes:
    return hashlib.sha256(
        LEAF_TAG + lp(asset_bytes(asset)) + lp(ident.encode()) + u32(share) + u32(shares) + n
        + lp(canon(amount).encode())
    ).digest()


def node(lh, ls, rh, rs):
    h = hashlib.sha256(NODE_TAG + lh + lp(canon(ls).encode()) + rh + lp(canon(rs).encode())).digest()
    return h, ls + rs  # exact: decimal context below has 60 digits


def build(asset, salt, balances):
    S = share_scale(balances)
    leaves = []
    for ident, amt in balances:
        parts = split(salt, asset, ident, amt, S)
        for i, part in enumerate(parts):
            n = nonce(salt, asset, ident, i)
            leaves.append((leaf(asset, ident, i, len(parts), n, part), part, ident, i, len(parts)))
    leaves.sort(key=lambda x: x[0])
    levels = [[(h, s) for h, s, *_ in leaves]]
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
    "gold": [("dave", Decimal("7")), ("erin", Decimal("0.00000001"))],
    # Grande supply : 1,5 × 10²¹ ne tient pas sur 96 bits à 8 décimales, les
    # parts passent à 7 décimales.
    "huge": [("whale1", Decimal("500000000000000000000")), ("whale2", Decimal("500000000000000000000")),
             ("whale3", Decimal("500000000000000000000.5"))],
}

if __name__ == "__main__":
    for asset, balances in FIXTURE.items():
        leaves, levels = build(asset, SALT, balances)
        root_h, root_s = levels[-1][0]
        S = share_scale(balances)
        print(f"asset={asset} root={root_h.hex()} total={canon(root_s)} leaves={len(leaves)} share_scale={S}")
        for ident, amt in balances:
            parts = split(SALT, asset, ident, amt, S)
            print(f"  {ident} balance={canon(amt)} shares={[canon(p) for p in parts]}")
        for pos, (_, amt, ident, i, n) in enumerate(leaves):
            print(f"  leaf pos={pos} {ident} share {i}/{n} amount={canon(amt)} nonce={nonce(SALT, asset, ident, i).hex()}")
            for side, (h, s) in path(levels, pos):
                print(f"    {side} {h.hex()} {canon(s)}")

#!/usr/bin/env python3
"""Lists or extracts an encrypted container (.hcv). Shares no code with the program: it is there to prove
that docs/vault.md is enough to read the files. Needs: pip install cryptography argon2-cffi kyber-py

    vault-read.py FILE [--key-file F] [--identity F.hck] [--recovery TEXT] [--to DIRECTORY]

The password is read from the terminal, or from the first line of the standard input."""
import argparse, base64, getpass, hashlib, os, struct, sys, unicodedata
from argon2.low_level import ARGON2_VERSION, Type, core, ffi, lib
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey, X25519PublicKey
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.hashes import SHA256
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

HEAD, CHUNK = 32768, 65536


def hkdf(salt, ikm, info, n):
    return HKDF(SHA256(), n, salt, info).derive(ikm)


def argon2id(password, salt, kib, passes, lanes, secret):
    out = ffi.new("uint8_t[]", 32)
    pw, s = ffi.new("uint8_t[]", password), ffi.new("uint8_t[]", salt)
    k = ffi.new("uint8_t[]", secret) if secret else ffi.NULL
    c = ffi.new("argon2_context *", dict(
        out=out, outlen=32, version=ARGON2_VERSION, pwd=pw, pwdlen=len(password), salt=s, saltlen=len(salt),
        secret=k, secretlen=len(secret), ad=ffi.NULL, adlen=0, t_cost=passes, m_cost=kib, lanes=lanes, threads=lanes,
        allocate_cbk=ffi.NULL, free_cbk=ffi.NULL, flags=lib.ARGON2_DEFAULT_FLAGS))
    if core(c, Type.ID.value) != 0:
        sys.exit("Argon2 failed")
    return bytes(ffi.buffer(out, 32))


def x_wing_decapsulate(seed, ct):
    from kyber_py.ml_kem import ML_KEM_768
    e = hashlib.shake_256(seed).digest(96)
    _, dk = ML_KEM_768.key_derive(e[:64])
    x = X25519PrivateKey.from_private_bytes(e[64:])
    ss_m = ML_KEM_768.decaps(dk, ct[:1088])
    ss_x = x.exchange(X25519PublicKey.from_public_bytes(ct[1088:]))
    pk_x = x.public_key().public_bytes_raw()
    return hashlib.sha3_256(ss_m + ss_x + ct[1088:] + pk_x + rb"\.//^\ "[:6]).digest()


def unwrap(id_, secret, info, commitment, wrapped):
    k = hkdf(id_, secret, info, 64)
    return AESGCM(k[:32]).decrypt(bytes(12), wrapped, b"") if k[32:] == commitment else None


def padme(n):
    n = max(n, 4096)
    e = n.bit_length() - 1
    m = (1 << (e - e.bit_length())) - 1
    return (n + m) & ~m


class Vault:
    def __init__(self, path, password, key_file=None, identity=None, recovery=None):
        self.f = open(path, "rb")
        secret = hashlib.sha256(key_file).digest() if key_file is not None else b""
        best = None
        for i in range(2):
            self.f.seek(i * HEAD)
            h = self.f.read(HEAD)
            if h[:8] != b"HCVAULT1" or struct.unpack("<HHI", h[8:16]) != (1, 1, 0):
                continue
            mk = self.master(h, password, secret, identity, recovery)
            if mk is None:
                continue
            k = hkdf(h[24640:24672], mk, b"hcv1 commit", 32)
            record = AESGCM(k).decrypt(bytes(12), h[24672:25712], hashlib.sha256(h[:24672]).digest())
            if best is None or record[:8][::-1] > best[:8][::-1]:
                best = record
        if best is None:
            sys.exit("Wrong key, or not a container of format 1")
        self.root = best[24:80]

    @staticmethod
    def master(h, password, secret, identity, recovery):
        for i in range(16):
            s = h[64 + i * 1536:][:1536]
            kind, flags, kib, passes, lanes = struct.unpack("<HHIII", s[:16])
            if kind == 1 and password is not None and bool(flags & 1) == bool(secret):
                k = argon2id(password, s[16:48], kib, passes, lanes, secret)
            elif kind == 2 and recovery:
                k = recovery
            elif kind == 3 and identity:
                k = x_wing_decapsulate(identity, s[128:1248])
            else:
                continue
            info = b"hcv1 slot" + h[8:12] + s[:48] + s[128:1248]
            mk = unwrap(h[16:48], k, info, s[48:80], s[80:128])
            if mk:
                return mk
        return None

    def object(self, key, kind, length, parts):
        data = b""
        for at, n in parts:
            self.f.seek(at)
            data += self.f.read(n)
        size, out, i = padme(length), b"", 0
        while len(out) < size:
            n = min(CHUNK, size - len(out))
            last = len(out) + n == size
            nonce = struct.pack("<QB3x", i, last)
            out += AESGCM(key).decrypt(nonce, data[i * (CHUNK + 16):][:n + 16], bytes([kind]))
            i += 1
        assert not any(out[length:])
        return out[:length]

    def directory(self, place):
        a, b, length = struct.unpack("<QQQ", place[:24])
        size = padme(length)
        size += -(-size // CHUNK) * 16
        one, two = (self.object(place[24:], 1, length, [(x, size)]) for x in (a, b))
        assert one == two
        return one

    def walk(self, place=None, path=""):
        d = self.directory(place or self.root)
        count, at = struct.unpack("<I", d[:4])[0], 4
        for _ in range(count):
            n = struct.unpack("<I", d[at:at + 4])[0]
            e, at = d[at + 4:at + 4 + n], at + 4 + n
            kind, _, k = struct.unpack("<BBH", e[:4])
            p, e = path + "/" + e[4:4 + k].decode(), e[4 + k + 20:]
            if kind == 1:
                yield p, "dir", b""
                yield from self.walk(e[:56], p)
            elif kind == 2:
                length, key, parts = struct.unpack("<Q32sI", e[:44])
                parts = [struct.unpack("<QQ", e[44 + 16 * i:][:16]) for i in range(parts)]
                yield p, "file", self.object(key, 2, length, parts)
            else:
                yield p, "link", e[2:2 + struct.unpack("<H", e[:2])[0]]


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("file")
    a.add_argument("--key-file")
    a.add_argument("--identity")
    a.add_argument("--recovery")
    a.add_argument("--to")
    a = a.parse_args()
    read = lambda p: open(p, "rb").read()
    password = identity = recovery = None
    if a.recovery:
        t = a.recovery.replace("-", "")
        b = base64.b32decode(t + "=" * (-len(t) % 8))
        recovery = b[:32]
        assert hashlib.sha256(recovery).digest()[:3] == b[32:]
    else:
        p = getpass.getpass("Password: ") if sys.stdin.isatty() else sys.stdin.readline().rstrip("\n")
        password = unicodedata.normalize("NFC", p).encode()
    key_file = read(a.key_file) if a.key_file else None
    if a.identity:
        f = read(a.identity)
        kib, passes, lanes, _ = struct.unpack("<IIII", f[8:24])
        secret = hashlib.sha256(key_file).digest() if key_file is not None else b""
        k = argon2id(password, f[64:96], kib, passes, lanes, secret)
        identity = unwrap(f[32:64], k, b"hcv1 identity" + f[:96] + f[176:], f[96:128], f[128:176])
        password = None
        if identity is None:
            sys.exit("Wrong password of the private key")
    for path, kind, data in Vault(a.file, password, key_file, identity, recovery).walk():
        print(f"{kind:4} {len(data):12} {hashlib.sha256(data).hexdigest()[:16]} {path}")
        # Names come from the container: nothing may be written outside of the target.
        if a.to and not any(x in (".", "..") or "\\" in x or ":" in x for x in path.split("/")):
            to = os.path.join(a.to, path[1:])
            if kind == "dir":
                os.makedirs(to, exist_ok=True)
            elif kind == "file":
                os.makedirs(os.path.dirname(to) or ".", exist_ok=True)
                with open(to, "xb") as f:
                    f.write(data)


if __name__ == "__main__":
    main()

# The encrypted container, format 1

A `.hcv` file holds a directory tree. Without a key it shows its own size, its format version, and
the number, kinds and password costs of its key slots. It hides the content, names, times, sizes,
number and structure of the files.

The format has not been audited by an outside party.

## What it protects against

Somebody who has any number of old and new copies of the file and can change it, now or with a
quantum computer later:

- Passwords and recovery keys lead only through symmetric ciphers with 256-bit keys.
- Public keys are X-Wing: X25519 and ML-KEM-768 together, so both would have to be broken.
- Any change is noticed. The keys of all objects are in their authenticated parents.

What it does not do:

- Whoever compares copies sees when and how much was written.
- An old copy opens with the keys it had. Replacing the file by an old copy is noticed only on a
  computer that has seen a newer one.
- Everybody with a key can change everything; there are no signatures that tell who did it.
- It does not hide that it is a container, and there are no hidden containers.
- Programs on the computer where it is open, the swap file and hibernation are out of scope. Only the
  master key is kept out of the swap file.

## Conventions

Numbers are little-endian and unsigned unless said otherwise. `‖` joins bytes. `n8` is a number in 8
bytes.

- `HKDF(salt, ikm, info, n)`: HKDF-SHA-256 with extract and expand, `n` bytes.
- `GCM(key, nonce, aad, data)`: AES-256-GCM, the ciphertext followed by the 16-byte tag.
- Text is UTF-8. Passwords and names are normalized to NFC.

## Versions

Bytes 8 to 11 of a head are the version of the format and the number of the cipher suite; both are
readable without a key and authenticated. Bytes 12 to 15 are flags for features that a program must
know.

- A program refuses a higher version or suite, or a flag it does not know, and says that a newer
  program is needed.
- A program reads every older version. It writes an old container in its own version.
- Changing to a new version or suite is always a complete encryption under a new master key into a
  new file, which then takes the place of the old one.

Suite 1: Argon2id, HKDF-SHA-256, AES-256-GCM, X-Wing (draft-connolly-cfrg-xwing-kem-11).

## Layout

| Offset | Content |
| --- | --- |
| 0 | head A, 32768 bytes |
| 32768 | head B, 32768 bytes |
| 65536 | objects |

### Head

| Offset | Length | Content |
| --- | --- | --- |
| 0 | 8 | `HCVAULT1` |
| 8 | 2 | version, 1 |
| 10 | 2 | suite, 1 |
| 12 | 4 | flags, 0 |
| 16 | 32 | random identifier of the container (`id`) |
| 48 | 16 | 0 |
| 64 | 16 × 1536 | key slots |
| 24640 | 32 | random `salt` |
| 24672 | 1040 | commit record, encrypted |
| 25712 | 7056 | 0 |

The commit record is `GCM(K, 0, SHA-256(head[0..24672]), record)` where
`K = HKDF(salt, MK, "hcv1 commit", 32)`. It has 1024 bytes, 0 after the last field:

| Offset | Length | Content |
| --- | --- | --- |
| 0 | 8 | generation, one more at each commit |
| 8 | 8 | length of the file |
| 16 | 8 | bytes of objects in use |
| 24 | 56 | place of the root directory |
| 80 | 56 | place of the list of slots |

A *place* is `offset1 n8 ‖ offset2 n8 ‖ length n8 ‖ key (32)`. Both offsets have the same bytes.

The two heads have the same content with different salts. If they differ, the valid one with the higher
generation counts, and the other is written again.

### Key slot

| Offset | Length | Content |
| --- | --- | --- |
| 0 | 2 | kind: 0 free, 1 password, 2 recovery key, 3 public key |
| 2 | 2 | for passwords: 1 if a key file is needed, too |
| 4 | 12 | for passwords: memory in KiB, passes, lanes, 4 bytes each |
| 16 | 32 | random salt |
| 48 | 32 | commitment |
| 80 | 48 | the encrypted master key |
| 128 | 1120 | for public keys: X-Wing ciphertext |
| 1248 | 288 | 0 |

The secret of the slot is

- password: `Argon2id(password, salt, secret = SHA-256(key file) or none)`, version 0x13, 32 bytes.
  By default 1 GiB, 3 passes, 4 lanes. More than 2 GiB is used only after a question, more than 4 GiB
  never;
- recovery key: the 32 bytes of the key;
- public key: the X-Wing shared secret. A shared X25519 secret of zeros is refused.

```
wrap ‖ commitment = HKDF(id, secret, "hcv1 slot" ‖ head[8..12] ‖ slot[0..48] ‖ slot[128..1248], 64)
slot[80..128]     = GCM(wrap, 0, "", MK)
```

The commitment is checked first. AES-GCM alone does not commit to its key, which would let an attacker
test many passwords with one prepared file. Below this level all keys come from authenticated places.

`MK` is 32 random bytes.

### Objects

An object is a file, a directory or the list of slots. It has a random key that encrypts nothing else.

```
K_gen = HKDF(id, MK, "hcv1 object", 32)
K_obj = HKDF(K_gen, 32 random bytes, generation n8 ‖ count n8, 32)
```

A reader does not need this: the key is in the parent. The generation and count, which goes on until
the program closes the container, only help if the random numbers are bad.

The content is padded with zeros to `padme(max(length, 4096))` bytes:

```
E = floor(log2 n),  S = floor(log2 E) + 1,  m = 2^(E - S) - 1,  padme(n) = (n + m) and not m
```

It is cut into chunks of 65536 bytes, the last one can be shorter. Chunk `i` becomes

```
GCM(K_obj, i n8 ‖ last (1 byte, 1 for the last chunk) ‖ 0 0 0, kind (1 byte), chunk)
```

with the kind 1 for directories, 2 for files, 3 for the list of slots. The nonce cannot repeat, because
an object is written once. Restoring or cloning the file does not change this.

Directories and the list of slots are written twice. A file is written once, in one or more parts; the
parts one after the other are the encrypted chunks.

### Directory

`number of entries (4)`, then the entries in the order of the bytes of their names. No name can be twice.

| Length | Content |
| --- | --- |
| 4 | length of the rest of the entry |
| 1 | 1 directory, 2 file, 3 symbolic link |
| 1 | bit 0: the rights are known, bit 1: the time is known |
| 2 + n | name: length and text, at most 1024 bytes, not `.` or `..`, without `/`, `\` and 0 |
| 8 + 4 | time of the last change: seconds since 1970 (signed), nanoseconds |
| 4 | rights as in Unix, 12 bits |
| 4 | attributes of Windows, 0 if unknown |
| … | directory: place (56) |
| … | file: length (8), key (32), number of parts (4), then offset (8) and length (8) of each |
| … | link: length (2) and target |
| … | anything more is from a later program: it is kept as it is |

### List of slots

`number (4)`, then for each: `slot (1) ‖ length (2) ‖ label ‖ length (2) ‖ public key or nothing`. The
public keys are here so that they can be given the new master key when everything is encrypted again.

## Writing

An object is never overwritten. A commit

1. appends the new objects, then every changed directory up to the root, and calls `fsync`;
2. writes head A and calls `fsync`;
3. writes head B and calls `fsync`.

After a power cut at any moment one of the heads is whole. What is after the committed length is cut off
at the next opening.

After step 3 no key leads to the old root, so a deleted or replaced file cannot be read even with the
password. This is not true for copies made earlier, and an SSD can keep old blocks of the heads.

The space is freed by compacting: a new file gets the objects as they are and new directories, then it
takes the place of the old one.

## Other files

**Private key** (`.hck`), 1392 bytes:

| Offset | Length | Content |
| --- | --- | --- |
| 0 | 8 | `HCVKEY1` and a 0 byte |
| 8 | 12 | memory in KiB, passes, lanes |
| 20 | 4 | 1 if a key file is needed, too |
| 24 | 8 | 0 |
| 32 | 32 | random `id` |
| 64 | 32 | random salt |
| 96 | 32 | commitment |
| 128 | 48 | the encrypted X-Wing seed (32) |
| 176 | 1216 | public key |

`wrap ‖ commitment = HKDF(id, Argon2id(…), "hcv1 identity" ‖ file[0..96] ‖ file[176..1392], 64)`, the
seed is in `GCM(wrap, 0, "", seed)`.

**Public key** (`.hcvpub`): one line, `hcvpub1 BASE64(key ‖ SHA-256(key)[0..4]) name`. Its fingerprint
is the first 20 bytes of `SHA-256(key)` in Base32.

**Recovery key**: `BASE32(key ‖ SHA-256(key)[0..3])` in groups of 7 letters.

**Seen states**: for each container `HKDF(id, MK, "hcv1 seen", 16)`, the highest generation, and
`HKDF(id, commit record, "hcv1 mark", 16)`. An older generation is an old copy. The same generation with
another mark means that two copies were changed independently.

## Checking an implementation

`crates/vault/tests/data` has a container with one slot of each kind, and `scripts/vault-read.py` is an
reader that shares no code with the program. It opens that container with every kind of key.

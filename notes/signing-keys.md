# The keys that sign releases

**The project signs a release only after the maintainer approved it.** The keys are never on a build machine and never in a repository.
Both were made on 2026-12-27. Their public halves are built in, and are in `crates/gluur-update/keys/`. The public updates are signed.

| Key | Fingerprint, as `gluur-sign public` prints it |
|---|---|
| daily | `409b080307b9b31b27c67c92144748430e95005fcd01a0bf087eb554a23d6a18` |
| offline | `f11405c629c9800f73e6d71793711c9dd64f84f9f7e5596a47fea6663bd4e37e` |

The fingerprint is the SHA-256 of the 97 bytes of the key itself. `sha256sum` of a key file, in PEM or DER, gives another number.

There are two, both ECDSA with P-384:

| Key | Where | For |
|---|---|---|
| daily | with the maintainer, not on a build machine | each release |
| offline | never on a computer with a network, with a copy in another place | when the daily one is lost or stolen |

A hardware token is the safest place for the daily key, because the key cannot leave it. In a file it needs a long passphrase.

A device accepts an update that one of the two signed. So whoever has either of them can put a program with full rights on every device whose owner installs it.

## Making them

Do this for `daily`, and then for `offline` on a computer without a network, for example one that was started from a live system.

### With openssl

It asks for a passphrase three times. Choose a long one for `offline` too, and keep it apart from the stick.

```bash
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -aes-256-cbc -out daily.pem
```

```bash
openssl pkey -in daily.pem -pubout -out daily.pub.pem
```

`daily.pem` is the key: keep it, and make a copy. `daily.pub.pem` is public.

### In a YubiKey

The key is made inside and never leaves it, so **there is no copy**. That is fine for `daily`, because `offline` can replace it. First change the PIN, the PUK and the management key
(`ykman piv access`). Slot 9c asks for the PIN each time.

```bash
ykman piv keys generate --algorithm ECCP384 9c daily.pub.pem
```

```bash
ykman piv certificates generate --subject "CN=Gluur daily" 9c daily.pub.pem
```

### In another token

It must be able to sign with ECDSA, P-384 and SHA-384, and give the public key as PEM or DER.

## Building them in

```bash
gluur-sign public daily.pub.pem
```

This prints the key as 194 digits, and its fingerprint. Both keys go into `KEYS` in `crates/gluur-update/src/package.rs`, as `&[built_in("04..."), built_in("04...")]`.
A build with one key or with a mistake in the digits stops. The first image that people get must have both, because an update cannot bring a device its first keys.
Write the two fingerprints down on paper, beside the offline key.

## Signing a release

1. Prepare. This prints the version, the boards and the SHA-256 of each file. Compare them with your own build.

   ```bash
   gluur-sign prepare 1.2.3 nanokvm-cube update.tosign out/riscv64/gluur
   ```

   For a whole system, give its version, the version of the server in it, and its two files:

   ```bash
   gluur-sign prepare --system 1.3.0 1.2.3 nanokvm-cube update.tosign KERNEL_FILE SYSTEM_FILE
   ```

   Step 3 then needs these two files instead of the program.

2. Sign `update.tosign`, which is a short text, with openssl:

   ```bash
   openssl dgst -sha384 -sign daily.pem -out update.sig update.tosign
   ```

   or with the YubiKey:

   ```bash
   yubico-piv-tool -a verify-pin --sign -s 9c -A ECCP384 -H SHA384 -i update.tosign -o update.sig
   ```

   or with another token. OpenSC's `pkcs11-tool` does it with the mechanism `ECDSA-SHA384`. Both usual forms of the signature work, DER and 96 bytes.

3. Put it together. This checks that the signature, the key and the files belong together, and writes nothing if they do not.

   ```bash
   gluur-sign finish update.tosign update.sig daily.pub.pem gluur-1.2.3.update out/riscv64/gluur
   ```

4. `gluur-sign check gluur-1.2.3.update` checks it with the built-in keys, as a device does.

## Test keys

A build for tests has the feature `test-keys` (`out/test/`). It accepts updates with test keys and none with the keys of releases. `--version` and the page say so. A normal build does not
know the option for them, and stops if somebody gives it `GLUUR_TEST_KEYS`. So no program accepts both.

`gluur-sign` makes test keys. They protect nothing. To build them in, for an image that is tried in a virtual machine:

```bash
gluur-sign test-key FOLDER/test-1
```

```bash
GLUUR_TEST_KEYS=$(gluur-sign public FOLDER/test-1.pub),$(gluur-sign public FOLDER/test-2.pub) tools/build.sh
```

`gluur-sign test-pack FOLDER/test-1 --system VERSION VERSION_OF_ITS_SERVER BOARDS NEW_FILE KERNEL_FILE SYSTEM_FILE` makes and signs an update for such a build.

## When a key is lost or stolen

1. Make a new key in its place, and build it in instead of the old one. `KEYS` has two again.
2. Release that version, signed with the **other** key, and add `--retire <old public key>`:

   ```bash
   gluur-sign prepare --retire daily.pub.pem 1.2.4 nanokvm-cube update.tosign out/riscv64/gluur
   ```

From then on, the old key does not count on a device that installed it, also after going back to an older version. An update cannot retire the key that signed it, so one always
works. If the offline key is the one that is gone, the daily one retires it in the same way.

**What this cannot do:**

- A device that does not install that update still trusts the old key. Tell people.
- If the storage of the versions is lost, the program of the image runs again, with the keys from its time. A new image helps.
- A thief who gets an update onto a device before that has full control of it.
- If both keys are gone, only a new image helps.

## What was tried

The way with openssl runs in a test at each check (`tools/sign/tests/openssl.rs`, OpenSSL 3.5), and the commands were tried with OpenSSL 4.1 and LibreSSL 3.3 on a Mac, with keys made for that and
deleted. **No token was tried.** The commands for the YubiKey come from the manuals of Yubico; try them with a spare slot first.

# schannel 0.1.31, with three changes

[schannel](https://github.com/steffengy/schannel-rs) (MIT, `LICENSE.md`) is what `ureq` and `native-tls` use for TLS on
Windows. The workspace `Cargo.toml` replaces the published crate with this copy (`[patch.crates-io]`).

**It stays offline.** `TlsStream::validate` in `src/tls_stream.rs` asks Windows to judge the server's certificate with two
more flags, so that Windows opens no connection of its own inside `bex.exe` to do it (`CLAUDE.md`, rule 9):

| Flag | Without it |
| --- | --- |
| `CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL` | Windows fetches Microsoft's list of root certificates (`ctldl.windowsupdate.com`) when its copy is old, and single roots, and what the row below says |
| `CERT_CHAIN_DISABLE_AIA` | A server that does not send its issuer's certificate makes Windows fetch it from the address written in the server's certificate. An address nobody typed, and a wait of 15 seconds when it does not answer |

**Not** `CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE`, which was here before. Windows has the public root certificates inside
`crypt32.dll` and puts one into the PC's store when a program first needs it. That flag keeps it from looking there too, so
a server with a certificate of, say, a public authority that no program on this PC had met yet was refused, and accepted on
the next PC. The two flags above are enough to stay offline: `docs/testing/windows-10.md` says how that was looked at.
Where a company has set the policy "Turn off Automatic Root Certificates Update" those roots stay hidden, for every program.

A certificate is trusted when the server sent the certificates between it and a root, or Windows has them, and the root
is installed in Windows or is the file the person chose. `bex-s3` and `bex-s3-ui` say in words what is missing.

**It says when an issuer is missing.** For a chain that ends before a root, because neither the server nor Windows has
the certificate of an issuer, `CertVerifyCertificateChainPolicy` gives `CERT_E_UNTRUSTEDROOT`. Without downloads that is
an everyday case with a remedy of its own, so `validate` returns `CERT_E_CHAINING` for it, as Windows' basic policy does.

**It shows the server's certificate to whoever judges it.** `CertValidationResult::server_certificate` is the certificate
of the connection itself, as SChannel has it. The published crate only gives the chain that Windows built, which is empty
or somebody else's certificate when that went wrong. `bex-s3` (`src/tls.rs`) needs it to compare the fingerprint with the
ones a person has accepted, and to show a refused certificate.

**Its version ends in `+bex.5`.** Raise that number with every change here. All checkouts share one target folder, and
Cargo tells apart what they build from this crate by nothing but its name and version: with the same number, a build can
silently link the copy of another checkout.

`VALIDATES_OFFLINE` in `src/lib.rs` is there for `bex-s3` to refer to: without the patch, the Windows build fails instead
of quietly going online again.

Left out: `src/test.rs`, which connects to sites on the internet.

**To update:** copy the new version's `src/` and `Cargo.toml` here, make the change again (search for `Bex:`), and raise
the version in the workspace `Cargo.toml`. `diff -r` of `src/` against the published crate shows nothing else.

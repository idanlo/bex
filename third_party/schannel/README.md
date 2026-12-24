# schannel 0.1.31, with changes

[schannel](https://github.com/steffengy/schannel-rs) (MIT, `LICENSE.md`) is what `ureq` and `native-tls` use for TLS on
Windows. The workspace `Cargo.toml` replaces the published crate with this copy (`[patch.crates-io]`).

**It stays offline.** `TlsStream::validate` in `src/tls_stream.rs` asks Windows to judge the server's certificate with two
more flags (`CHAIN_FLAGS`), so that Windows opens no connection of its own inside `bex.exe` to do it (`CLAUDE.md`, rule 9):

| Flag | Without it |
| --- | --- |
| `CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL` | Windows fetches Microsoft's list of root certificates (`ctldl.windowsupdate.com`) when its copy is old, and single roots, and what the row below says |
| `CERT_CHAIN_DISABLE_AIA` | A server that does not send its issuer's certificate makes Windows fetch it from the address written in the server's certificate. An address nobody typed, and a wait of 15 seconds when it does not answer |

`CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE` was a third one until 24 December 2026, and must not come back. Its name says
"update", but it also hides the public authorities that Windows was shipped with (in `crypt32.dll`) until some other
program has needed them. Good certificates of Sectigo, DigiCert, Amazon and others were refused on PCs where that had not
happened. Without it, and with the two above, Windows asks nobody: no DNS question and no connection was seen while
public and private chains were judged, also when Windows had no list of authorities at all, while the same without
`CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL` went to `ctldl.windowsupdate.com` at once (`docs/research/terminal-s3.md`; an
earlier look is in `docs/testing/windows-10.md`). Like any program that asks, Bex then has Windows add the authority to
the PC's own store. Where a company has set the policy "Turn off Automatic Root Certificates Update" those authorities
stay hidden, for every program.

A certificate is trusted when the server sent the certificates between it and a root, or Windows has them, and the root
is installed in Windows or is the file the person chose. `bex-s3` and `bex-s3-ui` say in words what is missing.

**It can be given an issuer's certificate without trusting it.** `Builder::links` in `src/tls_stream.rs` takes a store with
certificates that Windows may use to build the chain, beside those the server sent. They go into `hAdditionalStore` of
`CertGetCertificateChain`, which is for "supporting certificates": a root in there is not a trusted one, and a chain that
ends in it is refused like any other with an unknown authority. `cert_store` is the other thing, for a file that the
person chose, and what is in there is trusted. `bex-s3` puts in `links` what "Fetch certificate" brought.

**It has a second way to ask for encryption.** SChannel is asked for a credential with `SCH_CREDENTIALS` from Windows 10
1809 on, as Microsoft documents it, and as .NET does from build 18836 on. curl uses it from build 20348 on only, and the
older `SCHANNEL_CRED` on every Windows 10. The published crate says "I have only seen this work on win 11", and so can we.
So when Windows refuses the newer structure, `Builder::acquire` asks once more with the older one, with TLS 1.2 and without
1.3, which that one doesn't have. `SchannelCred::asked_with` says which one it was and with what number the newer one was
refused, for "Copy details". `Builder::spoil_newer` makes Windows refuse it, for a test of `bex-s3`; nothing else calls it.

**It says when an issuer is missing.** For a chain that ends before a root, because neither the server nor Windows has
the certificate of an issuer, `CertVerifyCertificateChainPolicy` gives `CERT_E_UNTRUSTEDROOT`. Without downloads that is
an everyday case with a remedy of its own, so `validate` returns `CERT_E_CHAINING` for it, as Windows' basic policy does.

**It shows the server's certificate to whoever judges it.** `CertValidationResult::server_certificate` is the certificate
of the connection itself, as SChannel has it. The published crate only gives the chain that Windows built, which is empty
or somebody else's certificate when that went wrong. `bex-s3` (`src/tls.rs`) needs it to compare the fingerprint with the
ones a person has accepted, and to show a refused certificate.

**It says all that Windows said.** `CertValidationResult::judgement` has the certificates the server sent, the chain
Windows built with the status of each, and the unchanged verdict. "Copy details" in Bex shows them.

`VALIDATES_OFFLINE` in `src/lib.rs` is there for `bex-s3` to refer to: without the patch, the Windows build fails instead
of quietly going online again.

Left out: `src/test.rs`, which connects to sites on the internet.

**Its version ends in `+bex.7`.** Raise that number with every change here. All checkouts share one target folder, and
Cargo tells apart what they build from a crate outside of the workspace by nothing but its name and version: with the
same number, a build can silently link the copy of another checkout.

**To update:** copy the new version's `src/` and `Cargo.toml` here, make the change again (search for `Bex:`), and raise
the version in the workspace `Cargo.toml`. `diff -r` of `src/` against the published crate shows nothing else.

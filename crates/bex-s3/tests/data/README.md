Certificates for tests, made with openssl. Nothing uses them, and their keys are no secrets.

- `signed.der`, `self-signed.der`: what `src/certificate.rs` reads.
- `first`, `second`: two self-signed certificates with the same names (`localhost`, 127.0.0.1) and different keys, for the
  servers of `tests/certificates.rs`. They have the same length, which the test with the exchanged certificate needs.
- `renewed/`: one server through the years, renewed and not (`tests/decides.rs`). `make.sh` makes them anew.
- `public-authority.pem`: the root certificate of SSL.com, as every Windows has it. `tests/authorities.rs` asks Windows about it.

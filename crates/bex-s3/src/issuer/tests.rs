use super::*;

const SIGNED: &[u8] = include_bytes!("../../tests/data/signed.der");

fn asks(address: &str) -> Option<(String, String)> {
    let source = Source::parse(address.as_bytes())?;
    Some((source.host(), source.address()))
}

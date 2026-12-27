//! Takes the update address and the public key from outside: `BEX_UPDATE_ADDRESS` and `BEX_UPDATE_KEY`, which
//! `tools/build-win --updates-from <file>` sets. Without them the build has neither, and never asks anybody.
//!
//! The repository is public and an address can be a company's internal name, so it is never written down here.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let given = |name: &str| {
        println!("cargo:rerun-if-env-changed={name}");
        env::var(name).ok().filter(|value| !value.is_empty())
    };
    match (given("BEX_UPDATE_ADDRESS"), given("BEX_UPDATE_KEY")) {
        (None, None) => {}
        (Some(address), Some(key)) => {
            assert!(
                is_address(&address),
                "BEX_UPDATE_ADDRESS must be the http:// or https:// address of a folder, ending in /, and nothing more"
            );
            assert!(
                is_key(&key),
                "BEX_UPDATE_KEY must be the public key that tools/sign-update wrote: 88 letters"
            );
            println!("cargo:rustc-env=BEX_BUILT_UPDATE_ADDRESS={address}");
            // tools/sign-update looks for this text in bex.exe, so that nobody signs a build that couldn't go on updating.
            println!("cargo:rustc-env=BEX_BUILT_UPDATE_KEY=bex-update-key:{key}");
        }
        _ => {
            panic!("BEX_UPDATE_ADDRESS and BEX_UPDATE_KEY belong together: one of them is missing")
        }
    }
}

fn is_address(address: &str) -> bool {
    let rest = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        !rest.starts_with('/')
            && rest.ends_with('/')
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~/:[]%".contains(&b))
    })
}

/// 64 bytes in base64.
fn is_key(key: &str) -> bool {
    key.len() == 88
        && key.ends_with("==")
        && key[..86]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

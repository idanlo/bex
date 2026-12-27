//! Gives bex.exe its manifest, its icon and its version information.
//!
//! All three are Windows resources. `llvm-rc` compiles them on any system, and the linker takes the result as one
//! more input, so no C compiler and no helper crate is involved.

use std::{
    env,
    error::Error,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::Command,
};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources");
    let resources = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?).join("resources");
    let out = PathBuf::from(env::var("OUT_DIR")?);

    // Compress the licence text at build time (~257 KB -> ~60 KB) so it does not sit raw in .rdata.
    let notices = fs::read(resources.join("third-party-notices.txt"))?;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(&notices)?;
    fs::write(out.join("third-party-notices.zlib"), encoder.finish()?)?;

    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    fs::write(out.join("bex.rc"), resource_script(&resources)?)?;

    let compiler = resource_compiler();
    let status = Command::new(&compiler)
        // The script includes nothing, and preprocessing would need clang.
        .args(["/no-preprocess", "/fo", "bex.res", "bex.rc"])
        // Relative names, because an absolute Unix path looks like an option to it.
        .current_dir(&out)
        .status()
        .map_err(|error| format!("cannot run {}: {error}", compiler.display()))?;
    if !status.success() {
        return Err(format!("{} failed: {status}", compiler.display()).into());
    }
    println!(
        "cargo:rustc-link-arg-bins={}",
        out.join("bex.res").display()
    );
    // Microsoft's static C runtime names debug files that are not in its package. The linker says so once per
    // object, which buries every warning that matters.
    println!("cargo:rustc-link-arg-bins=/ignore:4099");
    Ok(())
}

/// `llvm-rc` from the PATH that `tools/build-win` sets up, or from Homebrew for a plain `cargo check`.
fn resource_compiler() -> PathBuf {
    println!("cargo:rerun-if-env-changed=BEX_RC");
    if let Some(chosen) = env::var_os("BEX_RC") {
        return chosen.into();
    }
    let homebrew = Path::new("/opt/homebrew/opt/llvm/bin/llvm-rc");
    if homebrew.exists() {
        return homebrew.into();
    }
    "llvm-rc".into()
}

fn resource_script(resources: &Path) -> Result<String, Box<dyn Error>> {
    let version = env::var("CARGO_PKG_VERSION")?;
    let mut numbers = version
        .split(['.', '-', '+'])
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .chain([0; 4]);
    let numbers = [(); 4]
        .map(|()| numbers.next().unwrap_or(0).to_string())
        .join(",");
    // Several packages of one version exist while Bex is young. The packager names the commit and the time here, and
    // Explorer shows them as "Product version" under Properties, Details. Other builds leave it out.
    println!("cargo:rerun-if-env-changed=BEX_BUILD");
    let product = match env::var("BEX_BUILD") {
        Ok(build) if !build.is_empty() && !build.contains(['"', '\\']) => {
            format!("{version}, build {build}")
        }
        _ => version.clone(),
    };
    // A person can tell from the file whom it asks for updates. crates/bex-update/build.rs has looked at the address.
    println!("cargo:rerun-if-env-changed=BEX_UPDATE_ADDRESS");
    let address = env::var("BEX_UPDATE_ADDRESS").unwrap_or_default();
    let host = address.split('/').nth(2).unwrap_or_default();
    let product = if host.is_empty() {
        product
    } else {
        format!("{product}, updates from {host}")
    };
    let quote = |path: PathBuf| path.display().to_string().replace('\\', "\\\\");
    // Resource 1 of type ICON is the one GPUI puts on its windows, and the one Explorer shows for the file.
    // 24 is RT_MANIFEST and must have id 1 in an exe.
    Ok(format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Bex"
      VALUE "ProductName", "Bex"
      VALUE "InternalName", "bex"
      VALUE "OriginalFilename", "bex.exe"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{product}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = quote(resources.join("bex.ico")),
        manifest = quote(resources.join("bex.manifest.xml")),
    ))
}

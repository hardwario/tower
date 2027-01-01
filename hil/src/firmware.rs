//! The firmware workspace: the harness builds the images it flashes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Locate the firmware workspace the bench tests build images from (`just build
/// example …`). Default: `../firmware` relative to this crate, its sibling in the monorepo
/// (`hil/` and `firmware/` share one root). For any other layout, point `TOWER_FIRMWARE_DIR`
/// at a firmware checkout. Validated by the presence of its
/// `justfile` (the harness drives builds through `just`), so a wrong path fails HERE with
/// instructions instead of as a cryptic spawn error inside a test.
pub fn firmware_dir() -> Result<PathBuf, String> {
    firmware_dir_of(std::env::var_os("TOWER_FIRMWARE_DIR"))
}

fn firmware_dir_of(named: Option<OsString>) -> Result<PathBuf, String> {
    let dir = match named {
        Some(dir) => PathBuf::from(dir),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../firmware"),
    };
    if dir.join("justfile").is_file() {
        Ok(dir)
    } else {
        Err(format!(
            "HIL: no firmware workspace at {} (its justfile is missing). The default is the \
             `firmware` directory next to `hil/` (the monorepo layout); set \
             TOWER_FIRMWARE_DIR=/path/to/firmware for any other layout.",
            dir.display()
        ))
    }
}

/// Build a firmware target into the checkout's `target/firmware.bin` with `just build <kind>
/// <name>` (`kind` = `example` | `app`; an image under `bench/` is an `example` to cargo) and return
/// the bin path. (Kept as a `just` call rather than re-implementing objcopy: the firmware justfile owns
/// the build.)
///
/// `TOWER_FEATURES` is ALWAYS set explicitly (to `features`, empty meaning "no features"): the
/// justfile reads it with `env_var_or_default`, so an operator's exported `TOWER_FEATURES` (say
/// `role-node` left over from a manual flash) would otherwise silently change the gateway build.
pub fn build_image(kind: &str, name: &str, features: &str) -> Result<PathBuf, String> {
    let repo = firmware_dir()?;
    let out = Command::new("just")
        .current_dir(&repo)
        .args(["build", kind, name])
        .env("TOWER_FEATURES", features)
        .output()
        .map_err(|e| format!("HIL: spawn `just build {kind} {name}`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "HIL: `just build {kind} {name}` (features {features:?}) failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    // `just build` writes the merged image to target/firmware.bin (see the justfile `bin`).
    Ok(repo.join("target/firmware.bin"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_dir_resolves_and_reports_missing() {
        let base = std::env::temp_dir().join(format!("tower-hil-fwdir-{}", std::process::id()));
        let with = base.join("with");
        let without = base.join("without");
        std::fs::create_dir_all(&with).expect("mk with dir");
        std::fs::create_dir_all(&without).expect("mk without dir");
        std::fs::write(with.join("justfile"), "# hil test fixture\n").expect("write justfile");
        let resolve = |dir: Option<&Path>| firmware_dir_of(dir.map(|d| d.as_os_str().to_owned()));
        let (default_res, with_res, without_res) =
            (resolve(None), resolve(Some(&with)), resolve(Some(&without)));
        let _ = std::fs::remove_dir_all(&base);

        // Default (no override) is the sibling `../firmware` directory (the monorepo layout),
        // whether or not it exists on this machine: Ok carries that path, Err names it.
        let expected_default = Path::new(env!("CARGO_MANIFEST_DIR")).join("../firmware");
        match default_res {
            Ok(p) => assert_eq!(p, expected_default),
            Err(e) => assert!(
                e.contains(&expected_default.display().to_string()),
                "default-path error should name ../firmware, got: {e}"
            ),
        }

        // Override → a dir WITH a justfile resolves Ok to exactly that dir.
        assert_eq!(with_res.expect("dir with a justfile resolves"), with);

        // Override → a dir WITHOUT a justfile is an Err naming the path and the missing justfile.
        let err = without_res.expect_err("dir without a justfile must fail");
        assert!(
            err.contains(&without.display().to_string()),
            "err names the bad path: {err}"
        );
        assert!(
            err.contains("justfile"),
            "err mentions the missing justfile: {err}"
        );
    }
}

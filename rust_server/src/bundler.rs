//! Bundler behavior replicated from `net.minecraft.bundler.Main` (the 4-class
//! bootstrap in the fat jar):
//!  - read `META-INF/versions.list` (one line: `<sha1> <version> <rel-path>`);
//!  - extract the inner server jar to `.mcbundler-cache/<version>/<rel-path>`;
//!  - verify the SHA-1 of the extracted file matches the list entry
//!    (a mismatch aborts startup — this is how the fat jar self-authenticates);
//!  - then hand off to the real server (vanilla re-launches the JVM with the
//!    extracted jar + `META-INF/libraries` classpath; the Rust replica *is* the
//!    server, so the hand-off is the extraction + verification step).
//! `version.json` at the jar root carries the version/protocol metadata
//! (id 26.3, protocol 777, world_version 5023).

use sha1::{Digest, Sha1};
use std::path::Path;

pub struct BundlerPlan {
    pub inner_path: String,
    pub version: String,
    pub sha1: String,
    pub protocol: i32,
    pub world_version: u32,
}

/// Parse versions.list + version.json from the fat jar, extract & verify the
/// inner server jar. Returns the plan on success.
pub fn run_bundler(jar_path: &Path, cache_dir: &Path) -> Result<BundlerPlan, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(jar_path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;

    let mut versions_list: Vec<(String, String, String)> = Vec::new();
    let mut version_json = serde_json::Value::Null;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().to_string();
        match name.as_str() {
            "META-INF/versions.list" => {
                let mut s = String::new();
                f.read_to_string(&mut s).map_err(|e| e.to_string())?;
                for line in s.lines() {
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    let mut parts = t.split_whitespace();
                    let sha1 = parts.next().unwrap_or("").to_string();
                    let version = parts.next().unwrap_or("").to_string();
                    let rel = parts.next().unwrap_or("").to_string();
                    versions_list.push((sha1, version, rel));
                }
            }
            "version.json" => {
                let mut s = String::new();
                f.read_to_string(&mut s).map_err(|e| e.to_string())?;
                version_json = serde_json::from_str(&s).map_err(|e| e.to_string())?;
            }
            _ => {}
        }
    }
    if versions_list.is_empty() {
        return Err("no versions.list entries found".into());
    }
    let (sha1_expected, version, rel_path) = versions_list[0].clone();
    // extract
    let target = cache_dir.join(version.as_str()).join(Path::new(&rel_path).file_name().unwrap());
    std::fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
    let inner_name = format!("META-INF/versions/{}", rel_path);
    let src_idx = zip
        .file_names()
        .position(|n| n == inner_name)
        .ok_or_else(|| format!("inner jar {} not found", inner_name))?;
    let mut out = std::fs::File::create(&target).map_err(|e| e.to_string())?;
    let mut src = zip.by_index(src_idx).map_err(|e| e.to_string())?;
    std::io::copy(&mut src, &mut out).map_err(|e| e.to_string())?;
    // verify SHA-1
    let mut bytes = Vec::new();
    std::fs::File::open(&target)
        .map_err(|e| e.to_string())?
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let digest = hex::encode(Sha1::digest(&bytes));
    if digest != sha1_expected {
        return Err(format!(
            "SHA-1 mismatch: expected {} but got {}",
            sha1_expected, digest
        ));
    }
    let protocol = version_json
        .get("protocol_version")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let world_version = version_json
        .get("world_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let id = version_json
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    Ok(BundlerPlan {
        inner_path: target.to_string_lossy().to_string(),
        version: id,
        sha1: sha1_expected,
        protocol,
        world_version,
    })
}

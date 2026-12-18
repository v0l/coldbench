use std::path::{Path, PathBuf};
use std::process::Command;

#[test]
fn desktop_build_uses_the_system_clipboard_and_opens_links() {
    let out = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--offline",
            "-e",
            "features,normal",
            "-i",
            "egui-winit",
            "-p",
            "coldbench",
            "--no-default-features",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo tree");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let tree = String::from_utf8_lossy(&out.stdout);
    for feature in ["clipboard", "links"] {
        assert!(
            tree.contains(&format!("egui-winit feature \"{feature}\"")),
            "build lacks egui-winit/{feature}:\n{tree}"
        );
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn package_dir(name: &str) -> PathBuf {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo metadata");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let manifest = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("no package {name}"))["manifest_path"]
        .as_str()
        .unwrap()
        .to_string();
    Path::new(&manifest).parent().unwrap().to_path_buf()
}

fn is_hex4(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn check_rule_syntax(rules: &str) -> Vec<(String, String)> {
    let mut ids = Vec::new();
    for line in rules.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut vendor = None;
        let mut product = None;
        for part in line.split(',').map(str::trim) {
            let (key, value) = ["==", "+=", "="]
                .iter()
                .find_map(|op| part.split_once(op))
                .unwrap_or_else(|| panic!("not an assignment: {part} in {line}"));
            let (key, value) = (key.trim(), value.trim());
            assert!(
                !key.is_empty()
                    && value.len() >= 2
                    && value.starts_with('"')
                    && value.ends_with('"'),
                "bad assignment {part} in {line}"
            );
            let value = &value[1..value.len() - 1];
            match key {
                "ATTR{idVendor}" | "ATTRS{idVendor}" => {
                    assert!(is_hex4(value), "bad vendor id in {line}");
                    vendor = Some(value.to_string());
                }
                "ATTR{idProduct}" | "ATTRS{idProduct}" => {
                    assert!(is_hex4(value), "bad product id in {line}");
                    product = Some(value.to_string());
                }
                _ => {}
            }
        }
        assert_eq!(vendor.is_some(), product.is_some(), "half an id in {line}");
        if let (Some(v), Some(p)) = (vendor, product) {
            ids.push((v, p));
        }
    }
    ids.sort();
    ids.dedup();
    assert!(!ids.is_empty());
    ids
}

fn udevadm_verifies(rules: &Path) -> Option<bool> {
    let help = Command::new("udevadm").args(["verify", "--help"]).output().ok()?;
    if !help.status.success() {
        return None;
    }
    let out = Command::new("udevadm").args(["verify", "--no-style"]).arg(rules).output().ok()?;
    if !out.status.success() {
        eprintln!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Some(out.status.success())
}

#[test]
fn udev_rules_verify_and_match_the_supported_signers() {
    if !cfg!(target_os = "linux") {
        eprintln!("skipped: udev rules only apply on Linux");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rules_path = root.join("packaging/linux/60-coldbench.rules");
    match udevadm_verifies(&rules_path) {
        Some(ok) => assert!(ok, "udevadm verify failed"),
        None => eprintln!("udevadm verify unavailable, using the built in syntax check"),
    }
    let ids = check_rule_syntax(&read(&rules_path));

    let jade = read(&root.join("crates/hww/src/jade.rs"));
    let signer_sources = [
        jade.clone(),
        read(&package_dir("coldcard").join("src/lib.rs")),
        read(&package_dir("trezor-client").join("src/transport/mod.rs")),
    ]
    .join("\n")
    .to_lowercase();

    for (vid, pid) in &ids {
        let known = signer_sources.contains(&format!("(0x{vid}, 0x{pid})"))
            || signer_sources.contains(&format!("vid: u16 = 0x{vid}"))
            || signer_sources.contains(&format!("pid: u16 = 0x{pid}"));
        assert!(known, "{vid}:{pid} is in the rules but in no supported signer");
    }

    let mut rest = jade.as_str();
    while let Some(i) = rest.find("(0x") {
        let tail = &rest[i + 1..];
        let pair = tail.split(')').next().unwrap_or("");
        rest = tail;
        if let Some((v, p)) = pair.split_once(", 0x") {
            let (v, p) = (v.trim_start_matches("0x").to_lowercase(), p.to_lowercase());
            if is_hex4(&v) && is_hex4(&p) {
                assert!(ids.contains(&(v.clone(), p.clone())), "jade {v}:{p} has no rule");
            }
        }
    }
}

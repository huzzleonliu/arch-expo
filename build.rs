use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets");

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets = manifest.join("assets");
    let mut files = Vec::new();
    collect(&assets, "assets", &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::from(
        "/// 仓库 `assets/` 下的内置 TOML（虚拟路径 → 内容）。\npub static EMBEDDED_CONFIG: &[(&str, &str)] = &[\n",
    );
    for (virt, rel) in &files {
        let virt_esc = virt.replace('\\', "/");
        let rel_esc = rel.replace('\\', "/");
        out.push_str(&format!(
            "    (\"{virt_esc}\", include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{rel_esc}\"))),\n"
        ));
    }
    out.push_str("];\n");

    let dest = PathBuf::from(env::var("OUT_DIR").unwrap()).join("embedded_config.rs");
    fs::write(dest, out).unwrap();
}

fn collect(dir: &Path, rel: &str, out: &mut Vec<(String, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let child_rel = format!("{rel}/{name}");
        if path.is_dir() {
            collect(&path, &child_rel, out);
        } else if name.ends_with(".toml") {
            let virt = child_rel
                .strip_prefix("assets/")
                .unwrap_or(&child_rel)
                .replace('\\', "/");
            out.push((virt, child_rel.replace('\\', "/")));
        }
    }
}

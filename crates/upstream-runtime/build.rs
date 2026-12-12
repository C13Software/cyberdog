use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}
fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let vendor = manifest.join("vendor");
    println!("cargo:rerun-if-changed=vendor");
    println!("cargo:rerun-if-changed=src");
    let root = manifest.join("../..");
    let module_root = root.join("assets/upstream/fixbrowser-0.4");
    let scripts_root = root.join("assets/scripts");
    println!("cargo:rerun-if-changed={}", module_root.display());
    println!("cargo:rerun-if-changed={}", scripts_root.display());
    let mut embed = String::from("/* Generated from unchanged, licensed upstream assets. */\n#include <stddef.h>\ntypedef struct { const char *name; const unsigned char *bytes; size_t len; } CdAsset;\n");
    let mut all = Vec::new();
    for (prefix, dir) in [("module", &module_root), ("script", &scripts_root)] {
        let mut paths = Vec::new();
        files(dir, &mut paths);
        paths.sort();
        for path in paths {
            let name = format!(
                "{prefix}/{}",
                path.strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            );
            let bytes = fs::read(&path).unwrap();
            let index = all.len();
            writeln!(embed, "static const unsigned char cd_asset_{index}[] = {{").unwrap();
            for chunk in bytes.chunks(32) {
                for byte in chunk {
                    write!(embed, "{byte},").unwrap();
                }
                embed.push('\n');
            }
            embed.push_str("0};\n");
            all.push((name, bytes.len()));
        }
    }
    embed.push_str("static const CdAsset cd_assets[] = {\n");
    for (index, (name, len)) in all.iter().enumerate() {
        writeln!(embed, "{{{:?}, cd_asset_{index}, {len}}},", name).unwrap();
    }
    embed.push_str("{NULL,NULL,0}};\n");
    fs::write(output.join("embedded_assets.h"), embed).unwrap();
    let host = env::var("HOST").unwrap();
    let compiler = cc::Build::new().host(&host).target(&host).get_compiler();
    let generator = output.join(if cfg!(windows) {
        "gencharsets.exe"
    } else {
        "gencharsets"
    });
    // Preserve the host compiler's environment and driver arguments. MSVC's
    // output flags differ from GCC/Clang, and this generator runs on the host.
    let mut generator_command = compiler.to_command();
    generator_command
        .current_dir(&output)
        .arg(vendor.join("gencharsets.c"));
    if compiler.is_like_msvc() {
        generator_command
            .arg(format!("/Fe{}", generator.display()))
            .arg(format!("/Fo{}", output.join("gencharsets.obj").display()));
    } else {
        generator_command.arg("-o").arg(&generator);
    }
    let status = generator_command.status().expect("compile charset generator");
    assert!(status.success(), "charset generator compilation failed");
    let status = Command::new(&generator)
        .current_dir(&vendor)
        .arg("charsets")
        .arg(output.join("embed_charsets.h"))
        .arg("embed_charsets")
        .status()
        .unwrap();
    assert!(status.success(), "charset generation failed");
    let mut common = cc::Build::new();
    if target == "windows" {
        common.include(manifest.join("src/windows"));
    }
    common
        .include(&vendor)
        .include(&output)
        .include(manifest.join("src"))
        .define("FIXSCRIPT_NO_JIT", None)
        .warnings(false)
        .flag_if_supported("-Wno-deprecated-declarations");
    for name in [
        "fixscript.c",
        "css.c",
        "bigint.c",
        "crypto.c",
        "crypto_aes.c",
        "monocypher.c",
        "fixtask.c",
    ] {
        common.file(vendor.join(name));
    }
    common
        .file(manifest.join("src/bridge.c"))
        .file(manifest.join("src/network_guard.c"))
        .file(manifest.join("src/selector_guard.c"));
    common.compile("cyberdog_upstream");
    let mut util = cc::Build::new();
    util.include(&vendor)
        .include(&output)
        .define("FIXSCRIPT_NO_JIT", None)
        .define(
            "script_load_file",
            Some("cyberdog_original_script_load_file"),
        )
        .warnings(false)
        .file(vendor.join("util.c"))
        .compile("cyberdog_upstream_util");
    let mut scripts = cc::Build::new();
    scripts
        .include(&vendor)
        .define("FIXSCRIPT_NO_JIT", None)
        .define("fixscript_create_heap", Some("cyberdog_script_create_heap"))
        .define(
            "fixscript_register_native_func",
            Some("cyberdog_script_register_native_func"),
        )
        .warnings(false)
        .file(vendor.join("script.c"))
        .compile("cyberdog_upstream_scripts");
    let mut io = cc::Build::new();
    io.include(&vendor)
        .define("FIXSCRIPT_NO_JIT", None)
        .warnings(false);
    if target == "windows" {
        io.file(manifest.join("src/windows/fixio.c"));
    } else {
        io.file(vendor.join("fixio.c"))
            .define("connect", Some("cyberdog_guarded_connect"));
    }
    io.compile("cyberdog_upstream_io");
    if target == "windows" {
        for lib in ["ws2_32", "mswsock", "advapi32", "userenv", "winmm", "user32"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else {
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-lib=pthread");
        if target != "macos" {
            println!("cargo:rustc-link-lib=dl");
            println!("cargo:rustc-link-lib=rt");
        }
    }
}

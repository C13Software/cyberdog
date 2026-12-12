#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cyberdog-network-guards-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create isolated native test directory");
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn native_network_guards_preserve_io_and_enforce_policy_and_limits() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let temporary = TestDirectory::new();
    let executable = temporary.0.join("network-guard-harness");
    let compilation = Command::new("cc")
        .args([
            "-std=c11",
            "-D_POSIX_C_SOURCE=200809L",
            "-Wall",
            "-Wextra",
            "-Werror",
        ])
        .arg("-I")
        .arg(root.join("vendor"))
        .arg("-I")
        .arg(root.join("src"))
        .arg(root.join("src/network_guard.c"))
        .arg(root.join("tests/network_guard_harness.c"))
        .arg("-o")
        .arg(&executable)
        .output()
        .expect("run the system C compiler for the production network guard");
    assert!(
        compilation.status.success(),
        "native network guard harness did not compile:\n{}\n{}",
        String::from_utf8_lossy(&compilation.stdout),
        String::from_utf8_lossy(&compilation.stderr)
    );
    let result = Command::new(&executable)
        .output()
        .expect("run native network guard harness");
    assert!(
        result.status.success(),
        "native network guard regression failed:\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("reset tests passed"));
}

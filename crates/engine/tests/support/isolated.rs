use std::process::Command;

const CHILD: &str = "WEFT_ISOLATED_TEST";

/// Content is frozen once per process, so a test that freezes its own cannot share one with
/// another that does. The first call starts this test binary again for that test alone and
/// returns false after it passed there; inside that run it returns true, and the test goes on.
pub fn alone(module: &str, test: &str) -> bool {
    // `module_path!()` starts with the crate, the harness names tests from inside it.
    let name = format!("{}::{test}", module.split_once("::").map_or(module, |m| m.1));
    if std::env::var(CHILD).is_ok_and(|running| running == name) {
        return true;
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--include-ignored"])
        .env(CHILD, &name)
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && stdout.contains("1 passed"), "{name} failed in its own process:\n{stdout}{stderr}");
    false
}

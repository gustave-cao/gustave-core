//! Loads arbitrary bytes as a `.gustave` file: must return (Ok or Err), never panic.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(dir) = tempfile::tempdir() else { return };
    let path = dir.path().join("fuzz.gustave");
    if std::fs::write(&path, data).is_ok() {
        let _ = gustave_storage::load(&path);
    }
});

//! Integration tests for `sqlfluff-rs` per-directory config caching and inline
//! directive isolation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sqlfluffrs_cli_{prefix}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_unparsable(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            map.contains_key("unparsable") || map.values().any(has_unparsable)
        }
        serde_json::Value::Array(arr) => arr.iter().any(has_unparsable),
        _ => false,
    }
}

#[test]
fn parse_caches_per_directory_and_isolates_inline_directives() {
    let tmp = TempDir::new("config_caching");
    let root = tmp.path();

    fs::write(
        root.join(".sqlfluff"),
        "[sqlfluff]\ndialect = ansi\ntemplater = raw\n",
    )
    .unwrap();

    let ansi_dir = root.join("01_ansi");
    fs::create_dir_all(&ansi_dir).unwrap();
    fs::write(
        ansi_dir.join("01_inline.sql"),
        "-- sqlfluff:dialect:postgres\nVACUUM ANALYZE foo;\n",
    )
    .unwrap();
    fs::write(ansi_dir.join("02_still_ansi.sql"), "VACUUM ANALYZE foo;\n").unwrap();
    fs::write(ansi_dir.join("03_plain.sql"), "SELECT 2;\n").unwrap();

    let pg_dir = root.join("02_pg");
    fs::create_dir_all(&pg_dir).unwrap();
    fs::write(pg_dir.join(".sqlfluff"), "[sqlfluff]\ndialect = postgres\n").unwrap();
    fs::write(pg_dir.join("01_pg.sql"), "VACUUM ANALYZE foo;\n").unwrap();
    fs::write(pg_dir.join("02_pg.sql"), "VACUUM ANALYZE bar;\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_sqlfluff-rs"))
        .args(["parse", "--format", "json", "."])
        .current_dir(root)
        .output()
        .expect("run sqlfluff-rs");

    // 02_still_ansi.sql has a parse error under ANSI, so exit code is 1 (fail),
    // not 2 (fatal error) or 0 (success).
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let docs: Vec<serde_json::Value> =
        serde_json::from_slice(&output.stdout).expect("valid JSON output");
    assert_eq!(docs.len(), 5);

    let by_name: std::collections::HashMap<String, &serde_json::Value> = docs
        .iter()
        .map(|doc| {
            let fp = doc["filepath"].as_str().expect("filepath string");
            let name = Path::new(fp)
                .file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned();
            (name, doc)
        })
        .collect();

    // Inline postgres directive applies to 01_inline.sql only and does not leak
    // into the cached config used by 02_still_ansi.sql.
    assert!(!has_unparsable(&by_name["01_inline.sql"]["segments"]));
    assert!(has_unparsable(&by_name["02_still_ansi.sql"]["segments"]));
    assert!(!has_unparsable(&by_name["03_plain.sql"]["segments"]));

    // 02_pg resolves its own `.sqlfluff` (dialect = postgres) independently of
    // 01_ansi's cached config.
    assert!(!has_unparsable(&by_name["01_pg.sql"]["segments"]));
    assert!(!has_unparsable(&by_name["02_pg.sql"]["segments"]));
}

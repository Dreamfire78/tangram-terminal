use super::*;
use crate::connview::DeleteMany;
use tangram_secrets::MemoryStore;

/// A `connections.toml` of invented connections in a fresh temporary folder.
fn setup(tag: &str, content: &str) -> (std::path::PathBuf, Paths) {
    let dir = std::env::temp_dir().join(format!("tangram-multi-ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::in_home(&dir);
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.connections_file(), content).unwrap();
    (dir, paths)
}

const FILE: &str = "[[ssh]]\nname = \"web1\"\nhost = \"web1.example.test\"\n\n[[rdp]]\nname = \"pc1\"\nhost = \"pc1.example.test\"\n\n[[rdp]]\nname = \"pc2\"\nhost = \"pc2.example.test\"\n";

fn remember(store: &MemoryStore, name: &str) {
    store
        .set(&crate::rdpcred::key(name), "invented-test-value", "test")
        .unwrap();
}

fn has(store: &MemoryStore, name: &str) -> bool {
    store.get(&crate::rdpcred::key(name)).unwrap().is_some()
}

fn plan() -> DeleteMany {
    DeleteMany {
        ssh: vec!["web1".into()],
        overrides: Vec::new(),
        team_ssh: Vec::new(),
        team_rdp: Vec::new(),
        rdp: vec!["pc1".into()],
        skipped: vec!["Ubuntu".into()],
        team_file: Vec::new(),
    }
}

#[test]
fn passwords_go_only_after_the_file_was_written() {
    let (dir, paths) = setup("ok", FILE);
    let store = MemoryStore::new();
    remember(&store, "pc1");
    remember(&store, "pc2");
    let done = run_delete(&paths, &plan(), Some(&store)).unwrap();
    assert!(done.outcome.written);
    assert!(done.password_left.is_empty());
    assert!(!has(&store, "pc1"));
    // Not chosen: untouched.
    assert!(has(&store, "pc2"));
    let text = std::fs::read_to_string(paths.connections_file()).unwrap();
    assert!(!text.contains("web1") && !text.contains("\"pc1\""));
    assert!(text.contains("pc2"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failed_write_keeps_every_password_and_the_file() {
    let broken = "[[rdp]]\nname = \n";
    let (dir, paths) = setup("broken", broken);
    let store = MemoryStore::new();
    remember(&store, "pc1");
    assert!(run_delete(&paths, &plan(), Some(&store)).is_err());
    assert!(has(&store, "pc1"));
    assert_eq!(
        std::fs::read_to_string(paths.connections_file()).unwrap(),
        broken
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_entry_that_was_not_in_the_file_keeps_its_password() {
    let (dir, paths) = setup("missing", "[[ssh]]\nname = \"web1\"\n");
    let store = MemoryStore::new();
    remember(&store, "pc1");
    let done = run_delete(&paths, &plan(), Some(&store)).unwrap();
    assert_eq!(done.outcome.missing, vec!["pc1".to_string()]);
    assert!(has(&store, "pc1"));
    let _ = std::fs::remove_dir_all(dir);
}

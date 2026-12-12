//! 丢弃改动只撤销 Agent 自己的一串连续写入。

use super::*;
use std::fs;

fn change(path: &Path, kind: &str, original: Option<&str>, diff: &str) -> FileChange {
    FileChange {
        path: path.display().to_string(),
        kind: kind.into(),
        original: original.map(str::to_owned),
        written: diff
            .strip_prefix('+')
            .filter(|_| kind == "add")
            .map(str::to_owned),
        diff: diff.into(),
    }
}

#[test]
fn the_first_original_and_latest_snapshot_are_kept_across_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("edits.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "two").unwrap();
    app.agent_files_changed(&[change(&path, "update", None, "@@ -1 +1 @@\n-one\n+two")]);
    fs::write(&path, "three").unwrap();
    app.agent_files_changed(&[change(&path, "update", None, "@@ -1 +1 @@\n-two\n+three")]);
    assert_eq!(app.agent.chat.changes.len(), 1);
    let change = &app.agent.chat.changes[0];
    assert_eq!(change.original.as_deref(), Some("one"));
    assert_eq!((change.added, change.deleted), (2, 2));
    assert!(!change.created);
    assert!(app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "one");
}

#[test]
fn a_stale_patch_cannot_overwrite_a_save_even_with_an_explicit_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "agent\nmy changes\n").unwrap();
    app.agent_files_changed(&[change(
        &path,
        "update",
        Some("before\nsecond\n"),
        "@@ -1 +1 @@\n-before\n+agent",
    )]);
    assert!(!app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "agent\nmy changes\n");
}

#[test]
fn an_add_already_replaced_before_the_notification_is_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replaced.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "saved by a person").unwrap();
    app.agent_files_changed(&[change(&path, "add", Some(""), "+agent")]);
    assert!(!app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "saved by a person");
}

#[test]
fn discard_restores_an_empty_file_and_only_removes_a_real_addition() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty.txt");
    let new = dir.path().join("new.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "filled").unwrap();
    fs::write(&new, "created").unwrap();
    app.agent_files_changed(&[
        change(&path, "update", Some(""), "+filled"),
        change(&new, "add", Some(""), "+created"),
    ]);
    app.discard_agent_changes();
    assert_eq!(fs::read_to_string(&path).unwrap(), "filled");
    app.discard_agent_changes();
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    assert!(!new.exists());
    assert!(app.agent.chat.changes.is_empty());
}

#[test]
fn discard_all_keeps_later_saves_and_continues_with_safe_files() {
    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("saved.txt");
    let new = dir.path().join("new.txt");
    let safe = dir.path().join("safe.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    for path in [&saved, &new, &safe] {
        fs::write(path, "agent").unwrap();
    }
    app.agent_files_changed(&[
        change(&saved, "update", Some("before"), ""),
        change(&new, "add", Some(""), ""),
        change(&safe, "update", Some("original"), ""),
    ]);
    fs::write(&saved, "human").unwrap();
    fs::write(&new, "human").unwrap();
    app.discard_agent_changes();
    app.discard_agent_changes();
    assert_eq!(fs::read_to_string(&saved).unwrap(), "human");
    assert_eq!(fs::read_to_string(&new).unwrap(), "human");
    assert_eq!(fs::read_to_string(&safe).unwrap(), "original");
    assert_eq!(app.agent.chat.changes.len(), 2);
    assert!(app.status_text().is_some_and(|s| s.contains("new.txt")));
}

#[test]
fn discard_checks_unsaved_changes_even_in_an_inactive_tab() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dirty.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "agent").unwrap();
    app.agent_files_changed(&[change(&path, "update", Some("before"), "")]);
    let index = app.editor.open(&path);
    app.run(winc_editor::Command::Insert("mine ".into()));
    app.editor.new_untitled();
    assert!(!app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "agent");
    assert!(app.editor.documents[index].is_dirty());
    assert_eq!(app.agent.chat.changes.len(), 1);
    assert!(app.status_text().is_some_and(|s| s.contains("dirty.txt")));
}

#[test]
fn a_save_between_agent_edits_cannot_be_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "one").unwrap();
    app.agent_files_changed(&[change(&path, "update", Some("before"), "")]);
    fs::write(&path, "two").unwrap();
    app.agent_files_changed(&[change(&path, "update", Some("human"), "")]);
    fs::write(&path, "three").unwrap();
    app.agent_files_changed(&[change(&path, "update", Some("two"), "")]);
    assert!(!app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "three");
}

#[test]
fn a_recreated_file_is_not_overwritten_on_discard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deleted.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    app.agent_files_changed(&[change(&path, "delete", Some("before"), "")]);
    fs::write(&path, "").unwrap();
    assert!(!app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    fs::remove_file(&path).unwrap();
    assert!(app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "before");
}

#[test]
fn codex_deletion_can_be_reversed_only_with_a_matching_diff() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deleted.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    app.agent_files_changed(&[change(&path, "delete", None, "@@ -1 +0,0 @@\n-before")]);
    assert!(app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
    fs::remove_file(&path).unwrap();
    app.agent_files_changed(&[change(&path, "delete", None, "not a patch")]);
    assert!(!app.discard_agent_change(0));
    assert!(!path.exists());
}

#[test]
fn a_user_deletion_is_not_undone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    fs::write(&path, "one").unwrap();
    app.agent_files_changed(&[change(&path, "update", None, "@@ -1 +1 @@\n-before\n+one")]);
    fs::remove_file(&path).unwrap();
    assert!(!app.discard_agent_change(0));
    assert!(!path.exists());
}

#[test]
fn discard_needs_a_reliable_original_and_post_edit_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unknown.txt");
    let mut app = App::for_test(Default::default(), Default::default());
    app.agent_files_changed(&[change(&path, "update", Some("before"), "")]);
    assert!(!app.discard_agent_change(0));
    assert!(!path.exists());
    app.keep_agent_changes();
    fs::write(&path, "one").unwrap();
    app.agent_files_changed(&[change(&path, "update", None, "invalid")]);
    fs::write(&path, "two").unwrap();
    app.agent_files_changed(&[change(&path, "update", Some("one"), "")]);
    assert!(!app.discard_agent_change(0));
    assert_eq!(fs::read_to_string(&path).unwrap(), "two");
}

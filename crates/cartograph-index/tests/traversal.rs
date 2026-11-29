//! IDX-24: the working-tree reader is the one place the indexer reads checked-out files. A path
//! can't make it read outside the repository: not with `..`, not through a symlink to the outside
//! (or to anywhere), not by naming a special file.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use cartograph_index::worktree::{MAX_FILE_BYTES, Read, is_plain_relative, read_confined};
use proptest::prelude::*;

const SECRET: &str = "OUTSIDE-SECRET";

struct Tree {
    _d: tempfile::TempDir,
    root: PathBuf,
}

/// `<tmp>/repo` (the root) with files and links, and `<tmp>/outside/secret.txt` beside it.
fn tree() -> Tree {
    let d = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(d.path()).unwrap();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join("sub/deep")).unwrap();
    std::fs::create_dir_all(base.join("outside/inner")).unwrap();
    std::fs::write(base.join("outside/secret.txt"), SECRET).unwrap();
    std::fs::write(base.join("outside/inner/x.ts"), SECRET).unwrap();
    std::fs::write(root.join("a.ts"), "export const a = 1;\n").unwrap();
    std::fs::write(root.join("sub/b.ts"), "export const b = 1;\n").unwrap();
    std::fs::write(root.join("sub/deep/c.ts"), "export const c = 1;\n").unwrap();
    // To a file outside, to a folder outside, to the folder above the root, to a file inside, to a
    // folder inside, to itself, and one that dangles.
    symlink(base.join("outside/secret.txt"), root.join("link_file")).unwrap();
    symlink(base.join("outside"), root.join("link_dir")).unwrap();
    symlink("..", root.join("sub/link_up")).unwrap();
    symlink("../../outside/secret.txt", root.join("sub/link_rel")).unwrap();
    symlink("a.ts", root.join("link_inside")).unwrap();
    symlink("sub", root.join("link_sub")).unwrap();
    symlink("loop", root.join("loop")).unwrap();
    symlink("nowhere", root.join("dangling")).unwrap();
    Tree { _d: d, root }
}

fn read(t: &Tree, rel: &str) -> Read {
    read_confined(&t.root, rel).unwrap()
}

#[test]
fn a_plain_file_is_read() {
    let t = tree();
    assert_eq!(
        read(&t, "sub/deep/c.ts"),
        Read::Bytes(b"export const c = 1;\n".to_vec())
    );
    assert_eq!(read(&t, "absent.ts"), Read::Missing);
    assert_eq!(read(&t, "a.ts/under"), Read::Missing);
}

#[test]
fn dot_dot_and_other_odd_paths_are_refused() {
    let t = tree();
    for rel in [
        "../outside/secret.txt",
        "sub/../../outside/secret.txt",
        "sub/..",
        "..",
        ".",
        "./a.ts",
        "sub/./b.ts",
        "sub//b.ts",
        "/a.ts",
        "/etc/passwd",
        &format!("{}/outside/secret.txt", t.root.parent().unwrap().display()),
        "sub\\b.ts",
        "a.ts\0",
        "",
        "sub/",
    ] {
        assert_eq!(read(&t, rel), Read::Outside, "{rel:?}");
    }
}

#[test]
fn a_symlink_is_never_followed_wherever_it_points() {
    let t = tree();
    for rel in [
        "link_file",
        "link_dir/secret.txt",
        "link_dir/inner/x.ts",
        "sub/link_up/outside/secret.txt",
        "sub/link_rel",
        // Inside the root, still not followed.
        "link_inside",
        "link_sub/b.ts",
        "loop",
        "loop/loop/a.ts",
        "dangling",
    ] {
        assert_eq!(read(&t, rel), Read::NotRegular, "{rel:?}");
    }
}

#[test]
fn folders_and_special_files_are_not_read_and_do_not_block() {
    let t = tree();
    assert_eq!(read(&t, "sub"), Read::NotRegular);
    let fifo = t.root.join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    // Opening a pipe with no writer would wait forever.
    assert_eq!(read(&t, "pipe"), Read::NotRegular);
}

#[test]
fn the_size_cap_is_a_megabyte() {
    let t = tree();
    std::fs::write(t.root.join("exact.ts"), vec![b'x'; MAX_FILE_BYTES as usize]).unwrap();
    std::fs::write(
        t.root.join("over.ts"),
        vec![b'x'; MAX_FILE_BYTES as usize + 1],
    )
    .unwrap();
    assert!(matches!(read(&t, "exact.ts"), Read::Bytes(b) if b.len() as u64 == MAX_FILE_BYTES));
    assert_eq!(read(&t, "over.ts"), Read::TooLarge);
}

#[test]
fn a_root_reached_through_a_symlink_still_confines_to_its_canonical_path() {
    let t = tree();
    let alias = t.root.parent().unwrap().join("alias");
    symlink(&t.root, &alias).unwrap();
    // The caller canonicalizes the root first; a symlinked root is its target.
    let canon = std::fs::canonicalize(&alias).unwrap();
    assert_eq!(canon, t.root);
    assert!(matches!(read_confined(&canon, "a.ts"), Ok(Read::Bytes(_))));
}

fn segment() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "a.ts",
        "sub",
        "deep",
        "b.ts",
        "c.ts",
        "..",
        ".",
        "",
        "link_file",
        "link_dir",
        "link_up",
        "link_rel",
        "link_inside",
        "link_sub",
        "loop",
        "dangling",
        "outside",
        "inner",
        "x.ts",
        "secret.txt",
        "repo",
        "\0",
        "%2e%2e",
        "..\\outside",
    ])
    .prop_map(str::to_owned)
}

proptest! {
    /// Whatever the path, what comes back is never the outside, and a path that reads is a plain
    /// relative one that no symlink is on.
    #[test]
    fn no_path_reads_outside_the_root(
        segs in prop::collection::vec(segment(), 0..8),
        lead in prop::sample::select(vec!["", "/", "./"]),
    ) {
        let t = tree();
        let rel = format!("{lead}{}", segs.join("/"));
        if let Read::Bytes(b) = read_confined(&t.root, &rel).unwrap() {
            prop_assert!(!b.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()), "{rel:?}");
            prop_assert!(is_plain_relative(&t.root, &rel), "{rel:?}");
            let real = std::fs::canonicalize(t.root.join(&rel)).unwrap();
            prop_assert!(real.starts_with(&t.root), "{rel:?} -> {real:?}");
            prop_assert!(!segs.iter().any(|s| s == ".." || s.starts_with("link") || s == "loop"));
        }
    }

    /// Arbitrary bytes as a path never panic and never leave the root.
    #[test]
    fn arbitrary_paths_do_not_escape(rel in ".{0,60}") {
        let t = tree();
        if let Ok(Read::Bytes(b)) = read_confined(&t.root, &rel) {
            prop_assert!(!b.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
            prop_assert!(Path::new(&rel).is_relative());
        }
    }
}

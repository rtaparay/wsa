// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The source patches: `patches/<aosp project path>/*.patch`, applied in name order.

use super::files::{self, Temporary};
use super::process;
use crate::error::{At, Result};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The patches of one AOSP project, in the order they are applied.
#[derive(Debug, PartialEq, Eq)]
struct Stack {
    project: PathBuf,
    patches: Vec<PathBuf>,
}

/// Brings every project of `aosp` to its whole stack of `patches`; `log` gets a line for each one applied.
pub fn apply(patches: &Path, aosp: &Path, log: &dyn Fn(&str)) -> Result<()> {
    for stack in stacks(patches)? {
        let project = aosp.join(&stack.project);
        // Patches added since the last build go on top of the ones the tree has: the longest applied
        // beginning of the stack stays, the rest is applied.
        let mut applied = stack.patches.len();
        while applied > 0 && !stack_applied(&project, &stack.patches[..applied])? {
            applied -= 1;
        }
        for patch in &stack.patches[applied..] {
            process::run(git().arg("-C").arg(&project).arg("apply").arg(patch))?;
            let name = patch.strip_prefix(patches).unwrap_or(patch);
            log(&format!("applied {}", name.display()));
        }
    }
    Ok(())
}

/// The stacks below a folder; none if it does not exist.
fn stacks(patches: &Path) -> Result<Vec<Stack>> {
    fn find(folder: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(folder).at(folder)? {
            let entry = entry.at(folder)?;
            if entry.file_type().at(folder)?.is_dir() {
                find(&entry.path(), found)?;
            } else if entry.path().extension() == Some(OsStr::new("patch")) {
                found.push(entry.path());
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    if patches.is_dir() {
        find(patches, &mut found)?;
    }
    found.sort();
    let mut stacks: Vec<Stack> = Vec::new();
    for patch in found {
        let Some(project) = patch.parent().and_then(|p| p.strip_prefix(patches).ok()) else {
            continue;
        };
        match stacks.iter_mut().find(|s| s.project == project) {
            Some(stack) => stack.patches.push(patch),
            None => stacks.push(Stack {
                project: project.to_owned(),
                patches: vec![patch],
            }),
        }
    }
    Ok(stacks)
}

/// Whether a project has these patches already: all of them, undone newest first on copies of the files
/// they touch (the tree stays as it is). One by one is not enough: once a later patch changes the lines
/// an earlier one changed, the earlier one no longer reverses on its own.
fn stack_applied(project: &Path, patches: &[PathBuf]) -> Result<bool> {
    let mut touched = BTreeSet::new();
    for patch in patches {
        touched.extend(files_of(&fs::read(patch).at(patch)?));
    }
    let copies = Temporary::new()?;
    for file in touched {
        let (from, to) = (project.join(&file), copies.join(&file));
        if !from.is_file() {
            return Ok(false);
        }
        files::make_parent(&to)?;
        files::copy(&from, &to)?;
    }
    for patch in patches.iter().rev() {
        let mut undo = git();
        undo.args(["apply", "--reverse"]).arg(patch).current_dir(&*copies);
        // In a repository `git apply` passes over the files outside the current folder, and succeeds:
        // a temporary folder inside one would make every patch look applied.
        if let Some(above) = copies.parent() {
            undo.env("GIT_CEILING_DIRECTORIES", above);
        }
        if !process::succeeds(&mut undo)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The files a patch leaves in the tree: its `+++ b/` lines. A `diff -u` name may end in a tab and a date.
fn files_of(patch: &[u8]) -> Vec<String> {
    patch
        .split(|b| *b == b'\n')
        .filter_map(|line| line.strip_prefix(b"+++ b/"))
        .filter_map(|name| name.split(|b| *b == b'\t').next())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

fn git() -> Command {
    process::command("git")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_a_patch() {
        let patch = b"--- a/x\n+++ b/dir/x\tFri Dec 11\n+++ /dev/null\n ++++ b/no\n+++ b/y\n";
        assert_eq!(files_of(patch), ["dir/x", "y"]);
    }

    #[test]
    fn stacks_are_in_name_order() {
        let root = Temporary::new().unwrap();
        for name in [
            "b/p/0002-b.patch",
            "b/p/0001-z.patch",
            "b/0001.patch",
            "a/q/0001.patch",
            "a/q/README",
        ] {
            files::make_parent(&root.join(name)).unwrap();
            fs::write(root.join(name), "").unwrap();
        }
        let found: Vec<_> = stacks(&root)
            .unwrap()
            .into_iter()
            .map(|s| (s.project, s.patches.len()))
            .collect();
        let expected = [("a/q", 1), ("b", 1), ("b/p", 2)].map(|(p, n)| (PathBuf::from(p), n));
        assert_eq!(found, expected);
        let last = stacks(&root).unwrap().pop().unwrap();
        assert!(last.patches[0].ends_with("0001-z.patch"));
        assert_eq!(stacks(&root.join("none")).unwrap(), []);
    }

    fn change(project: &Path, name: &str, to: &str) {
        fs::write(project.join(name), to).unwrap();
    }

    /// Two patches on the same line and a third one with a new file, in a tree that has 0 to 3 of them.
    #[test]
    fn a_stack_is_completed() {
        let root = Temporary::new().unwrap();
        let (patches, aosp) = (root.join("patches"), root.join("aosp"));
        let project = aosp.join("p");
        files::make_dir(&patches.join("p")).unwrap();
        files::make_dir(&project).unwrap();
        let hunk = |from: &str, to: &str| format!("--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n-{from}\n+{to}\n c\n");
        let new = "diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1 @@\n+new\n";
        for (name, text) in [("1", hunk("b", "B")), ("2", hunk("B", "BB")), ("3", new.to_owned())] {
            fs::write(patches.join(format!("p/{name}.patch")), text).unwrap();
        }
        for (line, has_new, expected) in [("b", false, 3), ("B", false, 2), ("BB", false, 1), ("BB", true, 0)] {
            change(&project, "f", &format!("a\n{line}\nc\n"));
            files::remove(&project.join("n")).unwrap();
            if has_new {
                change(&project, "n", "new\n");
            }
            let applied = std::cell::Cell::new(0);
            apply(&patches, &aosp, &|_| applied.set(applied.get() + 1)).unwrap();
            assert_eq!(applied.get(), expected, "{line} {has_new}");
            // Git for Windows may write CRLF (core.autocrlf).
            let text = |name: &str| fs::read_to_string(project.join(name)).unwrap().replace('\r', "");
            assert_eq!((text("f").as_str(), text("n").as_str()), ("a\nBB\nc\n", "new\n"));
        }
        // A tree the patches were not made for stops the build.
        change(&project, "f", "other\n");
        assert!(apply(&patches, &aosp, &|_| ()).is_err());
    }
}

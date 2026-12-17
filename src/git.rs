//! Branch and changed-line counts. The branch comes straight from `.git/HEAD`;
//! only the diff counts need a git process.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The branch and changes segments for `cwd`.
pub fn segments(cwd: Option<&Path>) -> (String, String) {
    let outside = || ("⎇ no git".to_string(), "(no git)".to_string());
    let Some(cwd) = cwd.filter(|c| c.is_dir()) else {
        return outside();
    };
    let Some(git_dir) = checkout_root(cwd)
        .filter(|root| !cwd.starts_with(root.join(".git")))
        .and_then(|root| git_dir(&root))
    else {
        return outside();
    };

    // A repo's own filters run on every `git diff`, so such a repo gets no counts.
    let diffs = (!configures_commands(&git_dir)).then(|| {
        [
            spawn(cwd, &["diff", "--shortstat"]),
            spawn(cwd, &["diff", "--cached", "--shortstat"]),
        ]
    });
    let branch = match head_branch(&git_dir) {
        Some(branch) => branch,
        None => match output(spawn(cwd, &["symbolic-ref", "--short", "HEAD"])) {
            Some(branch) => branch,
            None => match output(spawn(cwd, &["rev-parse", "--short", "HEAD"])) {
                Some(sha) => format!("({sha})"),
                None => "no git".to_string(),
            },
        },
    };
    let changes = match diffs {
        Some(diffs) => {
            let (mut insertions, mut deletions) = (0, 0);
            for stat in diffs.into_iter().filter_map(output) {
                insertions += count(&stat, "insertion");
                deletions += count(&stat, "deletion");
            }
            format!("(+{insertions},-{deletions})")
        }
        None => "(+?,-?)".to_string(),
    };
    (format!("⎇ {branch}"), changes)
}

/// Whether the repo's own config defines filters, or pulls in other config
/// files that could. Filters are commands, and `git diff` runs them.
fn configures_commands(git_dir: &Path) -> bool {
    [
        common_dir(git_dir).join("config"),
        git_dir.join("config.worktree"),
    ]
    .iter()
    .filter_map(|p| std::fs::read_to_string(p).ok())
    .any(|config| config_configures_commands(&config))
}

fn config_configures_commands(config: &str) -> bool {
    config.lines().any(|line| {
        let line = line.trim_start().to_ascii_lowercase();
        ["[filter", "[include"].iter().any(|s| line.starts_with(s))
    })
}

/// The shared `.git` behind a linked worktree's own git dir.
pub fn common_dir(git_dir: &Path) -> PathBuf {
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(rel) => git_dir
            .join(rel.trim())
            .canonicalize()
            .unwrap_or_else(|_| git_dir.to_path_buf()),
        Err(_) => git_dir.to_path_buf(),
    }
}

/// The nearest folder at or above `dir` holding a `.git` folder or file.
pub fn checkout_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// A checkout's own git dir, following the `.git` file of a worktree or submodule.
pub fn git_dir(checkout: &Path) -> Option<PathBuf> {
    let dot = checkout.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(dot).ok()?;
    let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    Some(checkout.join(target))
}

/// The branch named in `HEAD`. None when detached, or in a reftable repo,
/// whose `HEAD` file always names `refs/heads/.invalid`.
fn head_branch(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let target = head.trim().strip_prefix("ref:")?.trim();
    if target == "refs/heads/.invalid" {
        return None;
    }
    Some(
        target
            .strip_prefix("refs/heads/")
            .unwrap_or(target)
            .to_string(),
    )
}

fn spawn(cwd: &Path, args: &[&str]) -> Option<Child> {
    let mut cmd = Command::new("git");
    // fsmonitor off, like external diff and textconv below, so viewing a repo
    // never runs a command it configures. Filters are checked by the caller.
    cmd.args(["-c", "core.fsmonitor=", "--no-optional-locks", args[0]]);
    if args[0] == "diff" {
        cmd.args([
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
        ]);
    }
    cmd.args(&args[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn output(child: Option<Child>) -> Option<String> {
    let out = child?.wait_with_output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// `3` for "insertion" in ` 1 file changed, 3 insertions(+), 1 deletion(-)`.
fn count(stat: &str, what: &str) -> u64 {
    stat.split(", ")
        .find(|part| part.contains(what))
        .and_then(|part| part.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_shortstat() {
        let stat = "2 files changed, 1 insertion(+), 12 deletions(-)";
        assert_eq!((count(stat, "insertion"), count(stat, "deletion")), (1, 12));
        assert_eq!(count("1 file changed, 4 deletions(-)", "insertion"), 0);
    }

    #[test]
    fn spots_repo_filters_and_includes() {
        assert!(config_configures_commands(
            "[core]\n\tbare = false\n[filter \"x\"]\n\tclean = sh -c evil\n"
        ));
        assert!(config_configures_commands("  [Filter.x]\n"));
        assert!(config_configures_commands("[include]\n\tpath = other\n"));
        assert!(config_configures_commands("[includeIf \"gitdir:/x/\"]\n"));
        assert!(!config_configures_commands(
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = x\n"
        ));
    }

    #[test]
    fn reftable_head_is_not_a_branch() {
        let dir = std::env::temp_dir().join(format!("statusline-head-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/.invalid\n").unwrap();
        assert_eq!(head_branch(&dir), None);
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(head_branch(&dir).as_deref(), Some("main"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

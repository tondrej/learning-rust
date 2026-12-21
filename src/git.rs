//! Commit the session changes in the learning folder with `git`.
//!
//! `log_learning` calls [`commit_session`] after it writes the session file.
//! Only `state.json` and `sessions/` are staged and committed, so other work
//! in the repository (staged or not) stays out of the commit. Nothing is
//! pushed.

use std::io;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// The paths, relative to the learning folder, that a session commit holds.
pub const SESSION_PATHS: [&str; 2] = ["state.json", "sessions"];

/// What [`commit_session`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// A new commit, with its short hash.
    Committed { commit: String },
    /// `state.json` and `sessions/` have no changes.
    NothingToCommit,
    /// The learning folder is not in a git work tree.
    NotARepository,
}

/// Why [`commit_session`] failed.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot run git: {0}")]
    Spawn(#[from] io::Error),

    #[error("`git {command}` failed ({status}): {stderr}")]
    Failed {
        command: String,
        status: String,
        stderr: String,
    },
}

/// Stage and commit [`SESSION_PATHS`] in `dir`.
///
/// The commit message is `subject`, then an empty line, then `body` (if not
/// empty).
pub fn commit_session(dir: &Path, subject: &str, body: &str) -> Result<CommitOutcome, GitError> {
    // `rev-parse` exits with an error outside a work tree. That is not a
    // failure: the user simply does not keep the folder in git.
    if !run(dir, &["rev-parse", "--is-inside-work-tree"])?
        .status
        .success()
    {
        return Ok(CommitOutcome::NotARepository);
    }

    // `-A` also stages deleted session files.
    let mut add = vec!["add", "-A", "--"];
    add.extend(SESSION_PATHS);
    check(dir, &add)?;

    // Exit code 0: no staged changes in these paths. 1: changes.
    let mut diff = vec!["diff", "--cached", "--quiet", "--"];
    diff.extend(SESSION_PATHS);
    let output = run(dir, &diff)?;
    match output.status.code() {
        Some(0) => return Ok(CommitOutcome::NothingToCommit),
        Some(1) => {}
        _ => return Err(failed(&diff, &output)),
    }

    // The pathspec limits the commit to these paths, even when the user has
    // other changes staged.
    let mut commit = vec!["commit", "--quiet", "-m", subject];
    if !body.trim().is_empty() {
        commit.extend(["-m", body]);
    }
    commit.push("--");
    commit.extend(SESSION_PATHS);
    check(dir, &commit)?;

    let output = check(dir, &["rev-parse", "--short", "HEAD"])?;
    let hash = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(CommitOutcome::Committed { commit: hash })
}

/// Run `git -C dir args...` and return its output, whatever the exit code.
fn run(dir: &Path, args: &[&str]) -> Result<Output, GitError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        // The server has no terminal: never wait for a password or an editor.
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    Ok(output)
}

/// Like [`run`], but a non-zero exit code is an error.
fn check(dir: &Path, args: &[&str]) -> Result<Output, GitError> {
    let output = run(dir, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(failed(args, &output))
    }
}

fn failed(args: &[&str], output: &Output) -> GitError {
    GitError::Failed {
        command: args.join(" "),
        status: output.status.to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// `git init` in `dir`, with a local user so that commits work anywhere.
    pub(crate) fn init_repo(dir: &Path) {
        for args in [
            &["init", "--quiet"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.com"],
            &["config", "commit.gpgsign", "false"],
        ] {
            check(dir, args).unwrap();
        }
    }

    pub(crate) fn git_stdout(dir: &Path, args: &[&str]) -> String {
        String::from_utf8(check(dir, args).unwrap().stdout).unwrap()
    }

    fn write_session(dir: &Path, name: &str) {
        fs::write(dir.join("state.json"), format!("{{\"last\": \"{name}\"}}")).unwrap();
        fs::create_dir_all(dir.join("sessions/x")).unwrap();
        fs::write(dir.join("sessions/x").join(name), "# notes").unwrap();
    }

    #[test]
    fn outside_a_repository_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        write_session(dir.path(), "a.md");
        let outcome = commit_session(dir.path(), "subject", "").unwrap();
        assert_eq!(outcome, CommitOutcome::NotARepository);
    }

    #[test]
    fn commits_only_the_session_paths() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path());
        write_session(dir.path(), "a.md");
        // Other work, staged and not staged, must stay out of the commit.
        fs::write(dir.path().join("staged.txt"), "x").unwrap();
        check(dir.path(), &["add", "staged.txt"]).unwrap();
        fs::write(dir.path().join("untracked.txt"), "y").unwrap();

        let outcome = commit_session(dir.path(), "Session 1", "What I learned").unwrap();
        let CommitOutcome::Committed { commit } = outcome else {
            panic!("expected a commit, got {outcome:?}");
        };
        assert!(!commit.is_empty());

        let files = git_stdout(dir.path(), &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(
            files.lines().collect::<Vec<_>>(),
            ["sessions/x/a.md", "state.json"]
        );
        let message = git_stdout(dir.path(), &["log", "-1", "--format=%B"]);
        assert_eq!(message.trim(), "Session 1\n\nWhat I learned");
        // The other staged file is still staged, not committed.
        let staged = git_stdout(dir.path(), &["diff", "--cached", "--name-only"]);
        assert_eq!(staged.trim(), "staged.txt");
    }

    #[test]
    fn no_changes_means_no_commit() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path());
        write_session(dir.path(), "a.md");
        commit_session(dir.path(), "first", "").unwrap();
        let outcome = commit_session(dir.path(), "second", "").unwrap();
        assert_eq!(outcome, CommitOutcome::NothingToCommit);
        let count = git_stdout(dir.path(), &["rev-list", "--count", "HEAD"]);
        assert_eq!(count.trim(), "1");
    }

    #[test]
    fn failure_reports_the_command() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path());
        write_session(dir.path(), "a.md");
        // An ignored path makes `git add` fail.
        fs::write(dir.path().join(".gitignore"), "sessions/\n").unwrap();
        let err = commit_session(dir.path(), "subject", "").unwrap_err();
        assert!(
            matches!(&err, GitError::Failed { command, .. } if command.starts_with("add")),
            "unexpected error: {err}"
        );
    }
}

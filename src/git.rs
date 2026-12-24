use std::path::{Path, PathBuf};

fn git_dir(folder: &Path) -> Option<PathBuf> {
    folder.ancestors().find_map(|dir| {
        let git = dir.join(".git");
        if git.is_dir() {
            return Some(git);
        }
        // Worktrees and submodules have a file with the path instead.
        let text = std::fs::read_to_string(&git).ok()?;
        Some(dir.join(text.strip_prefix("gitdir:")?.trim()))
    })
}

pub fn is_repo(folder: &Path) -> bool {
    git_dir(folder).is_some()
}

/// A short commit hash if no branch is checked out.
pub fn branch(folder: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir(folder)?.join("HEAD")).ok()?;
    let head = head.trim();
    let name = match head.strip_prefix("ref: ") {
        // Repositories using reftable have this placeholder in HEAD.
        Some("refs/heads/.invalid") => return None,
        Some(name) => name.strip_prefix("refs/heads/").unwrap_or(name),
        None => head.get(..7)?,
    };
    Some(crate::paths::plain(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_branch_from_inside_a_repository_and_a_work_tree() {
        let dir = std::env::temp_dir().join(format!("couplet-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["repo/.git/worktrees/w", "repo/src/deep", "w", "none"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        write("repo/.git/HEAD", "ref: refs/heads/fix/login\n");
        write("repo/.git/worktrees/w/HEAD", "0123456789abcdef\n");
        write("w/.git", "gitdir: ../repo/.git/worktrees/w\n");
        assert_eq!(
            branch(&dir.join("repo/src/deep")).as_deref(),
            Some("fix/login")
        );
        assert_eq!(branch(&dir.join("w")).as_deref(), Some("0123456"));
        assert!(is_repo(&dir.join("w")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

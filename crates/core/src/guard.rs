//! The path guard. Every remote path the core uses goes through `guard`.

use crate::config::Root;
use crate::error::GuardError;

/// Normalize a remote POSIX path: must be absolute; collapses "//" and "."; resolves "..".
/// Returns Err if ".." would climb above "/".
pub fn normalize(path: &str) -> Result<String, GuardError> {
    if !path.starts_with('/') {
        return Err(GuardError::NotAbsolute(path.into()));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(GuardError::AboveRoot(path.into()));
                }
            }
            p => parts.push(p),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn inside(root: &Root, p: &str) -> bool {
    let r = root.path.trim_end_matches('/');
    if r.is_empty() {
        return true; // a root of "/"
    }
    p == r || p.strip_prefix(r).is_some_and(|rest| rest.starts_with('/'))
}

/// The normalized path, if it lies inside one of the site's roots (or the site has no roots).
pub fn guard(roots: &[Root], requested: &str) -> Result<String, GuardError> {
    let p = normalize(requested)?;
    if roots.is_empty() || roots.iter().any(|r| inside(r, &p)) {
        Ok(p)
    } else {
        Err(GuardError::OutsideRoots(p))
    }
}

/// The root a path belongs to (the longest match, for nested roots).
pub fn root_of<'a>(roots: &'a [Root], path: &str) -> Option<&'a Root> {
    let p = normalize(path).ok()?;
    roots.iter().filter(|r| inside(r, &p)).max_by_key(|r| r.path.len())
}

/// Parent of `path`, stopping at its root: Some(parent) or None when `path` is a root.
/// With no roots, stops at "/".
pub fn parent_within(roots: &[Root], path: &str) -> Option<String> {
    let p = guard(roots, path).ok()?;
    if roots.is_empty() {
        if p == "/" {
            return None;
        }
    } else if roots
        .iter()
        .any(|r| r.path.trim_end_matches('/') == p || (r.path == "/" && p == "/"))
    {
        return None;
    }
    let cut = p.rfind('/')?;
    let parent = if cut == 0 {
        "/".to_string()
    } else {
        p[..cut].to_string()
    };
    guard(roots, &parent).ok()
}

/// Join a directory and an entry name into a normalized remote path.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<Root> {
        vec![
            Root {
                label: "Media 1".into(),
                path: "/mnt/media1".into(),
            },
            Root {
                label: "Media 2".into(),
                path: "/mnt/media2".into(),
            },
        ]
    }

    #[test]
    fn guard_rules() {
        let roots = roots();
        assert_eq!(guard(&roots, "/mnt/media1").unwrap(), "/mnt/media1");
        assert_eq!(
            guard(&roots, "/mnt/media1/Movies/./x.mkv").unwrap(),
            "/mnt/media1/Movies/x.mkv"
        );
        assert_eq!(guard(&roots, "/mnt/media2//Shows/").unwrap(), "/mnt/media2/Shows");
        assert!(guard(&roots, "/mnt/media1/../../etc/passwd").is_err());
        assert!(guard(&roots, "/mnt/media10/x").is_err()); // prefix trap
        assert!(guard(&roots, "/mnt").is_err());
        assert!(guard(&roots, "relative/path").is_err());
        assert!(guard(&[], "/etc").is_ok()); // no roots = unrestricted
        assert_eq!(
            parent_within(&roots, "/mnt/media1/Movies").as_deref(),
            Some("/mnt/media1")
        );
        assert_eq!(parent_within(&roots, "/mnt/media1"), None);
    }

    #[test]
    fn guard_dotdot_inside_root() {
        let roots = roots();
        assert_eq!(guard(&roots, "/mnt/media1/a/../b").unwrap(), "/mnt/media1/b");
        assert!(guard(&roots, "/mnt/media1/..").is_err());
        assert!(guard(&roots, "/..").is_err());
    }

    #[test]
    fn root_of_and_parents() {
        let roots = roots();
        assert_eq!(
            root_of(&roots, "/mnt/media2/Shows/x").map(|r| r.label.as_str()),
            Some("Media 2")
        );
        assert!(root_of(&roots, "/mnt/media10").is_none());
        assert_eq!(parent_within(&[], "/a").as_deref(), Some("/"));
        assert_eq!(parent_within(&[], "/"), None);
        let slash = vec![Root {
            label: "All".into(),
            path: "/".into(),
        }];
        assert!(guard(&slash, "/etc").is_ok());
        assert_eq!(parent_within(&slash, "/"), None);
    }

    #[test]
    fn joins() {
        assert_eq!(join("/a", "b"), "/a/b");
        assert_eq!(join("/", "b"), "/b");
    }
}

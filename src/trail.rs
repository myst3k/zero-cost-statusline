//! Trail's state and learnings count, read from the files Trail keeps. Mirrors
//! `dist/claude/statusline.js` and `dist/notes/home.js` of
//! @trailhq/trail-code, which cost a node start per refresh.

use crate::git::{checkout_root, common_dir, git_dir};
use crate::{read_json, to_fixed};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Most child repos a workspace folder reads notes from.
const MAX_CHILDREN: usize = 64;

pub fn segment(input: &Value) -> Option<String> {
    let dir = PathBuf::from(
        input
            .pointer("/workspace/project_dir")
            .or_else(|| input.get("cwd"))
            .and_then(Value::as_str)?,
    );
    if !dir.join(".trail").exists() {
        return None;
    }

    // A workspace root has no graph of its own, so its child repos are summed.
    let children: Vec<PathBuf> = read_json(&dir.join(".trail/cache/workspace.json"))
        .and_then(|w| {
            Some(
                w.get("children")?
                    .as_array()?
                    .iter()
                    .filter_map(|c| Some(dir.join(c.as_str()?)))
                    .collect(),
            )
        })
        .unwrap_or_default();
    let dirs = if children.is_empty() || Graph::read(&dir).is_some() {
        vec![dir.clone()]
    } else {
        children
    };

    let graphs: Vec<Option<Graph>> = dirs.iter().map(|d| Graph::read(d)).collect();
    let state = if graphs.iter().any(Option::is_none) {
        "not built"
    } else if graphs.iter().flatten().any(|g| g.syncing) {
        "syncing"
    } else if graphs.iter().flatten().any(|g| g.dirty) {
        "stale"
    } else {
        "✓"
    };

    let mut out = format!("trail {state}");
    match dirs.iter().map(|d| learnings(d)).sum::<usize>() {
        0 => {}
        1 => out += " · 1 learning",
        n => out += &format!(" · {n} learnings"),
    }
    let session = input
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let saved = read_json(&map_dir(&dir).join(format!(".cache/session/{session}.json")))
        .and_then(|s| s.get("savedTokens")?.as_f64())
        .unwrap_or(0.0);
    if saved > 0.0 {
        out += &format!(" · {} saved", compact(saved));
    }
    Some(out)
}

fn compact(n: f64) -> String {
    if n >= 1e6 {
        format!("{}M", to_fixed(n / 1e6, 1))
    } else if n >= 1e3 {
        format!("{}k", to_fixed(n / 1e3, 0))
    } else {
        n.to_string()
    }
}

fn map_dir(repo: &Path) -> PathBuf {
    let trail = repo.join(".trail/cache");
    if trail.exists() || repo.join(".trail/learnings").exists() {
        trail
    } else {
        repo.join("graft")
    }
}

struct Graph {
    syncing: bool,
    dirty: bool,
}

impl Graph {
    /// None when no graph was ever built for `repo`.
    fn read(repo: &Path) -> Option<Graph> {
        let map = map_dir(repo);
        if let Some(stats) = read_json(&map.join(".cache/stats.json"))
            && stats
                .get("nodeCount")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                > 0.0
        {
            let flag = |k: &str| stats.get(k).and_then(Value::as_bool).unwrap_or(false);
            return Some(Graph {
                syncing: flag("syncing"),
                dirty: flag("dirty"),
            });
        }
        // The graph can be many MB and says nothing about drift, so its presence is enough.
        map.join(".graph/wiring.json").exists().then_some(Graph {
            syncing: false,
            dirty: false,
        })
    }
}

#[derive(Debug)]
struct Learning {
    name: String,
    id: String,
    replaces: Option<String>,
    date: String,
    active: bool,
    held: bool,
    lesson: bool,
    personal: bool,
    on_branch: bool,
}

/// Live learnings that bear on `dir`: the repo's, this machine's own, and
/// those on teammates' pushed branches.
fn learnings(dir: &Path) -> usize {
    let mut all: Vec<Learning> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |name: &str, text: &str, personal: bool, on_branch: bool| {
        if !seen.contains(name)
            && let Some(l) = Learning::parse(name, text, personal, on_branch)
        {
            seen.insert(name.to_string());
            all.push(l);
        }
    };
    for place in places(dir) {
        if let Some(checkout) = &place.checkout {
            for (name, text) in markdown_files(&checkout.join(".trail/learnings")) {
                add(&name, &text, false, false);
            }
        }
        for (name, text) in markdown_files(&place.notes) {
            add(&name, &text, true, false);
        }
        if let Some(checkout) = &place.checkout {
            let cache = read_json(&map_dir(checkout).join(".cache/trail-branches.json"));
            let branches = cache.as_ref().and_then(|c| c.get("branches")?.as_array());
            for learning in branches
                .into_iter()
                .flatten()
                .filter_map(|b| b.get("learnings")?.as_array())
                .flatten()
            {
                let field = |k: &str| learning.get(k).and_then(Value::as_str);
                if let (Some(name), Some(text)) = (field("name"), field("text")) {
                    add(name, text, false, true);
                }
            }
        }
    }
    all.iter()
        .filter(|x| x.active && !x.lesson && !all.iter().any(|r| r.hides(x, &all)))
        .count()
}

impl Learning {
    /// Reads the flat `key: value` lines Trail writes. None without a title.
    fn parse(name: &str, text: &str, personal: bool, on_branch: bool) -> Option<Learning> {
        let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines();
        if lines.next()?.trim_end() != "---" {
            return None;
        }
        let front: Vec<&str> = lines.take_while(|l| l.trim_end() != "---").collect();
        let field = |key: &str| {
            let value = front
                .iter()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
                .trim();
            let value = value.trim_matches(|c| c == '"' || c == '\'').trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        let lower = |key: &str| field(key).map(|v| v.to_lowercase());
        field("title")?;
        let status = lower("status").unwrap_or_default();
        Some(Learning {
            name: name.to_string(),
            id: lower("id")
                .filter(|id| is_learning_id(id))
                .unwrap_or_else(|| {
                    format!(
                        "l-{}",
                        &sha1_smol::Sha1::from(name).digest().to_string()[..6]
                    )
                }),
            replaces: lower("replaces").filter(|id| is_learning_id(id)),
            date: field("date").unwrap_or_default(),
            active: !["held", "replaced", "retired"].contains(&status.as_str()),
            held: status == "held",
            lesson: lower("kind").as_deref() == Some("lesson"),
            personal,
            on_branch,
        })
    }

    /// Whether this learning replaces `x`: the newest wins, and a pending or
    /// personal one never hides what the repo shares.
    fn hides(&self, x: &Learning, all: &[Learning]) -> bool {
        if self.id == x.id || self.replaces.as_ref() != Some(&x.id) {
            return false;
        }
        if self.on_branch || self.held || (self.personal && !x.personal) {
            return false;
        }
        if self.date != x.date {
            return self.date > x.date;
        }
        // Learnings that replace each other in a loop on one day (a hand
        // edit): the later file name wins, so one of them stays.
        self.name > x.name || !leads_to(x, &self.id, all)
    }
}

/// Whether following `replaces` from `x` reaches `to`. Mirrors `leadsTo` in
/// Trail's dist/notes/learning-fields.js.
fn leads_to(x: &Learning, to: &str, all: &[Learning]) -> bool {
    let mut seen = HashSet::new();
    let mut todo: Vec<&str> = x.replaces.as_deref().into_iter().collect();
    while let Some(id) = todo.pop() {
        if id == to {
            return true;
        }
        if !seen.insert(id) {
            continue;
        }
        todo.extend(
            all.iter()
                .filter(|n| n.id == id)
                .filter_map(|n| n.replaces.as_deref()),
        );
    }
    false
}

fn is_learning_id(id: &str) -> bool {
    id.strip_prefix("l-").is_some_and(|h| {
        (6..=16).contains(&h.len()) && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn markdown_files(dir: &Path) -> Vec<(String, String)> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".md"))
        .collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|n| {
            std::fs::read_to_string(dir.join(&n))
                .ok()
                .map(|text| (n, text))
        })
        .collect()
}

struct Place {
    /// None for a folder outside git.
    checkout: Option<PathBuf>,
    key: String,
    /// Personal notes for this repo, under `~/.trail/repos/<key>/`.
    notes: PathBuf,
}

/// The repo holding `dir`, or for a folder outside git, itself and its child repos.
fn places(dir: &Path) -> Vec<Place> {
    let Some(home) = trail_home() else {
        return Vec::new();
    };
    let aliases = read_json(&home.join("repos/index.json"));
    let here = place(dir, &home, aliases.as_ref());
    let outside_git = here.checkout.is_none();
    let mut places = vec![here];
    if outside_git {
        let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| {
                !p.file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
            })
            .filter(|p| p.join(".git").exists())
            .collect();
        children.sort();
        places.extend(
            children
                .iter()
                .take(MAX_CHILDREN)
                .map(|c| place(c, &home, aliases.as_ref())),
        );
    }
    let mut seen = HashSet::new();
    places.retain(|p| seen.insert(p.key.clone()));
    places
}

fn place(dir: &Path, home: &Path, index: Option<&Value>) -> Place {
    let checkout = checkout_root(dir);
    let common = checkout
        .as_deref()
        .and_then(git_dir)
        .map(|g| common_dir(&g));
    let remote = common
        .as_ref()
        .and_then(|c| std::fs::read_to_string(c.join("config")).ok())
        .and_then(|config| key_from_remote(&remote_url(&config)?));
    let fresh = remote.unwrap_or_else(|| {
        // A linked worktree shares its main checkout's notes.
        let main = common
            .as_deref()
            .filter(|c| c.ends_with(".git"))
            .and_then(Path::parent);
        let path = main.or(checkout.as_deref()).unwrap_or(dir);
        format!("local/{}", key_part(&path.to_string_lossy()))
    });
    let repos = home.join("repos");
    let alias = || Some(index?.get("aliases")?.get(&fresh)?.as_str()?.to_string());
    let key = if repos.join(&fresh).exists() {
        fresh
    } else {
        alias().unwrap_or(fresh)
    };
    Place {
        checkout,
        notes: repos.join(&key).join("notes"),
        key,
    }
}

/// `$TRAIL_HOME`, else `~/.trail`, as Trail's `trailHome` picks it.
fn trail_home() -> Option<PathBuf> {
    match std::env::var_os("TRAIL_HOME").filter(|h| !h.is_empty()) {
        Some(h) => std::path::absolute(h).ok(),
        None => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".trail")),
    }
}

/// origin's url from a git config, else the first remote's.
fn remote_url(config: &str) -> Option<String> {
    let mut section = "";
    let mut first = None;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let Some((key, url)) = line
            .split_once('=')
            .filter(|_| section.starts_with("[remote \""))
        else {
            continue;
        };
        let url = url.trim();
        if !key.trim().eq_ignore_ascii_case("url") || url.is_empty() {
            continue;
        }
        if section == "[remote \"origin\"]" {
            return Some(url.to_string());
        }
        first.get_or_insert_with(|| url.to_string());
    }
    first
}

/// `git@github.com:Acme/Api.git` and `https://github.com/Acme/Api` as
/// `github.com/acme/api`. None for a remote that is a local path.
fn key_from_remote(url: &str) -> Option<String> {
    let (host, path) = match url.split_once("://") {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("file") => return None,
        Some((_, rest)) => rest.split_once('/')?,
        None => url
            .split_once(':')
            .filter(|(host, _)| host.len() > 1 && !host.contains('/'))?,
    };
    let host = host.rsplit('@').next()?;
    let host = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<String> = path
        .split('/')
        .map(key_part)
        .filter(|p| !p.is_empty())
        .collect();
    let host = key_part(host);
    (!host.is_empty() && !parts.is_empty()).then(|| format!("{host}/{}", parts.join("/")))
}

/// Lowercase, with each run of anything outside `[a-z0-9._-]` as one dash.
fn key_part(s: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in s.to_lowercase().chars() {
        let keep = c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-');
        if keep {
            out.push(c);
        } else if !in_run {
            out.push('-');
        }
        in_run = !keep;
    }
    let out = out.trim_matches('-');
    if out.bytes().all(|b| b == b'.') {
        String::new()
    } else {
        out.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learning(name: &str, front: &str) -> Learning {
        Learning::parse(
            name,
            &format!("---\ntitle: T\n{front}\n---\nbody"),
            false,
            false,
        )
        .expect("parses")
    }

    #[test]
    fn keys_remotes() {
        for url in [
            "git@github.com:Acme/Api.git",
            "https://user:tok@github.com/Acme/Api",
            "ssh://git@github.com:22/Acme/Api.git",
        ] {
            assert_eq!(
                key_from_remote(url).as_deref(),
                Some("github.com/acme/api"),
                "{url}"
            );
        }
        assert_eq!(key_from_remote("/srv/git/api"), None);
        assert_eq!(key_part("/Users/me/projects/app"), "users-me-projects-app");
    }

    #[test]
    fn newer_learning_hides_the_one_it_replaces() {
        let old = learning("a.md", "id: l-aaaaaa\ndate: 2026-10-01");
        let new = learning("b.md", "id: l-bbbbbb\ndate: 2026-10-02\nreplaces: l-aaaaaa");
        let all = [old, new];
        assert!(all[1].hides(&all[0], &all));
        assert!(!all[0].hides(&all[1], &all));
    }

    #[test]
    fn a_same_day_replace_loop_keeps_more_than_none() {
        let all = [
            learning("a.md", "id: l-aaaaaa\ndate: 2026-10-01\nreplaces: l-bbbbbb"),
            learning("b.md", "id: l-bbbbbb\ndate: 2026-10-01\nreplaces: l-cccccc"),
            learning("c.md", "id: l-cccccc\ndate: 2026-10-01\nreplaces: l-aaaaaa"),
        ];
        let live: Vec<&str> = all
            .iter()
            .filter(|x| !all.iter().any(|r| r.hides(x, &all)))
            .map(|x| x.name.as_str())
            .collect();
        // Trail's rule: only c.md, the later name, hides what it replaces.
        assert_eq!(live, ["b.md", "c.md"]);
    }

    #[test]
    fn skips_files_without_a_title() {
        assert!(Learning::parse("a.md", "---\ndate: 2026-10-01\n---\n", false, false).is_none());
        assert!(Learning::parse("a.md", "# notes", false, false).is_none());
    }
}

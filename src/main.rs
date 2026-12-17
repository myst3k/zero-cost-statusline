//! Claude Code status line: model, project dir, context bar, git branch and
//! changes, effort, cost, Trail state. Output matches ccstatusline 2.2.34 set
//! up with the layout in README.md (powerline, dracula theme, 256 colors).

mod git;
mod trail;

use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Dracula segment colors as (foreground, background), cycled per segment.
const THEME: [(u8, u8); 5] = [(235, 141), (235, 253), (235, 204), (235, 117), (231, 236)];
const SEPARATOR: char = '\u{E0B0}';
const BAR_WIDTH: usize = 16;
const DEFAULT_CONTEXT_WINDOW: f64 = 200_000.0;
/// Columns Claude Code needs to the right of the line.
const RESERVED_COLUMNS: usize = 5;
const TRANSCRIPT_TAIL: u64 = 1024 * 1024;

fn main() {
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let Ok(input) = serde_json::from_str::<Value>(&raw) else {
        return;
    };

    let cwd = ["/cwd", "/workspace/current_dir", "/workspace/project_dir"]
        .iter()
        .filter_map(|p| input.pointer(p)?.as_str())
        .find(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let (branch, changes) = git::segments(cwd.as_deref());

    let segments = [
        model(&input),
        project_dir(&input),
        context_bar(&input),
        Some(branch),
        Some(changes),
        Some(effort(&input)),
        cost(&input),
        trail::segment(&input),
    ];
    let segments: Vec<String> = segments
        .into_iter()
        .flatten()
        .map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|s| !s.is_empty())
        .collect();

    let columns = std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.trim().parse().ok());
    let line = render(&segments, columns);
    if !line.is_empty() {
        // Claude Code trims and collapses plain spaces, so they go out as NBSP.
        let _ = writeln!(std::io::stdout(), "\x1b[0m{}", line.replace(' ', "\u{a0}"));
    }
}

fn render(segments: &[String], columns: Option<usize>) -> String {
    let mut out = String::new();
    for (i, text) in segments.iter().enumerate() {
        let (fg, bg) = THEME[i % THEME.len()];
        out += &format!("\x1b[38;5;{fg}m\x1b[48;5;{bg}m {text} \x1b[49m\x1b[39m");
        if i + 1 < segments.len() {
            let next = THEME[(i + 1) % THEME.len()].1;
            out += &format!("\x1b[38;5;{bg}m\x1b[48;5;{next}m{SEPARATOR}\x1b[39m\x1b[49m");
        }
    }
    match columns {
        Some(c) if c > 0 => truncate(&out, c.saturating_sub(RESERVED_COLUMNS)),
        _ => out,
    }
}

/// Cuts to `max` visible columns, counting every char as one column.
fn truncate(line: &str, max: usize) -> String {
    let mut visible = 0;
    let mut in_escape = false;
    let mut cut = line.len();
    for (i, c) in line.char_indices() {
        if in_escape {
            in_escape = c != 'm';
        } else if c == '\x1b' {
            in_escape = true;
        } else {
            if visible == max.saturating_sub(3) {
                cut = i;
            }
            visible += 1;
        }
    }
    if visible <= max {
        line.to_string()
    } else if max <= 3 {
        ".".repeat(max)
    } else {
        format!("{}...", &line[..cut])
    }
}

fn model(input: &Value) -> Option<String> {
    let model = input.get("model")?;
    let name = model
        .as_str()
        .or_else(|| model.get("display_name")?.as_str())
        .or_else(|| model.get("id")?.as_str())?;
    // "Opus 5.5 (1M context)" shows as "Opus 5.5".
    Some(match name.find('(') {
        Some(i) if name.ends_with(')') => name[..i].trim_end().to_string(),
        _ => name.to_string(),
    })
}

/// `/Users/me/projects/app` as `~/p/app`.
fn project_dir(input: &Value) -> Option<String> {
    let dir = input.pointer("/workspace/project_dir")?.as_str()?;
    Some(shorten(dir, &std::env::var("HOME").unwrap_or_default()))
}

fn shorten(dir: &str, home: &str) -> String {
    let short = match dir.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => dir.to_string(),
    };
    let (parents, last) = short.rsplit_once('/').unwrap_or(("", &short));
    if !short.contains('/') {
        return short;
    }
    let initials: Vec<String> = parents
        .split('/')
        .map(|p| p.chars().take(1).collect())
        .collect();
    format!("{}/{last}", initials.join("/"))
}

fn context_bar(input: &Value) -> Option<String> {
    let window = input.get("context_window");
    let number = |v: Option<&Value>| v.and_then(Value::as_f64).map(|n| n.max(0.0));
    let size = number(window.and_then(|w| w.get("context_window_size"))).filter(|n| *n > 0.0);

    let usage = window
        .and_then(|w| w.get("current_usage"))
        .filter(|u| !u.is_null());
    let used = match usage {
        Some(u) if u.is_number() => number(Some(u)),
        Some(u) => Some(prompt_tokens(u)),
        None => number(window.and_then(|w| w.get("used_percentage")))
            .zip(size)
            .map(|(p, s)| p / 100.0 * s),
    };
    let used = match used {
        Some(n) => n,
        None => transcript_tokens(Path::new(input.get("transcript_path")?.as_str()?)),
    };

    let total = size.unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let percent = (used / total * 100.0).clamp(0.0, 100.0);
    let filled = (percent / 100.0 * BAR_WIDTH as f64).round() as usize;
    Some(format!(
        "[{}{}] {}/{} ({}%)",
        "█".repeat(filled),
        "░".repeat(BAR_WIDTH - filled),
        tokens(used),
        tokens(total),
        to_fixed(percent, 0),
    ))
}

/// What the model read for a turn: everything but its output.
fn prompt_tokens(usage: &Value) -> f64 {
    [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .filter_map(|k| usage.get(k)?.as_f64())
    .map(|n| n.max(0.0))
    .sum()
}

/// Context size from the transcript, for the gap before the first reply and
/// after a compaction, when Claude Code sends no usage. Only the tail is read:
/// transcripts reach hundreds of MB and this runs every few seconds per window.
fn transcript_tokens(path: &Path) -> f64 {
    let tail = || -> std::io::Result<Vec<u8>> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(TRANSCRIPT_TAIL)))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let Ok(bytes) = tail() else { return 0.0 };
    for line in bytes.split(|b| *b == b'\n').rev() {
        let Ok(entry) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let flag = |k: &str| entry.get(k).and_then(Value::as_bool).unwrap_or(false);
        if flag("isSidechain") || flag("isApiErrorMessage") {
            continue;
        }
        if entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
            return entry
                .pointer("/compactMetadata/postTokens")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
        }
        if let Some(usage) = entry.pointer("/message/usage").filter(|u| u.is_object()) {
            return prompt_tokens(usage);
        }
    }
    0.0
}

fn effort(input: &Value) -> String {
    let from_settings = || {
        let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".claude")))?;
        read_json(&dir.join("settings.json"))?
            .get("effortLevel")?
            .as_str()
            .map(str::to_lowercase)
    };
    let level = match input.pointer("/effort/level") {
        Some(level) => level.as_str().map(str::to_lowercase),
        None => from_settings(),
    };
    match level {
        Some(l) if ["low", "medium", "high", "xhigh", "max"].contains(&l.as_str()) => l,
        Some(l) if !l.is_empty() => format!("{l}?"),
        _ => "default".to_string(),
    }
}

fn cost(input: &Value) -> Option<String> {
    let usd = input.pointer("/cost/total_cost_usd")?.as_f64()?;
    Some(format!("${}", to_fixed(usd, 2)))
}

/// 83346 as "83k", 1000000 as "1M", 1250000 as "1.3M".
fn tokens(n: f64) -> String {
    if n >= 999_500.0 {
        let millions = to_fixed(n / 1e6, 1);
        format!("{}M", millions.strip_suffix(".0").unwrap_or(&millions))
    } else if n >= 1000.0 {
        format!("{}k", to_fixed(n / 1000.0, 0))
    } else {
        n.to_string()
    }
}

/// JavaScript's `toFixed`: exact ties round up, where Rust's formatter rounds
/// them to even.
fn to_fixed(x: f64, digits: usize) -> String {
    let is_tie_candidate = (x * 2f64.powi(digits as i32 + 1)).fract() == 0.0;
    if is_tie_candidate {
        let scale = 10f64.powi(digits as i32);
        return format!("{:.digits$}", (x * scale + 0.5).floor() / scale);
    }
    format!("{x:.digits$}")
}

pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_like_javascript() {
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(12.3456, 2), "12.35");
    }

    #[test]
    fn shortens_project_dir_only_under_home() {
        assert_eq!(shorten("/Users/me/projects/app", "/Users/me"), "~/p/app");
        assert_eq!(shorten("/Users/me", "/Users/me"), "~");
        assert_eq!(shorten("/Users/mebackup/app", "/Users/me"), "/U/m/app");
        assert_eq!(shorten("/srv/app", ""), "/s/app");
    }

    #[test]
    fn shortens_token_counts() {
        assert_eq!(tokens(0.0), "0");
        assert_eq!(tokens(999.0), "999");
        assert_eq!(tokens(2500.0), "3k");
        assert_eq!(tokens(999_499.0), "999k");
        assert_eq!(tokens(999_500.0), "1M");
        assert_eq!(tokens(1_250_000.0), "1.3M");
    }

    #[test]
    fn truncates_by_visible_width() {
        assert_eq!(
            truncate("\x1b[1mabcdefgh\x1b[0m", 8),
            "\x1b[1mabcdefgh\x1b[0m"
        );
        assert_eq!(truncate("\x1b[1mabcdefgh\x1b[0m", 7), "\x1b[1mabcd...");
        assert_eq!(truncate("abcdefgh", 2), "..");
    }
}

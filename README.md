# zero-cost-statusline

A status line for [Claude Code](https://code.claude.com/docs/en/statusline), written in Rust. It prints the same powerline bar as [ccstatusline](https://github.com/sirmalloc/ccstatusline) set up with one particular layout, byte for byte, for a small fraction of the CPU.

```
 Opus 5.5  ~/p/myapp  [█░░░░░░░░░░░░░░░] 83k/1M (8%)  ⎇ main  (+12,-4)  high  $12.35  trail ✓ · 30 learnings
```

Not affiliated with Anthropic or with ccstatusline.

## Why

Claude Code runs the status line command every few seconds in every open session. ccstatusline starts Node through `bunx` each time and parses the whole session transcript, even when no widget on the bar needs it. With 20 sessions open and transcripts in the hundreds of MB, the status lines alone kept a Mac above 100% CPU.

This binary reads the JSON Claude Code sends on stdin and `.git/HEAD`, then runs `git diff --shortstat` twice for the change counts. It only reads the transcript when Claude Code sends no context usage, and then only its last 1 MB.

| Per refresh, 308 MB transcript, Apple Silicon | CPU | Wall |
|---|---|---|
| `bunx ccstatusline` | 1592 ms | 1730 ms |
| zero-cost-statusline | 56 ms | 42 ms |

## Segments

| Segment | Example | Notes |
|---|---|---|
| Model | `Opus 5.5` | Drops suffixes like `(1M context)` |
| Project folder | `~/p/myapp` | Parent folders shortened to one letter |
| Context | `[█░░░…] 83k/1M (8%)` | Prompt tokens of the last turn over the context window |
| Git branch | `⎇ main` | Short commit id when detached, `no git` outside a repo |
| Git changes | `(+12,-4)` | Staged plus unstaged lines |
| Effort | `high` | From Claude Code, else `effortLevel` in Claude's settings, else `default` |
| Session cost | `$12.35` | Claude Code's estimate for this session |
| Trail | `trail ✓ · 30 learnings` | Only in repos using [Trail](https://github.com/trailhq/Trail-Code) |

The bar is cut with `...` when it's wider than the terminal.

## Install

```sh
cargo install --git https://github.com/myst3k/zero-cost-statusline
```

Then in `~/.claude/settings.json`:

```json
{
  "statusLine": {
    "type": "command",
    "command": "~/.cargo/bin/zero-cost-statusline",
    "padding": 0,
    "refreshInterval": 10
  }
}
```

It needs `git` on `PATH`, and a [Nerd Font](https://www.nerdfonts.com) for the arrow separators.

## Changing the bar

There is no config file. The segment order is the `segments` array in `main()` and the colors are `THEME`, both in `src/main.rs`. Rebuild with `cargo install --path .`.

## Differences from ccstatusline

- Only the segments above, in that order, in ccstatusline's Dracula theme at 256 colors.
- When Claude Code sends no effort level, ccstatusline also searches the transcript for an `/effort` change. This reads Claude's settings only.
- Line width counts every character as one column, so emoji and CJK text can make a cut bar slightly off.
- In a repo whose own git config defines filter commands or includes other config files, the change counts show `(+?,-?)`, because `git diff` would run those commands. ccstatusline turns the filters off and still counts.

## Credits

- [ccstatusline](https://github.com/sirmalloc/ccstatusline) by Matthew Breedlove ([@sirmalloc](https://github.com/sirmalloc)). This project reimplements its renderer and widgets for one layout, and was checked against its output byte for byte.
- [Trail](https://github.com/trailhq/Trail-Code) by trailhq. The Trail segment follows Trail's own status line and learnings-counting rules.

Both are MIT licensed; their notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## License

MIT, see [LICENSE](LICENSE).

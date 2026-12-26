# Rust Learning System (Rust edition)

A self-directed Rust learning system with spaced repetition, AI mentorship and curated
reference materials, rewritten in Rust from
[gocamille/rust-learning](https://github.com/gocamille/rust-learning) (TypeScript MCP server,
Python sync script, Node migration script).

- **MCP server** on the official Rust SDK, [`rmcp`](https://crates.io/crates/rmcp) 3.16.
- **Latest MCP spec**, [`2026-07-28`](https://modelcontextprotocol.io/specification/2026-07-28/changelog):
  stateless requests with `_meta`, `server/discover`, `resultType`, `ttlMs`/`cacheScope` cache hints,
  `-32602` for a missing resource. Older clients that still send `initialize` (`2024-11-05` to
  `2025-11-25`) work too: the SDK negotiates the version.
- **One binary**, `learning-rust`, with three commands:

| Command | Replaces | What it does |
|---------|----------|--------------|
| `learning-rust` / `learning-rust serve` | `mcp-server/` (TypeScript) | MCP server on stdio |
| `learning-rust sync [SOURCE...]` | `scripts/sync-rust-references.py` | Download reference books as markdown |
| `learning-rust migrate` | `scripts/migrate-state.js` | Convert `state.md` to `state.json` |

`state.json`, `sessions/` and `references/` keep the same layout. The default folder is now
`~/learning-rust` (the original used `~/rust-learning`). To keep using an existing folder, move it
(`mv ~/rust-learning ~/learning-rust`) or set `LEARNING_RUST_DIR`.

## Quickstart

```bash
cargo install --path .            # or: cargo build --release
learning-rust sync --list         # see the reference sources
learning-rust sync                # download them into ~/learning-rust/references
```

### Claude Desktop

`~/.config/Claude/claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "learning-rust": {
      "command": "/home/YOUR_USERNAME/.cargo/bin/learning-rust",
      "env": { "LEARNING_RUST_DIR": "/home/YOUR_USERNAME/learning-rust" }
    }
  }
}
```

Claude Desktop needs full paths: it does not expand `~` or `$HOME`.

### Claude Code

```bash
claude mcp add learning-rust -- ~/.cargo/bin/learning-rust
cp commands/*.md ~/.claude/commands/     # /learn, /review, /reflect, /improve
```

Then: *"Start a Rust learning session"*, or `/learn @src/main.rs "understand the async runtime setup"`.

## MCP API

### Tools

| Tool | Hints | Purpose |
|------|-------|---------|
| `start_session` | read-only, idempotent | Progress summary, due reviews, last 5 sessions |
| `record_review` | write | `{type: "concept", id, result: pass\|partial\|fail}` or `{type: "flashcard", id, ease: easy\|normal\|hard}` |
| `log_learning` | write | `{codebase, topic, summary, conceptsCovered?, newFlashcards?}`: logs the session, marks concepts exposed, creates flashcards, writes `sessions/{codebase}/{date}-{topic}.md`, then commits `state.json` and `sessions/` with git (see below) |
| `query` | read-only, idempotent | `{target: concepts\|flashcards\|due\|summary, filter?: {mastery?, dueOnly?}, pagination?: {offset, limit ≤ 50}}` |
| `edit_flashcard` | destructive, idempotent | `{id, question?, answer?}`: replaces the question, the answer, or both (at least one). The review schedule does not change. |
| `delete_flashcard` | destructive, idempotent | `{id}`: removes the card and returns its question. A second call gives `FLASHCARD_NOT_FOUND`. |

`edit_flashcard` and `delete_flashcard` change `state.json` but do not commit, like
`record_review`. The next `log_learning` commit includes their changes.

The flashcard rules (every question must make sense alone, months later) are in the server
instructions and in the schemas of `log_learning.newFlashcards` and `edit_flashcard.question`,
so the model sees them in every session. The text is the `flashcard_rules!` macro in
`src/tools.rs`. The instructions also say to compile every exercise before presenting it.

Results come as pretty JSON text (capped by `MAX_OUTPUT_TOKENS`) and also as
`structuredContent` when the whole result fits. Bad input and unknown IDs come back as tool
errors (`isError: true`) with `{code, message, details}`, so the model can fix its call.

### Resources

`learning-rust://references/{source}/{chapter}.md`: every synced chapter. Files over 400 KB are
refused; content is capped by the token budget.

### Prompts

`mentor`: the content of `MENTOR.md` (with a short built-in fallback).

## Spaced repetition

- Concepts: next review in `2^times_reviewed` days, capped at `MAX_INTERVAL_DAYS` (30).
  Pass: +1 review. Partial: same interval. Fail: reset to 0, `internalized` drops to `exposed`.
- Flashcards: interval × 2.5 (easy), × 2 (normal), × 1.5 (hard), rounded and capped.
- New concepts are due tomorrow; new flashcards are due today.

## Configuration

| Variable | Default | Description |
|----------|---------|-------------|
| `LEARNING_RUST_DIR` | `~/learning-rust` | Base folder (`--dir` wins over it). |
| `MAX_INTERVAL_DAYS` | `30` | Maximum review interval |
| `MAX_OUTPUT_TOKENS` | `8000` | Token budget for tool and resource output |
| `LOG_LEVEL` | `info` | `error`, `warn`, `info`, `debug`, `trace` or a `tracing` filter. Logs go to stderr. |
| `LEARNING_RUST_GIT_COMMIT` | `true` | Commit `state.json` and `sessions/` after `log_learning`. Set `false` to turn it off. |
| `GITHUB_TOKEN` | none | Optional, for `sync` against the GitHub API rate limit |

## Git commits

If the base folder is in a git work tree, `log_learning` stages and commits `state.json` and
`sessions/` after it writes the session file. The commit message is
`Session {date}: {codebase} - {topic}`, with the summary as the body. Other changes in the
repository, staged or not, stay out of the commit. Nothing is pushed.

The result of `log_learning` has a `git` field: `{committed: true, commit}`, or
`{committed: false, reason}` (`not a git repository`, `nothing to commit`), or
`{committed: false, error}`. A git error does not fail the tool, because the session is already
saved. The server has no terminal, so git cannot ask for a password: if your commits are signed
with a key that needs a passphrase, use an agent (for example `gpg-agent`) or turn it off for
this repository (`git config commit.gpgsign false`).

## Reference sources

`learning-rust sync --list` shows them. They are in `SOURCES` in `src/sync/mod.rs`; add an entry
there to add a source.

- **mdBook** (7): effective-rust, rust-design-patterns, rust-api-guidelines,
  rust-atomics-and-locks, async-book, rustonomicon, rust-macros.
- **GitHub** (1): apollo-rust-best-practices.
- **PDF** (3): rust-in-action, rust-for-rustaceans, black-hat-rust. These are commercial books,
  so `sync` does not download them. Put your own copy at
  `references/{name}/_source.pdf` and run `learning-rust sync {name}`; chapters come from the
  PDF outline. Build with `--no-default-features --features sync` to leave PDF support out.

## Project layout

```
src/
├── main.rs               CLI: serve | sync | migrate
├── server.rs             MCP server (rmcp): tools, resources, prompts
├── tools.rs              The 6 workflow tools (no MCP code, easy to test)
├── spaced_repetition.rs  Review scheduling (pure functions)
├── state.rs              state.json: file lock, atomic save, state changes
├── model.rs              Domain types: Date, ConceptId, FlashcardId, Concept, ...
├── error.rs              AppError with stable error codes
├── git.rs                Commit state.json and sessions/ after log_learning
├── text.rs               slugify, token budget
├── migrate.rs            state.md → state.json
└── sync/                 mdbook.rs, github.rs, pdf.rs
tests/mcp_stdio.rs        End-to-end: runs the binary and speaks MCP over stdio
```

## Development

```bash
cargo test                       # unit tests + end-to-end MCP tests
cargo clippy --all-targets
cargo fmt
```

## Differences from the TypeScript version

Behaviour is the same unless listed here.

- **Fixed: path traversal in `resources/read`.** The old URI pattern accepted
  `learning-rust://references/x/../../anything`. Now `source` and `chapter` must be plain file names.
- **Fixed: off-by-one dates.** The old `addDays` mixed UTC and local time, so review dates could
  be a day early west of UTC. Dates are now plain calendar dates, "today" is UTC as before.
- **Fixed: a race when two requests create `state.json` at the same time.** Creating the default
  state now happens under the lock, and saves are atomic (temporary file + rename).
- **File lock** uses the OS lock on `state.json.lock` (released when the process exits), so a
  crash leaves no stale lock.
- `log_learning` reports `conceptsUpdated` as the number of concepts that really changed, and
  lists unknown IDs in `unknownConcepts` (the old version counted every ID it was given).
- Missing `result` (concept) or `ease` (flashcard) in `record_review` is a validation error
  instead of a crash.
- PDF chapters no longer repeat the first page of the next chapter.
- **Renamed to learning-rust**: the binary, the crate, the default folder (`~/learning-rust`),
  the `LEARNING_RUST_DIR` environment variable, the MCP server name
  (`learning-rust`) and the resource URIs (`learning-rust://references/...`).
- The slash commands use the MCP tools instead of the old `state.md`. `MENTOR.md` is unchanged
  from the original and still mentions `state.md`.

## License

Personal learning tool, like the original. Reference materials keep their own licenses.

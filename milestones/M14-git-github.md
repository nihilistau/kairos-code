# M14 — Git and GitHub

Asked for on 2026-12-12 ("lets also add git and github integration"). The agent could already run git
through `shell`, but every `git status` asked for approval unless a rule allowed it, nothing could read a
pull request or its CI, and neither the room nor the TUI showed where a repository stood.

## Scope
- A `git` tool: `args` is the git command line after `git`, `message` adds `-m`. git runs directly (no
  shell), with no pager, editor or credential prompt. Reading commands (`status`, `diff`, `log`, `show`,
  `blame`, `branch` and `tag` listings, `remote -v`, `stash list`, `config --get`, ...) run without asking,
  in plan mode too; anything else asks, and `Shell(git ...)` rules cover it as they cover the shell, so an
  existing `deny = ["Shell(git push:*)"]` still holds. Options before the subcommand (`-c`, `-C`) are refused.
- A `github` tool for the repository `origin` points at: `pr_list`, `pr_view` (body, checks, reviews,
  comments), `issue_list`, `issue_view` and `checks` read and run without asking; `pr_create` (draft by
  default, head = current branch), `pr_comment`, `issue_create`, `issue_comment` and `pr_merge` ask. Rules
  are `GitHub(op)`, e.g. `allow = ["GitHub(pr_create)"]`, `deny = ["GitHub(pr_merge:*)"]`. Token from
  `GH_TOKEN`, `GITHUB_TOKEN`, `~/.kairos-code/keys/github.txt` or `gh auth token`.
- The tools are only offered in a git repository (`github` only when origin is on GitHub), so eval runs and
  plain folders keep the prompt they had.
- The room: a Git panel (`/v1/desk/git`) with each desk project's branch, ahead/behind, changed files, recent
  commits and open pull requests (GitHub answers cached for 60 s).
- The TUI: `/git` shows branch, changes and recent commits; `/git ARGS` runs git.

## Done when
- Tests cover argument splitting, which commands count as reading, the permission verdicts (default, plan,
  allow and deny rules), a commit through the tool, the repository summary, the `github` tool against a
  stand-in API (create, list, view with checks and comments, errors) and `/v1/desk/git`.
- A live session on Beast uses `git` and `github` on a real repository.

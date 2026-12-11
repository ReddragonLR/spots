---
name: spots
description: Pick up, track and report work in Spots, the local task tracker. Use when asked what to work on next, to record or split up a task, to report progress or a blocker, or when a prompt mentions a Spots issue id such as SHO-12 or SPOT-3.
---

# Working with Spots

Spots tracks issues for you and the people and agents you work with. The `spots` CLI talks to a local daemon. Output is TOON (compact, line-per-row) by default; add `--json` when you need to parse it.

If you have Spots's MCP tools (`list_issues`, `next_issue`, `create_issue`, `update_issue` and so on, from the Spots plugin), they do the same as the commands below; use whichever you have. Only the CLI has `spots current`.

Identify yourself once per shell so your work is attributed to you:

```sh
export SPOTS_ACTOR=claude   # or codex, etc.
```

## The loop

1. **Get work.** If you were given an issue id, read it: `spots issue show SHO-12`. In an Orca worktree started from Spots, `spots current` shows the issue you are on. Otherwise take the next ready one:
   ```sh
   spots next --claim            # assigns it to you and sets in_progress, atomically
   spots next --claim -p SHO     # only within project SHO
   ```
   `issue: null` means nothing is ready. Ready means: status `todo`, no unfinished blockers, no open sub-issues.
2. **Start it** if you were handed it directly:
   `spots issue update SHO-12 --status in_progress --assignee "$SPOTS_ACTOR"`
3. **Split big work** into sub-issues. They join the parent's project, and the parent waits until they are done:
   `spots issue create "Add retry to webhook handler" --parent SHO-12`
4. **Hit a blocker?** Record what has to happen first, then leave the blocked issue in `todo`:
   ```sh
   spots issue create "Expose retry config in API" -p API --priority high
   spots issue block SHO-12 --by API-4
   spots issue update SHO-12 --status todo --assignee none
   ```
5. **Finish.** Hand it over for review with a short summary in the description (`-d -` reads stdin):
   ```sh
   spots issue update SHO-12 --status in_review -d - <<'EOF'
   ...original description...

   ## Done
   - What changed, where, and how it was tested
   EOF
   ```
   Use `--status done` only when no review is needed. In an Orca worktree, status changes show on Orca's board too.

## Reference

| Need | Command |
|---|---|
| Active issues | `spots issue list` (add `--status all` to include done and canceled) |
| Mine | `spots issue list --assignee "$SPOTS_ACTOR"` |
| Search | `spots issue list -q "checkout rounding"` |
| Ready to start | `spots issue list --ready` |
| Sub-issues | `spots issue list --parent SHO-12` |
| Saved filters | `spots view list`, then `spots issue list --view NAME` |
| Projects and keys | `spots project list` |
| Labels in use | `spots labels` |
| The issue for this Orca worktree | `spots current` |
| Change fields | `spots issue update ID --priority high --add-label bug --title "…"` |

- **Statuses:** `backlog`, `todo`, `in_progress`, `in_review`, `done`, `canceled`.
- **Priorities:** `urgent`, `high`, `medium`, `low`, `none`.
- **Ids:** `KEY-n` for one project; `SPOT-n` for issues spanning several projects or none. Ids never change and are never reused.
- **Labels** are created on first use; reuse existing ones (`spots labels`) rather than near-duplicates.
- **Errors** go to stderr as `error: …` with a non-zero exit code.

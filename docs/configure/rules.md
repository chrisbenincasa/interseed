# Auto-Queue Rules

Auto-Queue Rules decide what happens to newly discovered items in a profile. Rules are evaluated **top-to-bottom**, and the **first matching rule wins**.

![Auto-Queue Rules & Live Preview](../assets/screenshot-rules.png)

## Rule Matchers

All non-empty matcher fields on a rule must match (logical `AND`):

- **Name Glob / Name Regex** — Match against the release name (e.g., `*2160p*`, `*sample*`).
- **Path Glob / Path Regex** — Match against the remote path.
- **Source Category** — Match a qBittorrent category (e.g., `sonarr`, `radarr-4k`).
- **Required Tags / Excluded Tags** — Require or exclude specific torrent tags.
- **Min Size / Max Size** — Filter by total release size in bytes.

## Rule Actions

| Action | Behavior |
| :--- | :--- |
| `auto_queue` | Immediately queues the item for transfer with the rule's `priority`, optional `destination_override`, and optional `auto_extract` override. |
| `ignore` | Marks the item `Ignored` so it will not be queued automatically. |
| `manual` | Leaves the item in `Discovered` state for manual review in **Remote Explorer**. |

If no rule matches, the profile falls back to the **Default Rule Action** configured in **Settings → Bandwidth & Limits** (default: `manual`).

## Live Rule Tester (Dry Run)

Before enabling automated rules on a large seedbox library, click **Test Rules (Preview)** to evaluate your ordered rules against all currently discovered items without queueing anything.

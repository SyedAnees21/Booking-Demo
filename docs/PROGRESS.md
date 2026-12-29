# Progress registry

The state of the current plan. Only the orchestrator edits this file, and updates it whenever a task changes status. Read it first in every session.

## Status values

| Status | Meaning |
|---|---|
| `todo` | Agreed, not started |
| `doing` | An agent is working on it |
| `checking` | The agent says it is done; the orchestrator is verifying it |
| `verified` | The orchestrator checked it; waiting for the owner |
| `accepted` | The owner verified it. Only the owner's own words set this. |
| `rework` | Failed the orchestrator's or the owner's check; the note says why |
| `blocked` | Cannot continue; the note says what is needed and from whom |

## Current plan

**None yet.** Next:

1. In a new session, start `backend-dev` once at low effort and confirm that its skills and the current `CLAUDE.md` load. The session that created them gave agents older copies.
2. Clear the old application code, once the owner confirms.
3. Agree the plan for rebuilding the application from scratch. `docs/SECURITY.md` and `docs/ARCHITECTURE.md` will be revised to match it; until then, treat them as input to the discussion, not as settled.

When a plan is approved, its tasks go here, grouped by feature:

| ID | Task | Agent | Depends on | Status | Evidence or note |
|---|---|---|---|---|---|

## Finished plans

None.

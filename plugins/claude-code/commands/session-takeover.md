---
description: Take over a StackSpirit session in this Claude Code window
argument-hint: "[session id]"
---

Use the StackSpirit MCP prompt `session_takeover` (server `stackspirit`) with
`session` set to "$ARGUMENTS" (leave it out to use the session this server is bound to).
Follow its text exactly: resume the session, read its context, and log every turn.
Do not ask for or print any secret value; only secret names are visible to you.

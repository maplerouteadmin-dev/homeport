# Changelog fragments

Every change that players will notice adds one file here, in the same
commit: `python tools/changelog.py new <branch-or-topic>` writes the
template. At release time `python tools/changelog.py release <version>`
moves all of them into CHANGELOG.md under the new version and deletes them,
so branches never edit CHANGELOG.md and never conflict on it, and no
fragment names a version (nothing is renumbered when a hotfix goes first).

```text
---
kind: fix                 game | feature | fix | speed | internal
needs_prepare_again: no   no, or the games that must be prepared again
needs_server: no          yes when swrc-server must be updated first
required_update: no       yes for a security fix, a server or protocol
                          change, or a bug that breaks games or data
---
- **What players notice, in bold.** Then the details, written for players,
  wrapped like CHANGELOG.md.
```

- One file per change (a branch with two separate changes may add two).
- Name it after the branch or topic: `changes/tokyo-mirage-deck.md`.
- `kind` sorts the release section (games first, then features, fixes,
  speed); `order: 10` puts one earlier within its kind.
- `internal` is for changes players won't see (tools, tests): they are left
  out of CHANGELOG.md but listed in the release notes for the lead.
- `python tools/changelog.py check` checks every fragment;
  `python tools/changelog.py preview` shows the section a release would get.

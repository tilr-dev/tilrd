## Installer scenario title

Keep “Install both” under “Build tools are pinned and checked”. The scenario already checks all three default executables, including cargo-nextest.

As of 2026-12-16, OpenSpec 2.1.0 uses the scenario title to match scenarios. With “Install the default tools” in a MODIFIED block, strict validation reports “Install both” as omitted. Removing and adding the same requirement instead produces “Requirement present in both ADDED and REMOVED”. Replacing the requirement identity just to rename a scenario would break continuity.

To reproduce, copy this change from the archive to `openspec/changes/document-linux-nextest/` in a scratch checkout. Try each delta above for “Build tools are pinned and checked” and run `openspec validate document-linux-nextest --strict` after each edit.

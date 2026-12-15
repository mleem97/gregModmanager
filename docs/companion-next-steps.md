# Companion runtime: remaining work

## Current state

The manager can discover and validate a runtime bundle and display a preview.
The install button is disabled: `runtime_install` currently prepares a plan,
not an installation or recovery transaction. The Companion repository has no
published GitHub release. The loader patches and the Companion and gregCore
worktrees contain uncommitted work and are not release-ready.

An independent Goldfish review confirms that verified Companion bytes address
only part of the loader race. Descriptor and dependency identity, source and
readiness file races, native asset reading, a complete installer and real game
tests remain open. The graph used for navigation predates the latest changes;
the findings above were checked against the current source.

## Ordered implementation

1. Preserve the manager worktree and the separate Companion/gregCore worktrees.
   Recover the verified-bytes loader patches on isolated branches from their
   documented base commits. Review existing changes before merging or committing.
2. Define and implement the runtime trust boundary end to end. Bind descriptor,
   Companion and dependency reads to the verified objects; integrate the same
   verified Assembly into the loader scan. Protect session acknowledgements
   against stale or replaced files, including failed repeated bootstrap attempts.
   Do not treat code already executing in the game process as sandboxed.
3. Replace the native asset reader with a reader that consumes validated data
   safely, or provide an enforceable lifetime/immutability design covering every
   writer and the game's later reads. Keep managed starts fail-closed until this
   is proven; restore native asset support before calling the runtime complete.
4. Implement installation, repair and update as recoverable transactions using
   platform-specific safe file operations. Revalidate immediately before writes,
   reject links and unexpected destinations, prevent installation while the game
   runs, preserve existing files and user data, and restore from a durable journal
   after failures or interruptions. Publish the descriptor only after the complete
   transaction succeeds. A preview never authorizes later unchecked writes.
5. Connect the reviewed transaction to the existing localized setup and explicit
   consent. Show detected versions, file changes and understandable errors;
   enable installation only for a verified, released compatible bundle. Validate
   installed versions and prevent unintended downgrades.
6. Build the loader, Companion and gregCore from pinned, auditable inputs and
   produce a versioned runtime bundle. Validate the actual bundle with the
   existing manager validator, publish checksums, and configure GitHub Actions
   to publish stable releases only after their required gates pass. Do not commit
   game/reference DLLs. A release digest verifies integrity, not component origin.

## Verification and release gates

- Independently review path handling, reparse points, dependency identities,
  archive extraction, transaction recovery, concurrent imports and every
  check-to-use boundary. Exercise adversarial swaps, old acknowledgements,
  duplicate plugin loads, missing files and startup timeout.
- Test fresh install, repair, upgrade, failed and interrupted transactions,
  rollback and preservation of existing game and user files. Run Rust formatting,
  Clippy and tests, plus .NET 6 builds and contract/integration tests.
- In isolated game copies on Windows and Linux/Proton, verify a same-session
  start with Mods, Plugins and UserLibs, native assets, disabled content,
  fail-closed behavior and absence of unwanted Workshop copies. Verify ordinary
  non-managed plugin startup as well.
- Start with the pinned 0.7.3 source. Treat 0.7.4 as a separate candidate until
  its source, full distribution and compatibility are independently established.
  Publish only combinations that pass every applicable gate; explicitly report
  unavailable infrastructure or platform tests. Keep the existing stable-manager
  release notice until a complete supported runtime exists.

No game installation, existing Wine prefix or unrelated local changes should be
modified during development. Remove only test environments created for this
work after their results and any needed work have been preserved.

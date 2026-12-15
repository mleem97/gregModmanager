# Getting started with mods: review

The goal is to let a new user find a mod, install it and start the game with
clear feedback at each step. This review combines a fresh-context Goldfish
review of the managed-runtime contract with a review of the current interface.

## Findings

1. The managed runtime has no finished setup or verified distribution. Its
   unresolved security and Windows/Proton test gates block a supported modded
   launch. Do not present the Companion DLL alone as a complete installation.
2. Subscription, managed import and a working modded game start are separate
   steps. The Workshop interface should explain their state and next action.
3. Empty mod lists should provide a direct route to discover compatible mods.
4. Game-start failures need visible, actionable feedback. The start buttons
   should distinguish a normal game launch from one with mods.
5. Stopping a game started outside the manager can discard unsaved progress.
   An explicit confirmation is needed before ending that process.
6. Diagnostics and plugin installation messages should use the selected
   language and identify the actual operation.

## Current change

Game-start errors are displayed in the window, the English and German start
and Assembly Fixer labels are more specific, and stopping an external game
requires confirmation. This does not implement runtime
setup, establish the safety of the runtime or complete the remaining items.
See [the runtime contract](integration/managed-runtime.md) for release gates.

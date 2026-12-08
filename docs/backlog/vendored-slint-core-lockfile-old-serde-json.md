---
worth: later
where: crates/i-slint-core/Cargo.lock:2627
added: 2026-12-08
---
# The vendored lockfile of i-slint-core keeps serde_json 1.0.154

The update of serde_json to 1.0.157 (RUSTSEC-2026-0649 and RUSTSEC-2026-0650, upstream commit 9e8e621a) changed
the lockfiles of the workspace. It did not change `crates/i-slint-core/Cargo.lock`, and upstream also did not
change it. That file still pins serde_json 1.0.154.

Cargo does not read this file. The crate is excluded from the workspace and is used only as a
`[patch.crates-io]` path dependency, and serde_json is only a dev-dependency of i-slint-core. The cargo-audit step
in `quality.yml` does not read the file, and `scripts/verify-slint-core.py` ignores it in the source checksum.
Thus the pin has no effect on a build, a test or CI.

A scanner that reads all `Cargo.lock` files of the repository (Dependabot, OSV) can still flag the two
advisories. These are the unknowns that settle the value:

- Is 1.0.154 in the affected range of the two advisories?
- Does a scanner of this kind read this repository?
- Must the vendored copy stay the same as the published Slint 1.19.0 crate?

If the fix is necessary, change the pin to 1.0.157 with checksum
`debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc`. Or record that the lockfiles of vendored
crates are out of scope.

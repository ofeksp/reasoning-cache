# Handoff: M5 / 02 (02a) container build environment (2026-11-24)

**Done:** M5/02a, PR #150 (merged with this handoff). Decision: D60 (proposed; replaces D58 b).
Live builds compile in a docker/podman container. They are still **refused** after every
container check passes (A10) until 02c merges (manager decision 2026-11-24, D55 e option 2).

## Next
1. **02c** (same lead, D60 letters): a process-level watchdog around `CacheModule::compile`
   (deadline plus RSS cap, fail closed, no `unsafe`). Lift A10's refusal in `arc-cli` only when it
   merges. `arc-build` is involved, so the manager sequences it with M5/03b.
2. **02b** (outline in `docs/slices/M5/02-container.md`): staging and no-replace publication,
   reuse of accepted components, alias checks at save (C4), cancellable host locks (C6), and no
   late publish from a detached build (D52 i(3)). Its `arc-build` files are `implement.rs`,
   `driver.rs`, `store.rs` and their tests. The manager sequences it with M5/03b.
3. Before the first live B run: re-run the real-engine tests on the current head on colima
   (commands in PR #150 comment 7141256989). Rootless podman on Linux has never been run (no
   Linux engine is installed); A8's probe is what refuses it if the cgroup controllers are not
   delegated.
4. Follow-ups:
   - `scripts/container-image` hides docker's build output (it goes to a scratch file).
   - Security info items from round 2 (comment 7139788077): a SIGKILLed `arc` leaves stopped
     `arc-build-*` containers (no `--rm`, by design, so OOM can be inspected); the mount
     allowlist accepts anything under `/proc`, `/sys` and `/dev`.

## Gotchas
- **Size.** About 1,567 production lines in `arc-host/src/container/` plus about 336 elsewhere,
  against a 500-line estimate. The spec grew in review with required work: the probe, podman
  config isolation, unconfirmed removal, OOM classification and the framed protocol. The manager
  accepted the size, and took rust cuts C1, C2 and C4 but not C3 or C5.
- docker and podman reject `--ulimit=as`. `RLIMIT_AS` is set by `entry.sh` (`ulimit -v`), and on
  macOS hosts the host-side check of it is skipped (D60).
- The probe must read facts from `/proc` and cgroup files, not infer them; a missing record is a
  refusal. The host test feeds `entry.sh` fake files through a test hook. `ARC_ENTRY_SKIP_AS=1`
  is test-only.
- `reservation_fan_out_address_space_is_bounded` (an existing arc-host test) failed once under
  load and passed on reruns.
- Several agents share one scratchpad: give scratch files slice-unique names. A Codex
  redirect and a reviewer's comment file were overwritten.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host container
scripts/container-image   # needs docker/podman; colima on macOS
cargo test --locked -p arc-host --all-features --lib container::tests::real_engine -- --ignored --test-threads=1
```

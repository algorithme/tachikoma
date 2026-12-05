# Plan: reclaim orphaned `created` execution containers

Status: approved 2026-12-05.

## Context

ADR 0001 (lines 95-99) and `core/README.md:164-167` list one gate that must close before the `code_execution` tool can be integrated. If core crashes between `create_container` and `start_container`, the owned container stays in Docker's `created` state. It never gets a keeper (so no lease runs out), and `auto_remove` only acts on containers that have exited. `reconcile()` (`core/src/execution/runtime.rs:661`) removes only owned containers that are `exited` or `dead`, so these orphans stay forever. This plan makes reconciliation reclaim them without removing a preparation that is still running, in this process or another one. It also closes the slot leak that the new reclaiming would otherwise create on the ambiguous-create path.

## 1. Non-negotiables

- **How the code works today:**
  - Call path: `AgentRuntime::create` → `reconcile()` → `ExecutionSupervisor::start` → `Session::serve` → `Session::prepare` (create → attach keeper → start → inspect → first worker).
  - `Session::serve` bounds all of `prepare()` with `timeout(ExecutionPolicy::REQUEST /*5 s*/)` (`runtime.rs:302`). So a live owner sends `start` within 5 s of its create attempt, measured on its own monotonic clock.
  - Failure or cancellation hands the session to the supervisor-owned cleanup loop (`runtime.rs:253-265`, `Session::remove`). That loop holds the admission slot (4 per process) until Docker confirms removal.
  - If a create times out, the session has no ID. It then looks the container up by name, and a 404 does *not* count as removed (`runtime.rs:504-508`).
  - Labels are `io.tachikoma.execution=private-python-v1` and `io.tachikoma.session=<name>`. Restart policy is `no` and `auto_remove=true` (`docker.rs:213-230`).
  - `reconcile()` runs only inside `AgentRuntime::create`. Today only tests call `create`.
- **Scope:**
  - `reconcile()`.
  - The ambiguous-create 404 rule in `Session::remove`.
  - One new policy constant.
  - Fixture tests.
  - The docs and ADR text for these rules.
  - Not in scope: tool integration, periodic or startup reconciliation, new crates.
- **Success criteria:**
  1. A `reconcile()` that runs after an owned `created` container is at least `ORPHAN_GRACE` (60 s) old removes it. This uses `force=false` and `v=true`, as today.
  2. An owned `created` container is kept in these cases:
     - It is younger than `ORPHAN_GRACE`.
     - Its creation time is in the future.
     - Its creation time is missing, or `≤ 0`.

     So a live preparation is never removed while the clock skew between host and daemon stays under about 55 s. With larger skew (the Docker VM clock *behind* the host), its owner gets a spurious `SetupFailure`. Containers and slots still never leak.
  3. A cleanup that knows no ID and gets a 404 on the name lookup releases its slot only when the create attempt is at least `ORPHAN_GRACE` old, measured on the owner's monotonic clock. Before that, today's retry rule stays unchanged.
  4. These stay unchanged:
     - `running`/`paused`/`restarting`/`removing` owned containers are kept.
     - Unrelated containers are kept.
     - `exited`/`dead` owned containers are removed.
     - Removal results 404/409 count as success. Any other failure still fails `create()`.
- **Constraints honoured:**
  - Fail closed: anything unknown or not stale is skipped.
  - The client-side owner-label check stays.
  - The shared daemon or VM is never stopped.
  - Only safe metadata is logged.
  - Ponytail `full`: reuse `request()`, the removal match and the fixture types. Add no new crates.
- **Audit evidence (scoped ponytail-audit):**
  - Removing `created` containers combined with the name-lookup rule can hold a slot forever. This is handled by criterion 3.
  - Container labels carry no process identity, so age is the only signal another process can read.
  - `ContainerSummary.created` is `Option<i64>` Unix seconds, on the daemon clock (bollard-stubs 1.57.0-rc.29.10.0).
  - The `force=false` comment at `runtime.rs:689` overstates its protection: a `created` container is not running, so `force=false` does not protect it.

## 2. Decisions

- **Orphan detection: decided, age check.** A container counts as stale when `host_now_unix − created ≥ ORPHAN_GRACE`.
  - Clock limit: if the VM clock is *behind* the host by D, ages look D larger. A live preparation is then at risk once D ≥ grace − `REQUEST` (about 55 s), and it stays at risk as long as that skew lasts. Docker Desktop and WSL2 VMs tend to fall behind after host sleep. If the VM is ahead, nothing live is at risk; orphans just survive longer.
  - Rejected alternatives:
    - Looking twice with a wait: `create()` would block 5–10 s.
    - Docker `prune` with `until=60s`: it relies only on the daemon's label filter, which bypasses the client-side label check while any local socket is accepted. It doesn't remove volumes, and two overlapping prunes return 409.
    - Parsing the daemon's `SystemTime`: would need hand-written RFC 3339 parsing.
    - Process-instance labels or liveness checks.
- **Late-landing create: decided, accept a 404 once past the grace.** After `ORPHAN_GRACE`, measured on the owner's monotonic clock, any late-landing container becomes a `created` orphan that `reconcile()` reclaims. So a 404 is then safe to treat as removed. This also fixes the existing forever-held slot when a create never landed.
- **Grace constant: implementation choice, not asked.** Add a dedicated `ExecutionPolicy::ORPHAN_GRACE = 60 s`, with a comment: "5 s preparation bound plus clock-skew tolerance". It is not tied to `KEEPER_LEASE`, so changing the heartbeat lease can't silently shrink the skew tolerance.

## 3. Models

- **Changed: `Session`** (`runtime.rs:287`). Replace `creation_attempted: bool` with `creation_attempted: Option<Instant>` (a monotonic Tokio `Instant`).
  - It becomes `Some(now)` just before `create_container`.
  - It is reset to `None` on an explicit 400/404/409 rejection, the same place the bool is reset today.
  - `None` means there is nothing to remove.
- **New: `ExecutionPolicy::ORPHAN_GRACE: Duration`** (`models.rs`, next to `REQUEST`/`KEEPER_LEASE`).
- **Reused: `ContainerSummary`.** Fields used: `id`, `state`, `labels` and `created` (`Option<i64>`, seconds on the daemon clock).
- **Invariant:** an owned container is removed only when it can no longer host a preparation or an execution. That means `exited`/`dead`, or `created` and at least `ORPHAN_GRACE` old. A slot is released only after removal is confirmed, or after a 404 at a time when any late container is guaranteed to be reclaimable.

## 4. Functions

- **`reconcile(docker)`** (changed, `runtime.rs:661`):
  - Compute `now` once as `i64` Unix seconds from `SystemTime`. If the host clock is before the epoch, skip every `created` entry.
  - Remove owned `exited | dead` containers, plus owned `created` containers with `created > 0` and `now.saturating_sub(created) >= ORPHAN_GRACE.as_secs()`. Use signed arithmetic, so a future `created` gives a negative age and is kept.
  - Correct the comment about `force=false`: it guards containers that started; for `created` containers the age rule is the guard.
  - Error mapping is unchanged.
- **`Session::prepare`** (changed, one line each): set `creation_attempted = Some(Instant::now())` instead of `true`, and `None` instead of `false` on rejection.
- **`Session::remove`** (changed):
  - `None` → `Ok`, as the old `false` did.
  - On the name-lookup path, replace `request(inspect)` with an explicit `timeout(REQUEST, inspect)` match.
    - A 404 while `attempted.elapsed() >= ORPHAN_GRACE` → `Ok(())`, which releases the slot.
    - Every other error, or a 404 inside the grace → `CleanupFailed`, as today.
  - The ownership check and removal by ID are unchanged.

## 5. Diagram

```text
reconcile(): list owned (label filter, all=true); now = host unix secs
  per summary
   ├─ no id / owner label mismatch ........................ skip
   ├─ exited | dead ....................................... remove(force=false, v=true)
   ├─ created, created>0, now-created >= ORPHAN_GRACE ..... remove(force=false, v=true)
   ├─ created, younger / future / missing / <=0 ........... skip (maybe a live preparation)
   └─ any other state ..................................... skip
  remove result: ok | 404 | 409 → continue ; other → SetupFailure

Owner timeline (monotonic):  attempt ──≤5 s──> start sent  (prepare timeout, runtime.rs:302)
                              └──────── ORPHAN_GRACE (60 s) ───────┘
Session::remove with no ID:
  name lookup ── found & owned ─────> remove by ID (unchanged)
              ── 404, < grace ──────> CleanupFailed, retry in 5 s, keep slot (unchanged)
              ── 404, ≥ grace ──────> Ok: release slot; any late create is now a
                                      `created` orphan that reconcile() reclaims
Race with a slow owner (daemon serialises per container):
  remove first → owner's attach/start gets 404 → owner cleanup by ID gets 404 → Removed
  start first  → our remove(force=false) gets 409 → skipped
```

## 6. File tree

```text
core/
  src/execution/models.rs         # add ExecutionPolicy::ORPHAN_GRACE (60 s) with its rationale
  src/execution/runtime.rs        # reconcile(): reclaim stale `created`; Session: Option<Instant> attempt; remove(): 404 after grace
  src/execution/runtime_tests.rs  # extend reconcile test; add remove() grace-path unit tests
  README.md                       # update cleanup/reconciliation rules (155-167), drop shortcut note
  docs/adrs/0001-python-code-execution-in-docker.md  # update lines 92-99: resolution + residual skew limit
```

## 7. Tests

All are fixture tests, with no Docker. The fixture fails on any unexpected request (`runtime_tests.rs:648`), so "exactly these removals" is enforced, not just asserted.

- **Extend `reconciliation_preserves_live_sessions_and_unrelated_containers`:**
  - Listed entries:

    | Entry | Expected |
    | --- | --- |
    | stopped-owned (`exited`) | removed |
    | live-owned (`running`) | kept |
    | `dead` owned | removed |
    | `created`, `Created` = now − 3600 | removed |
    | `created`, `Created` = now | kept |
    | `created`, `Created` = now + 3600 | kept |
    | `created`, no `Created` | kept |
    | `created`, `Created` = 0 | kept |
    | `created`, old, unrelated label | kept |
    | unrelated `exited` | kept |

  - Replies: the list plus three `Json(204)`.
  - Assertions:
    - `calls.len() == 4`.
    - The removal paths are exactly the three expected IDs, each with `force=false`.
    - `calls[0]` carries `all=true` and the label filter.
  - Covers criteria 1, 2 and 4, including the future and zero values found in review.
- **New `remove_releases_after_grace_on_name_lookup_404`** (unit test on `Session::remove`). Build a `Session` with `container_id: None` and `creation_attempted: Some(Instant::now() - ORPHAN_GRACE)`. The fixture replies 404. Expect `Ok(())` and exactly one request (`/containers/tachikoma-python-…/json`). Covers criterion 3.
- **New companion case:** the same setup with a recent attempt returns `Err(CleanupFailed)`. The existing `ambiguous_creation_cannot_release_admission_on_a_404` keeps covering this end to end through the supervisor and must stay green unchanged.
- **Not covered by tests:** the 5 s create→start bound. It rests on `runtime.rs:302` and the cleanup loop; no test exercises it.
- **Existing gates:**
  - `cargo test --locked -p tachikoma-core`
  - `cargo clippy --locked -p tachikoma-core --all-targets -- -D warnings`
  - `cargo fmt --all -- --check`
- **Optional live run:** `docker_` tests (`--ignored --test-threads=1`) on Docker Desktop, for regression only.
- **Review checkpoint:** one completion review (`ponytail-review`) of the cumulative diff: models.rs, runtime.rs, tests and docs, from `0dc9b8a`.

## 8. Size check

Roughly:

- runtime.rs: about 35 lines.
- models.rs: about 4 lines.
- Tests: about 60 lines.
- Docs: about 15 lines.

That is about 115 lines, so no split.

## 9. ADR check

No new ADR is needed. This closes a gate ADR 0001 already records. Update that ADR in place, as in §10. Its status stays "accepted, partially implemented". The grace and skew rule is an implementation detail of a recorded decision.

## 10. Documentation check

- **`core/README.md:155-167`:**
  - Replace "An uncertain create followed only by a name-lookup 404 retains its reservation" with the grace rule.
  - Extend "Reconciliation removes exited/dead owned containers" to cover `created` containers at least 60 s old. Note that this runs only when a runtime is created.
  - State the clock-skew limit.
  - Delete the `shortcut:` note.
  - Add `ORPHAN_GRACE` to the limits table.
- **ADR 0001, lines 92-99:**
  - Update the reconciliation sentence.
  - Replace the shortcut paragraph with a dated resolution note, which includes the residual limit: a VM clock more than about 55 s behind the host can make a live preparation fail spuriously.
- **Shortcut ledger:** two markers before (README:164, ADR:95), both for this limitation. After the change, both are resolved, and that is checked against the code, not just the deleted text. The skew limit is documented as a residual limit, not as a new shortcut.

## Verification

1. `cargo test --locked -p tachikoma-core`: the extended reconcile test, the new remove tests and the existing ambiguous-create test pass.
2. clippy and fmt as above.
3. Optional manual check:
   1. `docker create --label io.tachikoma.execution=private-python-v1 <approved image>`
   2. Wait at least 60 s.
   3. Run `create()` on a live runtime (for example a `docker_` test).
   4. Confirm the container is gone and that a fresh one (under 60 s) survives.

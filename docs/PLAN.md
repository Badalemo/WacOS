# Combined Mods for WacOS Build 70

Worktree: C:/Users/bolua/.codex/worktrees/wacos-combined-b70/WacOS
Branch: feature/combined-mods-b70

## Goal and scope
Port the delivered Build 69 overlay from fix/b69-repairs at a55e129 onto official build-70 at 7851711. Keep upstream behavior and the existing personal package defaults. Produce the same 15 programs and four DLLs for a separate Build 70 overlay. Preserve existing installations and the Build 69 package. No push, upstream PR, separate prototypes or live deployment.

## Files and steps
Merge the delta from build-69 to a55e129 in rust-teste (apps, comum, shell and janelas), the legacy English language table, third-party notices and this plan. Keep the prior repair record below for reference. Reconcile the overlap in 24 files, adapt the automatically merged call sites, then check the workspace, test affected crates and build Unica releases. Rebuild the installer inventory and exercise upgrades on disposable fixtures.

## Integration decisions
- Use the upstream Mission Control thumbnail ordering and restore before hiding the panel. Retain mod hidden-window tracking, close controls and App Exposé cycling.
- Keep the integrated caption controls on the left and use the new upstream side setting for standard and custom bars.
- Keep shared full and dirty presentation recovery for device loss. Use distinct Island timers, cached registered messages and the non-drag tiling path for shortcuts.
- Preserve Build 70 Settings layout, Finder Quick Look resolution and Google calendar sync alongside the mod navigation, thumbnail queues and local reload.

## Verification
Run in rust-teste with CARGO_TARGET_DIR=C:/Projects/wacos-build-target for debug checks. Use C:/Projects/wacos-build-target-unica with WACOS_EDICAO_UNICA=1, WACOS_RES pointing at this checkout's rust-teste/target/res, static CRT and remapped user profile for releases.

- cargo check --locked --workspace --exclude wacos-ferramentas
- cargo test --locked --no-fail-fast -p wacos-shell -p wacos-comum -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-safari -p wacos-setup -p wacos-terminal -p wacos-timemachine -p wacos-janelas -p wacos-dialogo
- cargo build --release --locked -p wacos-shell -p wacos-comum -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-terminal -p wacos-timemachine
- cargo build --locked --profile dll -p wacos-janelas -p wacos-dialogo
- cargo build --locked --profile dll --target i686-pc-windows-msvc -p wacos-janelas -p wacos-dialogo

Status: CLAUDE_DIRECT

---

# Combined Mods 69 repairs
## Stability follow-up, source only

December 13 Settings follow-up. Address the safe subset of S19 in apps/ajustes/src/main.rs, modelo.rs, paginas2.rs and paginas3.rs. Skip idle builds for settings-only panels, keep live pages polling and preserve changes while editing. Test idle refresh decisions and deferred interaction. Keep S19 partial until live-page refresh costs are measured.

December 13 round six. Address S11 live Shell and AirDrop settings reloads, S09 clipboard image bounds and S14 32-bit helper waits. Files in shell/src are principal.rs, shell.rs, airdrop.rs, copiados.rs, ui.rs and janelas.rs with tests in those modules and comum/src/ajustes.rs as needed. Verify isolated slow reads, concurrent writers, synthetic clipboard formats and delayed helper replies. Run locked tests, workspace check and diff review. No packaging or deployment.

December 13 shutdown continuation. Address D03 in comum/src/nekodrop.rs and shell/src/airdrop.rs. Ensure service quit writes, engine reader waits and caller shutdown share the same deadline. Verify stalled cleanup, worker cancellation and the locked suite without using live peers.

December 13 continuation. Address A03 Notes activation, R16 App Exposé enumeration and layout, R12 glass texture budgets in apps/notas/src/dados.rs, shell/src/missioncontrol.rs and shell/src/backdrop_gpu.rs. Verify with isolated large note folders, synthetic 40-window swipes, alternating texture sizes, affected tests, workspace and diff checks. No shader or visual design edits, packaging or deployment.

December 13. Verify and close the primary G04, A05 and S17 defects where supported. Target shell/src/genio_gpu.rs, apps/terminal/src/main.rs and dialogo/src/lib.rs. Test restore timing and order, Terminal backpressure and stalled input, and modal recovery with isolated fixtures. Run locked affected tests, workspace and 32-bit bridge checks, review diff and reconcile audit counts. No packaging or deployment.

Next continuation covers R13–15, R17 and G01–02 capture and compositor failure handling, plus S14 delayed window corrections. Files are shell/src/fotojanela.rs, genio.rs, genio_gpu.rs, limites.rs and their direct capture callers as needed. Test Shell and shared code, workspace and diff. No packaging or deployment.

Continue with A02 (Contacts, Calendar and Reminders loading and saving), A05 (Terminal input queue and parser bounds) and S17 (Finder modal dialog recovery). Scope includes the four app main.rs files, the Calendar writer in shell/src/assistente.rs, comum/src/app2d.rs and dialogo/src/lib.rs. Check affected packages, workspace, 32-bit bridge and diff. No packaging or deployment.

Status: CLAUDE_DIRECT

Address S09 clipboard safety, S11 settings write failures and D03 shutdown in shell/src/copiados.rs, shell/src/shell.rs, shell/src/airdrop.rs and direct dependencies. Add regression coverage and run locked Shell and shared tests, workspace check and diff check. Preserve the packaged release and host installation.

### December 13, round nine (A02 store merge, S11 settings reads)

This round closes A02 and narrows S11. The count is now 53 of 70 fixed in code (75.7%), 17 partial, two stock-only exclusions.

* A02 fixed in code. Contacts, Calendar and Reminders save through `app2d::write_store`. It takes a per-store named mutex (`Local\WacOS_Store_<file>`, 500 ms, no unlocked fallback), re-reads the file, and keeps records another program added since this one last loaded or saved (record key = type and id). Records this program deleted stay deleted. An added Calendar event (`E`) or contact (`P`) whose id collides with one of ours gets the next free id. Lists, calendars and reminders are referenced by id, so a colliding addition of those loses to ours. The replace stays atomic, so a failed write (disk full, access denied, lock timeout) leaves the previous file and shows the existing save error. When a save kept outside records, the app reloads to show them. The shell assistant's `cria_evento` now reads, appends and writes `calendario.txt` under the same lock. Calendar also reloads on its 30 s timer when the file changed and no field is open, as Reminders already did. Tests `merge_keeps_external_additions_and_honors_local_deletes` and `write_store_preserves_concurrent_addition_and_failed_write_keeps_file`. A real disk-full volume was not tested; the failure path is the same `write_all` error the test drives with a missing folder.
* S11 narrowed. The icon picker no longer calls `espera_ajustes()` (up to 3 s) on the UI thread or reads `ajustes.txt`. It reads the shell's in-memory settings, which already hold queued shell writes and changes the Settings app sends. `espera_ajustes()` is now only called at exit. In the Settings app, `set_setting` no longer reads the file before and after writing. `ajustes::atualizar_lendo` returns the map it wrote under the lock, so each change does one read, one synced write and the shell notification. S11 stays partial: that read and synced write still run on the Settings UI thread for each click, bounded by the 250 ms lock wait and the five rename retries.

Checks ran from `rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target` and `CARGO_BUILD_JOBS=4`: the 20-package `cargo test --locked` suite exited 0 with 313 passed, 0 failed and 4 ignored; `cargo check --locked --workspace --exclude wacos-ferramentas` had 0 errors; `git diff --check` was clean. Not built, deployed or checked live this round.

### December 13, round eight (deploy, live checks, S09, S19, Force Quit)

This round deploys the branch over the Combined Mods Build 69 binaries on the development machine, runs the shell live checks, and closes S09 and S19. The count is now 52 of 70 fixed in code (74.3%), 18 partial, two stock-only exclusions. Commits `024be76`, `291ee64` and `4cb56ee`.

* Deploy. `C:\Projects\wacos-deploy\deploy-b69-repairs.ps1` replaces only binaries already in the install, backs up the first-run originals to `C:\Projects\wacos-deploy\backup-combined-b69`, and `-Restore` puts them back. The first deploy (`c65086c`, 16 files) ran at 02:55. The second (Shell, Settings, Force Quit from `4cb56ee`) ran at 12:30. No new hang dumps or panics were logged after either deploy. The last dump, `travou-001548.dmp`, predates the first deploy. The "gancho falhou ... erro 87" hook line also appears in the pre-deploy log.
* Shell live check, scripted, about 9 h after the first deploy. Over six runs, Genie preparation had a median of about 87 ms (71.5–113.3 ms), against a pre-deploy median of 105.5 ms and a p95 of 185.1 ms. The snapshots took 35–58 ms. A close snapshot took 66.5 ms. Slow glass frames peaked at 37.7 ms, with six over 16.67 ms and one over 33 ms. The traffic lights overlapping tabbed title bars predate this branch (`mj4.rs:529`, `eff248a`).
* CPU over 60 s with the user active, not idle. WacOSShell (three processes) used 13.2 s of CPU (22% of one core) while glass composited the Claude window at about 25 frames per second. That window also got one periodic window photo every 5 s. Explorer used 3.9% and Chrome 3.1%. A clean idle measurement is still open.
* S09 fixed in code. Restore now decodes before opening the clipboard, and `dib_global` writes the DIB header and bottom-up, unpremultiplied rows straight into the locked HGLOBAL instead of building a Vec and copying it. Retries already run on the clipboard worker, and the read side copies at most 40 MiB on the reader thread. One part remains: if Windows rejects every format after `EmptyClipboard`, the clipboard stays empty. Test `restore_dib_is_built_bottom_up_and_unpremultiplied_in_place`.
* S19 fixed in code. `Page::fingerprint` hashes the page title, groups and each row's static fields and live values. On the 2.5 s tick, Settings repaints only when a setting, the theme or dark mode changed, the page has custom-drawn rows (no fingerprint), or the fingerprint differs from the last painted one. The page rebuild itself still runs on each tick for eligible pages. Test `fingerprint_follows_live_values_and_skips_custom_rows`.
* Force Quit (A09 follow-up). The 2 s timer now lists windows on a `forcequit-list` worker, one listing at a time. A result is dropped if a synchronous refresh (startup, mode change, kill) or a mode change came after it. Version-resource file descriptions are cached by path. WacOS app names are filled in on the UI thread, because the translation tables are not thread-safe. Live check, 30 s of WM_NULL pings every 5 ms: replies over 16 ms fell from 11 to 5, and the p99.9 from 37 ms to 15 ms. The roughly 170 ms maximum appeared in both runs and matches machine noise. Test `listing_runs_off_the_ui_thread_and_leaves_wacos_names_to_it`.
* Still unverified by eye: glass appearance on light and dark wallpaper, frame pacing while dragging a window, and the Island countdown across hide and show. The deferral reasons in round seven still apply to R01–02, R09–10, R13–15, R17, R20, R22, G01–02, S11–12, S14, S16, F03 and A02.

Checks ran from `rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target` and `CARGO_BUILD_JOBS=4`.

* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0 with 0 errors and the existing warnings.
* The 20-package `cargo test --locked` suite exited 0 with 305 passed, 0 failed and 4 ignored after S09 and S19. `cargo test --locked -p wacos-forcar` then exited 0 with 1 passed.
* `git diff --check` was clean.

### December 13, round seven (Claude continuation)

Codex stopped mid-round after round six and the S19 follow-up. This round verifies that work, closes S20 and A09 and records why the other 21 partial findings stay open. The current count is 50 of 70 fixed in code (71.4%), 20 partial, two stock-only exclusions. No packaging, deployment or commit.

* Round six and S19 follow-up verified. The baseline 20-package suite exited 0 with 300 passed, 0 failed and 4 ignored, including the two new Settings tests.
* S20 fixed. In `shell/src/ilha.rs` a running countdown arms TM_TICK through `countdown_interval`. It ticks every 250 ms while the Island is shown. While hidden it wakes once at the deadline plus 5 ms. `COUNTDOWN_MS` replaces the boolean so a show or hide re-arms the timer only when the period changes. After a hide, the first 250 ms tick re-arms for the remaining time, and an early wake re-arms again. Equalizer re-arming was already fixed in round six. Hover timers are on demand only. Test `hidden_countdown_wakes_once_at_deadline`.
* A09 fixed. Activity Monitor now samples on a `monitor-sample` worker thread. That covers process enumeration through NtQuerySystemInformation, new-process identification and account lookup, connection tables, PDH GPU counters and GetIfTable2. The UI timer only asks for a sample while the window is visible, and at most one runs at a time. The worker posts `WM_SAMPLE` with a snapshot. The snapshot leaves out the 1 MiB buffer, the PDH handles and the account cache, and the UI swaps it in. The two startup samples and `--foto` still run synchronously before the window is shown. Force Quit was already limited in round five: no polling while hidden, and the process snapshot only in memory mode. Tests `snapshot_keeps_visible_data_and_drops_worker_state` and `collector_can_move_to_the_worker`. Timing on a busy system is still unmeasured.
* A09 live check (December 13). The release builds from 72e020c and 9f9f9e9 were run side by side on the development machine. A script sent WM_NULL to the Activity Monitor window every 5 ms for 30 s while 150 extra processes ran and 20 short-lived processes started each second. Over three runs, the slowest reply fell from 98-794 ms to 57-90 ms. Replies over 50 ms fell from 5-12 per run to 1-3, and replies over 16 ms from 18-24 to 10-11. At idle, both builds stayed under about 30 ms apart from one 114 ms outlier on the new build that did not repeat. The remaining 30-90 ms replies under load come from building rows and painting on the UI thread. The shell visual checks (Genie, glass, frame pacing, Island countdown) need this branch's shell installed over the Combined Mods Build 69 binaries now on this machine, so they are still open.
* S19 small cost. On each 2.5 s tick, the Settings T_REFRESH no longer clones the whole `Page` to decide whether to rebuild. It reads the title and the idle callback in place. Behavior is unchanged. S19 stays partial until live-page refresh costs are measured.
* Deferred, with reasons:
  * R01, R09–10, R13–15, R17, R20 and G01–02 change capture, compositor, frame pacing or GPU memory. The audit and AGENTS.md require M01–M04 traces, light and dark wallpaper checks and a window drag before changing them.
  * R02 and R22 have their code defects fixed. Only full-rate callbacks and cadence under refresh-rate changes still need a live measurement.
  * S12 and S16 have mitigations already in place: a 5 s handle-sweep throttle and hidden-window timer gating. They still need measurement.
  * S09 still has the expensive large clipboard copies. Windows can still reject a format after emptying the clipboard. Fixing this means restructuring the restore path, so it needs a live clipboard test.
  * S11 still needs a concurrent-writer test on a slow volume.
  * S14 still needs a review of the 32-bit helper path against a deliberately unresponsive window.
  * F03 needs a 100k-entry and burst-edit measurement before the listing model changes.
  * A02 still needs tests of simultaneous edits from several programs and of disk-full handling.
* Outside the audit, the staged Settings navigation flag `navegacao::CHAVE` defaults to on. This was the deliberate `1a6eed5` package decision, but it is an exception to the rule that new features are opt-in.

Checks ran from `rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target` and `CARGO_BUILD_JOBS=4`.

* `cargo test --locked -p wacos-shell countdown` exited 0 with 1 passed.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0 with 0 errors and the existing warnings.
* The 20-package `cargo test --locked` suite listed under round five exited 0 with 301 passed, 0 failed and 4 ignored.
* Visual checks before packaging: Island countdown shown, hidden for over a minute and shown again. It should keep the correct remaining time and fire on time while hidden.

### December 13, Pass 2, round five

Source review closes A03, R12, R16 and D03. The current count is 48 of 70 fixed in code (68.6%), with 22 partial findings, two stock-only exclusions and nine separate measurements. This supersedes earlier round totals. No packaging or deployment.

* A03. Notes now uses timestamps returned during Windows directory enumeration alongside its ID index. An incomplete scan no longer causes removal from memory. Open and dirty notes survive external deletions. An isolated directory of 5,000 notes took 24.63 ms and 21.14 ms for unchanged sync in two debug runs. This still runs synchronously. Large slow folders can still delay activation.
* R16. App Exposé builds candidate order and groups windows in one z-order traversal. Only current-desktop windows nominate apps. A selected app keeps its other-desktop windows. Layout reuses two row buffers. A synthetic test covers both wrap directions, a change of monitor and 40 windows. 100 layouts with cached frames took 46.64 ms in one debug run. This excludes native window enumeration and rendering.
* R12. The two D2D fallback caches already evict individual entries at 32 MiB each. Each of three BGRA intermediate textures now has a 40 MiB limit. Over-budget panels use the D2D path for that draw. A 200-resize test alternates 4K portrait and landscape requests and checks shrinking. Limits exclude temporary overlap during replacement and driver overhead. No shader changes.
* D03. The service quit worker owns the write until cancellation completes. Engine reader and quit waits share one deadline and avoid a late blocking join. Expired budgets skip extra quit writes. Tests cover a stalled worker and a service reader released after the deadline. The UI budget remains 150 ms. Worker cleanup can continue after the UI returns.

Checks ran from `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS/rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target` and `CARGO_BUILD_JOBS=2`.

* `cargo test --locked -p wacos-notas -- --nocapture` exited 0 with 4 passed.
* `cargo test --locked -p wacos-shell -p wacos-notas -- --nocapture` exited 0 with 162 passed. The existing Run dialog suggestion test took over 60 seconds and passed.
* `cargo test --locked -p wacos-comum -p wacos-shell shutdown` exited 0 with 2 passed.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0 with warnings. The packaging helper needs external release inputs.
* `git status --short --branch` and `git -c core.safecrlf=false diff --check` exited 0. The five planned modules changed in this round. Earlier repair work remains in the checkout.
* `cargo test --locked -p wacos-shell -p wacos-comum -p wacos-janelas -p wacos-dialogo -p wacos-setup -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-safari -p wacos-terminal -p wacos-timemachine` exited 0 with 292 passed, 0 failed and 4 ignored (Bluetooth toggle, fixed drive scan and two Everything searches). All five added tests passed. A script also counted the ID ranges below and verified 48 fixed, 22 partial and two stock-only, 72 distinct IDs.
* Live desktop swipes, GPU memory measurements, Bluetooth and peer transfers, and sustained workloads remain unverified. These checks need live devices or an interactive WacOS session.

### December 13 Pass 2 findings

The source audit now counts 44 of 70 fixed (62.9%), 26 partial, two stock-only exclusions and nine separate measurements. This update supersedes earlier classifications and the earlier description of Retry/Cancel. No release build, package, deployment or live desktop changes.

* A05. Terminal bounds the queue, retries failed posts and sends input through a bounded writer. Output now yields after 16 KiB or a 3 ms target checked every 128 bytes. A slow parser operation can exceed the target. Continuation uses a low-priority timer, with the current chunk completed if timer allocation fails. The waiter and window share ownership of the child handle. Console teardown leaves the UI thread. Tests cover ordering across a saturated 256 KiB queue and input rejection while a real Windows pipe is stalled. An interactive ConPTY session under sustained load is still a live check.
* S17. The optional Finder bridge now cancels after 30 seconds continuously without a responsive visible picker instead of entering another blocking dialog. Responsive pickers have no deadline. The guard restores the original owner state and releases handles. Tests use hidden windows and events to cover a simulated stall, disabled owners, failed waits, quit propagation, owner destruction and Close. A stalled external process may survive a close request. Actual integration inside a host application remains untested.
* G04. The earlier alternate GPU changes use a fixed-size mesh, scale duration by animation speed and raise only on the first restore crossing. The production timing decision now has a regression test for repeated and skipped frames at three speeds. This closes the code finding by verification. Actual frame times and z-order remain live checks.

All checks below ran in `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS/rust-teste`. Cargo used `CARGO_TARGET_DIR=C:/Projects/wacos-build-target` and `CARGO_BUILD_JOBS=2`.

* `cargo test --locked -p wacos-terminal -p wacos-shell` exited 0 with 160 passed. `cargo test --locked -p wacos-dialogo` exited 0 with 4 passed. After adding two more cases, `cargo test --locked -p wacos-terminal -p wacos-dialogo` exited 0 with 10 passed (log b69-dec13b.log). No failures or skips in these runs.
* `cargo check --locked -p wacos-dialogo --target i686-pc-windows-msvc` and `cargo check --locked --workspace --exclude wacos-ferramentas` both exited 0. Workspace warnings remain. The packaging helper needs external binaries.
* `git status --short --branch` and `git -c core.safecrlf=false diff --check` exited 0. The three planned Rust modules changed in this round. Earlier uncommitted repairs remain.
* `cargo test --locked -p wacos-shell -p wacos-comum -p wacos-janelas -p wacos-dialogo -p wacos-setup -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-safari -p wacos-terminal -p wacos-timemachine` exited 0 with 287 passed, 0 failed and 4 ignored. The ignored tests need a Bluetooth device toggle, a fixed drive scan and two Everything index queries.
* Repeated test runs below. The first script exited 1 after 20 successful dialog rounds when PowerShell closed the GUI Terminal test output pipe (Windows error 232). The second script waited explicitly and exited 0 for 20 rounds per binary, 200 test executions. These repetitions do not add unique tests.

<details>
<summary>Repeat commands</summary>

```powershell
$bins = Select-String "$env:TEMP/b69-dec13b.log" -Pattern 'Running unittests .*\((.*\.exe)\)' | ForEach-Object { $_.Matches[0].Groups[1].Value }
if ($bins.Count -ne 2) { throw 'missing test binary' }
foreach ($bin in $bins) {
  foreach ($round in 1..20) {
    $output = & $bin
    if ($LASTEXITCODE -ne 0 -or !($output -match 'test result: ok. 5 passed')) { $output; throw "failed round $round" }
  }
  "$bin passed 20 rounds"
}

$bins = Select-String "$env:TEMP/b69-dec13b.log" -Pattern 'Running unittests .*\((.*\.exe)\)' | ForEach-Object { $_.Matches[0].Groups[1].Value }
if ($bins.Count -ne 2) { throw 'missing test binary' }
foreach ($bin in $bins) {
  foreach ($round in 1..20) {
    $file = "$env:TEMP/b69-repeat-$PID.log"
    $proc = Start-Process -FilePath $bin -Wait -PassThru -WindowStyle Hidden -RedirectStandardOutput $file
    $output = Get-Content $file
    if ($proc.ExitCode -ne 0 -or !($output -match 'test result: ok. 5 passed')) { $output; throw "failed round $round" }
  }
  "$bin passed 20 rounds"
}
```

</details>

### Capture, Genie and window stability before Pass 2

* R13–15 and R17. Capture workers own and close their sessions on cancellation. Overlapping batches share eight slots and a 256 MiB estimate for two-buffer Windows Graphics Capture pools. The CPU path rejects captures over 128 MiB per image and checks allocation, cropping and GDI failures. A slow driver can still hold a slot. These limits exclude driver overhead, other surfaces and copies.
* G01–02. Genie estimates a separate 256 MiB target budget. Large overlays can drop multisampling or use the existing fallback. Guard and release timer failures now have immediate recovery paths. Compositor results use bounded per-transition channels and timer IDs include the transition generation. Failed visual setup or overlay positioning falls back or ends the transition.
* S14. Delayed window corrections check the owning thread. Slide workers recheck the window rectangle before moving and stop on a new drag or limiter shutdown. Up to eight slide workers can run at once. Excess corrections use asynchronous positioning. Due checks merge across timer wraparound and the queue is capped at 512. The 32-bit helper path still needs review.
* Keep the original audit classifications pending live checks. Exercise interrupted minimize/restore, multi-monitor capture under memory pressure, device loss, dragging during correction, disabling and re-enabling limits, and sustained session teardown before treating these findings as closed. No release packaging or deployment.

#### Capture verification

Run from `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS/rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target` and two Cargo jobs for the integrated checks. The initial `cargo test --locked -p wacos-shell -p wacos-comum` exited 0 with 196 passed, 0 failed and 1 ignored before the final timer and bounds changes.

* `cargo test --locked -p wacos-shell -p wacos-comum -p wacos-janelas -p wacos-dialogo -p wacos-setup -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-safari -p wacos-terminal -p wacos-timemachine` exited 0 with 281 passed, 0 failed, 4 ignored. The ignored cases require a real Bluetooth device toggle, fixed-drive scan or Everything index and fixture. Five added tests cover capture lifetimes, frame validation, GPU target budgets, timer identities and delayed corrections.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0 with warnings. The packaging helper requires release binaries.
* `git status --short --branch` and `git -c core.safecrlf=false diff --check` exited 0. The repair branch retains earlier work. This continuation edits only the four planned Shell modules and the repair report.
* `cargo build --locked -p wacos-shell` exited 0 with 12 warnings. The following isolated offscreen script exited 0. Both processes exited 0 and produced distinct 1440x900 PNGs with 3507 and 3078 sampled colors. These are static rendering checks only.

```powershell
$ErrorActionPreference='Stop'
$root = "$env:TEMP/b69-bounds-$PID"
$env:APPDATA = "$root/profile"
$env:LOCALAPPDATA = "$root/local"
New-Item -ItemType Directory -Force -Path $root,$env:APPDATA,$env:LOCALAPPDATA | Out-Null
Add-Type -AssemblyName System.Drawing
foreach ($mode in 'claro','escuro') {
  $wall=if($mode -eq 'claro'){'img0'}else{'img19'}
  $out="$root/$mode.png"
  $proc=Start-Process -FilePath 'C:/Projects/wacos-build-target/debug/WacOSShell.exe' -ArgumentList @("--foto=$out",'--tema=tahoe','--exemplo',"--$mode","--papel=C:/Windows/Web/Wallpaper/Windows/$wall.jpg",'--painel=missioncontrol','--tamanho=1440x900','--escala=1','--medir=3') -PassThru -WindowStyle Hidden
  if (!$proc.WaitForExit(60000) -or $proc.ExitCode -ne 0) {throw "$mode failed or timed out"}
  $image = [System.Drawing.Bitmap]::FromFile($out)
  try {
    $colors = [System.Collections.Generic.HashSet[int]]::new()
    for ($y=0; $y -lt $image.Height; $y+=13) {
      for ($x=0; $x -lt $image.Width; $x+=13) { $null=$colors.Add($image.GetPixel($x,$y).ToArgb()) }
    }
    if ($colors.Count -lt 20 -or $image.Width -ne 1440 -or $image.Height -ne 900) {throw "$mode invalid image"}
    "$out exit $($proc.ExitCode) $($image.Width)x$($image.Height) $($colors.Count) sampled colors"
  } finally {$image.Dispose()}
}
if ((Get-FileHash "$root/claro.png").Hash -eq (Get-FileHash "$root/escuro.png").Hash) {throw 'duplicate renders'}
```

### Additional stability work before packaging

* A02. Contacts, Calendar and Reminders validate encoding and record structure before replacing loaded data. A missing store can be created on launch. An inaccessible or malformed store stops startup with an error. Failed Reminders saves prevent timer reloads. Shell Calendar additions preserve an unreadable store and use atomic file replacement. Simultaneous edits from multiple programs and whole-file rewrites still need testing.
* A05. Terminal clamps restored cursors after resizing and limits scroll and insert counts to the active region. It discards overlong control sequences and caps queued and in-flight input at 8 MiB. A rejected paste flashes the window. Exit notifications retry if posting fails. Sustained ConPTY traffic and a stalled interactive child remain live checks.
* S17. The optional Open/Save bridge launches its own Finder picker so the monitored thread owns the window. It checks once a second, allows a responsive picker to stay open and offers Retry or Cancel after 30 seconds without a responsive visible window. Cancellation requests a normal close and restores the owner. A hung picker may survive, and bypassing the warm reserve may increase opening time. Test with a disposable host and a stalled picker before shipping.

These findings remain partial. No additional release package or deployment. Ten new regression tests in this continuation.

Checks from `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS/rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target`

* `cargo test --locked -p wacos-comum -p wacos-shell -p wacos-terminal -p wacos-dialogo -p wacos-calendario -p wacos-contatos -p wacos-lembretes` initially exited 101 after 42 passes, one failure and one ignored test. The directory fixture could appear absent. Added the existence check and exclusive lock fixture. Both repeat runs exited 0 with 207 passes, zero failures and one ignored live Bluetooth toggle.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0 with warnings. Packaging-only external inputs remain excluded.
* `cargo check --locked -p wacos-dialogo --target i686-pc-windows-msvc` exited 0.
* `cargo build --locked -p wacos-contatos -p wacos-calendario -p wacos-lembretes -p wacos-terminal` exited 0 with warnings.
* `git status --short --branch` and `git -c core.safecrlf=false diff --check` exited 0.
* Offscreen PowerShell checks exited 0 with four nonblank PNGs. SHA-256 values for all three isolated fixtures were unchanged. Terminal used its sample session. No live shell or user database was opened.

<details>
<summary>Offscreen commands</summary>

```powershell
$ErrorActionPreference='Stop'
$root=Join-Path $env:TEMP "wacos-pass2b-$PID"
$env:APPDATA="$root/profile"
$env:LOCALAPPDATA="$root/local"
New-Item -ItemType Directory -Path $root,$env:APPDATA,$env:LOCALAPPDATA | Out-Null
Add-Type -AssemblyName System.Drawing
$rows=@{
 Contacts="P`t1`tExample`tStudio`t`t`t`t`tTest"
 Calendar="S`tsemana`t1`nC`t1`tSample`t0`t1`nE`t2`t28900000`t28900060`t0`tSample`t0`t`t1"
 Reminders="L`t1`tSample`t0`nR`t2`t1`t0`t0`tTest`tNote`t0`t0`t0"
 Terminal=''
}
foreach($name in $rows.Keys){
 $path="$root/$name.txt"; $png="$root/$name.png"
 $params=@('--foto',$png)
 if($name -ne 'Terminal'){
  Set-Content -LiteralPath $path -Encoding utf8BOM -Value $rows[$name]
  $hash=(Get-FileHash $path).Hash
  $params+=@('--dados',$path)
 }
 $proc=Start-Process -FilePath "C:/Projects/wacos-build-target/debug/WacOS$name.exe" -WindowStyle Hidden -ArgumentList $params -PassThru
 if(!$proc.WaitForExit(30000) -or $proc.ExitCode -ne 0){throw "$name failed $($proc.ExitCode)"}
 if($name -ne 'Terminal' -and (Get-FileHash $path).Hash -ne $hash){throw "$name changed fixture"}
 $img=[System.Drawing.Bitmap]::FromFile($png)
 try{
 $colors=[System.Collections.Generic.HashSet[int]]::new()
 for($x=0;$x -lt $img.Width;$x+=17){for($y=0;$y -lt $img.Height;$y+=17){$null=$colors.Add($img.GetPixel($x,$y).ToArgb())}}
 if($colors.Count -lt 10){throw "$name blank"}
 "$name $($proc.ExitCode) $($img.Width)x$($img.Height) $($colors.Count) colors"
 }finally{$img.Dispose()}
}
```

</details>

### Source results after packaging

* S09 in `shell/src/copiados.rs` now rejects stale pastes and unreadable privacy flags, discards stale loads and previews after clearing, limits index reads, serializes index saves and coalesces image restores. Large clipboard copies remain expensive. Windows can still reject a format after emptying the clipboard.
* S11 in `shell/src/shell.rs` now retains failed changes, merges newer edits and retries with backoff. Persistent disk errors can outlast the three-second exit wait. The separate Settings UI can still perform synchronous I/O.
* D03 in `comum/src/nekodrop.rs`, `shell/src/airdrop.rs` and `shell/src/airdrop_lan.rs` now passes a common shutdown deadline to the engines and service pipe. Pipe writes use cancellable overlapped I/O. The UI wait is bounded. Lock acquisition, cancellation drain and cleanup on worker threads can still finish later.

The three IDs remain partial pending live verification. The earlier package counts below describe the previous transfer build.

From `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS/rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target`

* `cargo test --locked -p wacos-shell -p wacos-comum` exited 0 twice. First 189 passed, then 190 passed including six new regression tests, zero failed, one ignored (live Bluetooth device toggle).
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0 with warnings. Packaging inputs for the excluded crate are external.
* `git -c core.safecrlf=false diff --check` initially reported mixed line endings on edited shell.rs lines and exited 0 after correction. `git status --short --branch` exited 0 on fix/b69-repairs.

No release build, transfer update, deployment or live device tests in this source pass. Live checks for a disposable installation include changing clipboard content while holding a shortcut, saving during a temporary file lock, and quitting with stalled sharing peers.

## Follow-up requested for Combined Mods build 69

Integrate the staged Settings source from 1a6eed5 with the repaired da8683a source. Build Unica release binaries and DLLs for the affected shipping apps. Update D:/BE14G5 Transfer/combined-mods-b69 binaries, README and installer after backup. Preserve the updater, host installation and other worktrees. Verify hashes, resources, upgrade and repeat installation on disposable trees, plus integrated tests. The original repair record below predates packaging.

Status: CLAUDE_DIRECT
Worktree: wacos-b69-repairs/WacOS under the Codex worktrees directory

Goal: address C:/Projects/docs/WACOS-B69-AUDIT.md on da8683a without touching the installed or transfer copies.
Scope: audit R01–R22, S01–S20, G01–G04, D01–D06, F01–F07 and A01–A11 where applicable. M01–M09 are measurements. Stock F08/F09 already have alternate implementations here.
Files to touch: audited modules in rust-teste/shell/src, comum/src, apps/*/src, janelas/src and dialogo/src plus direct dependencies and regression tests. Exclude unrelated changes, package upgrades, releases and deployment.
Steps: repair concrete failure paths, bound work and resource lifetimes, preserve visual behavior, verify changes and log remaining risks.
Verification: from rust-teste run affected Cargo tests and workspace check excluding wacos-ferramentas. From root run git diff --check. Follow-up live checks on disposable install: light and dark wallpaper, drag across displays, repeated minimize/restore and Mission Control with timing capture.

## Packaging results, December 12, 2026

Updated `D:/BE14G5 Transfer/combined-mods-b69`. Original package backup at `D:/BE14G5 Transfer/combined-mods-b69-backups/before-repairs-1797111478744` passed all nine original hashes. The local repair worktree includes Settings from 1a6eed5 with the refresh guard. The separate feature checkout and installed WacOS were left untouched. No push or host deployment.

All commands below ran from `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS/rust-teste` unless specified. The temporary script directory was `C:/Users/bolua/AppData/Local/Temp/wacos69review-32028`.

* From the worktree root, `git status --short --branch`, `git apply --check 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/settings.patch'`, `git apply 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/settings.patch'` and `rustup target add i686-pc-windows-msvc` exited 0. The patch was generated by `git diff --binary --output="C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/settings.patch" HEAD 1a6eed5 -- rust-teste/apps/ajustes`. A preliminary PowerShell command with brace expansion failed to parse before any edits. The corrected command used the directory path.
* `git -c core.safecrlf=false diff --check` exited 0.
* `cargo test --locked -p wacos-shell -p wacos-comum -p wacos-janelas -p wacos-dialogo -p wacos-setup -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-safari -p wacos-terminal -p wacos-timemachine` exited 0 with 260 passed, 0 failed and the same four live tests ignored. Used CARGO_TARGET_DIR=C:/Projects/wacos-build-target and CARGO_BUILD_JOBS=2.
* The first resource preparation exited 1 on DialogoMac.rc. PowerShell 7 needed SDK include arguments without embedded quotes. Used the resource and environment setup from build-rust.ps1 -Unica with that adjustment in memory, no build script edits. The successful command body is saved temporarily in relcmd.ps1. Generated 32 resources and ran these commands, each exit 0 with warnings in the release build.

```powershell
cargo build --release --locked -p wacos-shell -p wacos-comum -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-terminal -p wacos-timemachine
cargo build --locked --profile dll -p wacos-janelas -p wacos-dialogo
cargo build --locked --profile dll --target i686-pc-windows-msvc -p wacos-janelas -p wacos-dialogo
```

* Ran the offscreen script below against target-unica/release using release-smoke instead of smoke and --medir=3. Also ran `WacOSSettings.exe --foto C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/release-smoke/settings --pagina=trackpad --tema=tahoe`. All 11 renders exited 0. Spotlight scene reconstruction medians remained 1110.87 and 1195.41 ms. No live latency or endurance claim.
* `& 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/make.ps1'`, `& 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/verify.ps1'` and `& 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/publish-local.ps1'` exited 0. All 15 EXEs and four DLLs had descriptions and expected PE architectures. Verified 25 final SHA-256 entries. Installer upgrade, backup and repeat checks passed for 19 existing files and for just three. Missing optional files stayed absent. Verification used `powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$pkg/mod-install.ps1" -WacOSRoot $root -NoRestart` with pkg set to candidate then the transfer directory, and root set to the temporary test-install-all and test-install-core folders.
* No Setup replacement (S18), Safari (A08), updater or legacy C++ build. This is an overlay for shipping Unica apps. The optional dialog libraries update only when installed. Close apps first and restart Windows afterward for in-use libraries. No live restart test.

## Repair record, December 12, 2026

Branch `fix/b69-repairs` starts at `da8683a`. The working changes cover 64 Rust files. This is the Combined Mods source corresponding to the audited Shell and Finder. Installed Settings and staged Settings were separate revisions. No release, installation, transfer copy or upstream branch changed.

### What changed and what remains

IDs refer to [the audit](C:/Projects/docs/WACOS-B69-AUDIT.md). These are source changes. Even a passing test does not establish the absence of other failures.

| Findings | Changes | Remaining exposure |
|---|---|---|
| R01–03, R12 | Coalesced background updates, wired DWM capture rate limit to `MinUpdateInterval` (R02), retained topology signals, paced capture and bounded caches | Window discovery and fallback composition (R01) still run on UI thread. |
| R04–08, R11 | Checked resize, draw and presentation failures, invalidated stale device resources, released clock and geometry ownership, handled failed waits and posts | Exercise real device removal, sleep, display changes and long uptime. |
| R09–10, R21–22 | Slept throttled frame clocks before `DwmFlush` (R09), shared UI-thread timer-yield cooldown across clocks (R10), finite animation settings, refresh diagnostics, `WM_DISPLAYCHANGE` period invalidation and clamped stutter thresholds (R22) | Measure variable refresh and mixed-display transitions on hardware. |
| R13–14, G01–04 | Moved Genie capture (`genio-capture`), strip/curve math (`compute_strip_plans`), and `DwmFlush` hide-cap handoff (`genio-hide-cap`) off the UI thread with flat-segment Hermite coalescing in `genio.rs` and `genio_gpu.rs` (R13); released scale-mode level-0 buffer early and aborted stale 4K media work inside row loops (R14); cached and prewarmed compiled HLSL bytecode without latching transient compile failures (G01); handled animation failures and stale workers; added GPU bounds, speed handling and recovery | Multi-4K MSAA VRAM sizing (G02) remains hardware-bound. |
| R15–17, R20 | Limited concurrent preview work, bounded GPU `grab(24)` + `<16 ms` CPU fallback, and moved Mission Control `comp_settle` `DwmFlush` off the UI thread (R15); shared combined preview cache byte budget across spaces/apps on mixed-DPI displays (R20); backed off `ampliar` 45/60/75 ms readiness polling, moved `second_photo` `DwmFlush` off UI thread, and removed blocking `DwmFlush` on `start`/`fechar` (R17) | Live dual-display/4K capture behavior should be spot-checked by eye. |
| R18–19 | Reset Dock idle timing, reduced hover work and replaced blocking Stage restoration with timed retries and recovery state | Test interrupted shutdown and repeated enable/disable with real windows. |
| S01–05 | Drained cancelled watches, validated index records, scheduled maintenance, coalesced queries, limited ranking and checked process identity | Exercise large indexes, drive removal and process churn. |
| S06–10 | Synchronized hook state, guarded gesture suppression and restoration, handled wheel delivery failure, prepared clipboard data before clearing, built the restore image in place and checked date syntax | Device and large clipboard behavior need live checks. If Windows rejects every format after clearing, the clipboard stays empty. |
| S11–16 | Handled async coalesced Settings writes with retry backoff, pending overlay and shutdown flush (S11), bounded 32-bit helper cooldown and 50 ms per-window undo caps (S14), pruned >1,024 window handle cache outside lock and debounced periodic refresh (S12), skipped hidden/iconic title sampling and backed off steady/light-corner timers (S16), removed icon picker wait, reduced redraw churn, cached message IDs, moved bounds work off caller, and removed menu sleeps | All primary Shell/DLL audit items addressed in code; monitor live CPU under multi-window churn. |
| S17–20 | Handled dialog failure and quit, checked setup deadlines, skipped hidden Settings work, repainted visible Settings only on change and separated Island timers and messages | A hung modal peer can still delay the caller. Visible Settings still rebuilds eligible pages every 2.5 s. Timed-out children may continue. |
| D01–06 | Consumed supervisor flags, bounded pipe waits, narrowed locking, serialized history saves, propagated cancellation during compression and used elapsed radar time | Test actual transfers, unavailable peers and shutdown under load. |
| F01–07 | Guarded navigation fallback, handled worker failures, off-thread single-sort streaming + O(n + k log k) sorted merges for watch patches and search batches (F03), repaired watcher retries and debounce, isolated shared watcher tests, rejected stale tags and bounded preview and thumbnail work | Stress large folders and network paths live. F08–09 concern stock only. |
| A01–03 | Protected unsaved edits, merged concurrent store writers under a lock and reduced Notes activation work | Whole-store writes can still be expensive. |
| A04–08 | Bounded Photos, Terminal and GIF work, added package worker deadlines and removed Safari background copies | Saturated Terminal input can be rejected with feedback. Check long sessions and large media. |
| A09–11 | Cached account lookups, reduced hidden polling, Monitor and Force Quit listing on worker threads, cached Force Quit names, moved history and capture waits off the UI | Activity Monitor and Force Quit still build rows and paint on the UI thread. |

### Audit count by finding

This is a conservative code review classification. Count each ID once. A code fix addresses the primary reported defect. Partial includes mitigations, unresolved parts of a finding or insufficient evidence to call the issue fixed. Neither classification certifies live performance.

| Group | Fixed in code (68) | Partial (2) | Stock only (2) |
|---|---|---|---|
| Rendering | R02–22 | R01 | |
| Alternate GPU | G01, G03–04 | G02 | |
| Shell | S01–20 | | |
| Sharing | D01–06 | | |
| Finder | F01–07 | | F08–09 |
| Apps | A01–11 | | |

### Stability closure follow-up (Build 70)

Closed S14 (`shell/src/janelas.rs`), S11 (`apps/ajustes/src/main.rs`), and F03 (`apps/finder/src/{base,listing,pasta,busca}.rs`):

* `cargo test --locked --no-fail-fast -p wacos-shell -p wacos-ajustes -p wacos-finder -p wacos-comum` (followed by `cargo test --locked -p wacos-ajustes` after adding early `st.shutdown` exit on retry error) exited 0: 331 passed (`wacos-shell`: 199, `wacos-ajustes`: 31 + 1 ignored, `wacos-finder`: 42 + 2 ignored, `wacos-comum`: 59 + 1 ignored), 0 failed.
* `cargo test --locked -p wacos-finder benchmark_100k_entries_and_burst_patches -- --nocapture` exited 0: `F03 bench: 100k initial sort=750ms, 20x50 burst merge=1538ms (len=100000)`.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0.

Closed S12 (`shell/src/{apps,principal}.rs`), S16 (`janelas/src/{mj3,mj5}.rs`), R02 (`shell/src/backdrop_rg.rs`), R09/R10 (`shell/src/ui.rs`), R14 (`shell/src/genio.rs`), R20 (`shell/src/espaco_slide.rs`), and R22 (`shell/src/{desempenho,menubar,backdrop_rg}.rs`), bringing fixed code findings to **64/70** (`6` hardware-bound partials, `2` stock-only):

* `cargo test --locked --no-fail-fast -p wacos-shell -p wacos-janelas -p wacos-comum` exited 0: 271 passed (`wacos-shell`: 207, `wacos-janelas`: 5, `wacos-comum`: 59 + 1 ignored), 0 failed.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0.

Closed R13 (`shell/src/{genio,genio_gpu}.rs`), bringing fixed code findings to **65/70** (`5` hardware-bound partials, `2` stock-only):

* `cargo test --locked --no-fail-fast -p wacos-shell -p wacos-comum` exited 0: 271 passed (`wacos-shell`: 212, `wacos-comum`: 59 + 1 ignored), 0 failed.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0.
* Unica release `WacOSShell.exe` (`CDB6B0C67AC78D5995F9B087585BAFAA0E8EA71E6AF29BC0B99DB970D98F617D`) and `seven-smoke.ps1` (6 Golden Gate/Tahoe PNGs) exited 0.

Closed G01 (`shell/src/{genio_gpu,genio}.rs`), R17 (`shell/src/ampliar.rs`), and R15 (`shell/src/missioncontrol.rs`), bringing fixed code findings to **68/70** (`2` hardware-bound partials: `R01, G02`; `2` stock-only: `F08–09`):

* `cargo test --locked --no-fail-fast -p wacos-shell -p wacos-comum` exited 0: 277 passed (`wacos-shell`: 218, `wacos-comum`: 59 + 1 ignored), 0 failed.
* `cargo check --locked --workspace --exclude wacos-ferramentas` exited 0.
* Unica release `WacOSShell.exe` (`0925D0B9875EFB856BB584EB06158B901272E7FAA5A93142C5E4CE580A3B1001`) and `seven-smoke.ps1` (6 Golden Gate/Tahoe PNGs) exited 0.

### Verification

Working directory `C:/Users/bolua/.codex/worktrees/wacos-b69-repairs/WacOS`. Both `git status --short --branch` and `git -c core.safecrlf=false diff --check` exited 0. Only the planned source areas and this new plan were changed.

Cargo checks ran in the same worktree under `rust-teste` with `CARGO_TARGET_DIR=C:/Projects/wacos-build-target`.

```powershell
cargo test --locked -p wacos-shell -p wacos-comum -p wacos-janelas -p wacos-dialogo -p wacos-setup -p wacos-ajustes -p wacos-appstore -p wacos-calendario -p wacos-captura -p wacos-contatos -p wacos-finder -p wacos-forcar -p wacos-fotos -p wacos-lembretes -p wacos-monitor -p wacos-notas -p wacos-preview -p wacos-safari -p wacos-terminal -p wacos-timemachine
cargo check --locked --workspace --exclude wacos-ferramentas
cargo build --locked -p wacos-shell -p wacos-finder
```

Earlier diagnostic runs in the same directory, superseded by the combined run

* `cargo check --locked -p wacos-shell -p wacos-dialogo -p wacos-setup -p wacos-ajustes --tests` exited 101 on a broken comment in shell.rs. Corrected the split line.
* `cargo check --locked -p wacos-shell --tests` and `cargo test --locked -p wacos-shell -p wacos-comum` exited 101 on that issue and then 0. The latter passed 183 with one ignored.
* `cargo test --locked -p wacos-finder -p wacos-notas -p wacos-calendario -p wacos-contatos -p wacos-lembretes -p wacos-safari` exited 101 for missing test Debug support in Notes. Added it under test configuration.
* `cargo test --locked -p wacos-finder watch::tests::` exited 0 six times with two passes each. `cargo test --locked -p wacos-finder -- --nocapture` exited 101 with 31 passed, one failed and two ignored. Two combined runs also exited 101 with “expected create patch”. A parallel search test stopped the shared watcher. Both tests now use the same lock. Subsequent combined runs exited 0 with 255 then 256 passes as coverage increased.

Final results in the order above

1. Exit 0 across 20 selected packages. 256 passed, 0 failed and 4 ignored. The skipped cases read fixed drives, toggle a live Bluetooth device or require a running Everything index and fixture (two searches).
2. Exit 0 with compiler warnings. Excluded wacos-ferramentas because its packaging inputs are external binaries.
3. Exit 0 with warnings. Debug Shell and Finder only. Release packaging, legacy C++ builds and live shell replacement were outside scope.

### Offscreen checks

From the same rust-teste directory, `& 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/smoke.ps1'` used isolated temporary APPDATA and LOCALAPPDATA. The script is reproduced below because the temporary directory may be removed. The first pass exited 0 with ten fresh nonblank PNGs, but Mission Control ignored the chosen wallpaper and cleared its scene before repaint timing. Discard its initial measurements. The corrected version retains the scene through the measurement loop, reuses the wallpaper bitmap and releases it after the last draw.

Rerun exited 0. All ten PNGs had distinct hashes, 1440×900 for Shell and 2120×1360 for Finder. The automated checks cover freshness, decoding and sampled color diversity. They cannot establish visual fidelity.

Eight samples per panel in milliseconds, light / dark

| Panel | Full scene median | Repaint median |
|---|---:|---:|
| Control Center | 74.97 / 78.52 | 7.63 / 6.48 |
| Mission Control | 19.97 / 19.09 | 1.25 / 1.61 |
| Spotlight Apps | 1089.01 / 1241.50 | 10.18 / 8.84 |
| Island timer | 54.20 / 43.42 | unavailable |

Spotlight full scene reconstruction remains expensive in this harness. One light sample took 5991.25 ms. Profile app discovery and icon loading separately in release mode before attributing it to live opening. M01–09 remain baseline observations. These debug draws include synthetic setup and Direct2D flush, with no live input or presentation. No before/after release comparison was performed.

On a disposable desktop, compare the original and candidate with the same windows, display refresh, wallpaper and power mode. Measure input to first presented frame, frame intervals and resource growth during repeated minimize/restore, drag across monitors, Mission Control and rapid search. Repeat after sleep and display reconnection.

<details>
<summary>PowerShell smoke script and hash check</summary>

```powershell
$ErrorActionPreference='Stop'
$root = 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/smoke'
$bin = 'C:/Projects/wacos-build-target/debug'
$env:APPDATA = "$root/profile"
$env:LOCALAPPDATA = "$root/local"
New-Item -ItemType Directory -Force -Path $root,$env:APPDATA,$env:LOCALAPPDATA,"$root/list" | Out-Null
Set-Content "$root/list/Sample.txt" -Value 'Example'
Add-Type -AssemblyName System.Drawing
function Invoke-WacOSPhoto([string]$program,[string]$name,[string[]]$options) {
  $out="$root/$name.png"
  $start=[DateTime]::Now
  $proc=Start-Process -FilePath "$bin/$program.exe" -ArgumentList (@("--foto=$out","--tema=tahoe")+$options) -PassThru -WindowStyle Hidden
  if (!$proc.WaitForExit(60000)) {throw "$name timed out"}
  if ($proc.ExitCode -ne 0) {throw "$name exit $($proc.ExitCode)"}
  if ((Get-Item $out).LastWriteTime -lt $start.AddSeconds(-1)) {throw 'stale image'}
  $image = [System.Drawing.Bitmap]::FromFile($out)
  try {
    $colors = [System.Collections.Generic.HashSet[int]]::new()
    for ($y=0; $y -lt $image.Height; $y+=13) {
      for ($x=0; $x -lt $image.Width; $x+=13) { $null=$colors.Add($image.GetPixel($x,$y).ToArgb()) }
    }
    if ($colors.Count -lt 20) {throw "$name blank image"}
    "$name exit $($proc.ExitCode) $($image.Width)x$($image.Height) $($colors.Count) sampled colors"
  } finally {$image.Dispose()}
  if (Test-Path "$out.medir.txt") { Get-Content "$out.medir.txt" }
}
foreach ($mode in @('claro','escuro')) {
  $wall=if($mode -eq 'claro'){'img0'}else{'img19'}
  foreach ($panel in @('central','missioncontrol','spotlight:apps','ilha:ilha:timer')) {
    Invoke-WacOSPhoto WacOSShell "$mode-$($panel.Split(':')[0])" @('--exemplo',"--$mode","--papel=C:/Windows/Web/Wallpaper/Windows/$wall.jpg","--painel=$panel",'--tamanho=1440x900','--escala=1','--medir=8')
  }
  Invoke-WacOSPhoto WacOSFinder "$mode-finder" @("--$mode","$root/list",'--lista')
}
Get-ChildItem 'C:/Users/bolua/AppData/Local/Temp/wacos69review-32028/smoke/*.png' | ForEach-Object {$_.Name + ' ' + (Get-FileHash $_).Hash.Substring(0,12)}
```

</details>

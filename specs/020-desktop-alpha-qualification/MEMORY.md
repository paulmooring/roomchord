# Linux memory investigation and platform test candidates

## Measurement environment

The application source is unchanged from the qualified 0.1.0 Graphite alpha. Measurements use its checksum-verified ARM64 AppImage outside the checkout, an isolated Debian 12 ARM64 container, WebKitGTK 2.50.6, Xvfb at 1280 × 900 with application window 1100 × 800, and separate disposable home/config/cache directories. The shared desktop Rust source and frontend are identical to the x86-64 candidate. These are headless ARM64 measurements; Fedora's native x86-64 graphics driver and OS libraries require direct measurement.

PSS (proportional set size) apportions shared pages across processes. RSS counts the resident pages of each process, including shared pages, so summed RSS overstates the unique footprint. Report both, alongside anonymous/file/shared-memory PSS and sampled idle CPU. The proposed architecture target is below 200 MB idle process-tree memory (roughly 191 MiB in decimal units). Keep this as an open qualification gap.

## Matched signed-out comparison

Three fresh runs of each fixture, with three seconds settling and eight seconds sampling. The GTK reference is a blank GTK3 window, the WebKit reference adds a blank WebKitGTK 4.1 view to the same window, and Squelch uses its normal packaged welcome screen. These runs used the existing container-only `WEBKIT_DISABLE_DMABUF_RENDERER=1` and sandbox workaround. Physical-device testing should use default rendering and the normal OS sandbox.

| Fixture | Process-tree PSS (MiB) | Median RSS (MiB) | Median PSS anonymous / file / shared (MiB) |
| --- | ---: | ---: | ---: |
| GTK only | 61.1, 61.1, 61.1 | 89.9 | 23.3 / 37.8 / 0.0 |
| Blank WebKitGTK | 227.7, 227.5, 227.5 | 391.0 | 108.3 / 117.5 / 1.7 |
| Squelch welcome | 261.3, 261.9, 263.1 | 427.8 | 116.7 / 143.5 / 1.7 |

All samples reported 0.0% average idle CPU over eight seconds. The representative median Squelch process split was 92.9 MiB PSS in the app, 40.6 MiB in WebKitNetworkProcess and 128.4 MiB in WebKitWebProcess. The blank WebKit reference already exceeds the target, and two WebKit helper processes account for approximately 169 MiB PSS in Squelch. The difference between full app and blank WebKit is about 34.4 MiB, with the largest incremental component in the WebKit web process. This establishes a significant engine/graphics floor on this runtime before messaging state; it does not establish the same floor on Fedora.

With the default rendering mode in the same Xvfb environment, Squelch welcome PSS was 384.1, 386.3 and 384.8 MiB (median 384.8). The blank WebKit reference was 296.9 and 296.6 MiB in isolated runs; two earlier samples overlapped another WebKit process tree and had lower proportional file memory (277.9 and 278.1 MiB). The default renderer showed substantially more anonymous memory. Headless software rendering is a confounding variable. Do not globally disable DMABUF or the WebKit sandbox in production based on this observation. Compare the normal Fedora graphical session first; if helpful, repeat the DMABUF comparison temporarily for diagnosis.

## Real signed-in history

A disposable trusted HTTPS server contained 1,000 synthetic sequential messages and an empty Projects channel. The installed app resumed a fixture session through an isolated Secret Service collection. The latest 100-message page stabilized near 303 MiB PSS in two runs. The first nine older-history actions reached the beginning of the 1,000-row timeline. The first history sample measured 629.7 MiB PSS after 15 seconds, with 13.31% sampled CPU and PSS dropping 30.9 MiB during that interval. The web process contributed 445.6 MiB PSS, 370.7 MiB anonymous. That sample overlapped a separate renderer reference test and accessibility automation enumerated the message tree; it is useful evidence of pressure but not a fully isolated steady-state measurement. Two early channel navigation harness attempts did not complete (an exact-name control lookup and a cached-coordinate click). Repeated tests used accessible button action matched by channel label prefix and verified each destination heading.

| Real native workspace stage | PSS (MiB) | RSS (MiB) | Sampled CPU (% of one core) |
| --- | ---: | ---: | ---: |
| Latest 100 messages, repeated, 30 s | 303.1 | 475.4 | 0.0 |
| All 1,000 messages, repeated, 60 s | 647.7 | 821.1 | 13.33 |
| Empty Projects after leaving loaded General, 30 s | 624.5 | 798.5 | 0.0 |
| Returned to General after 20 verified Projects/General round trips, 60 s | 688.6 | 862.6 | 13.33 |

In the final sample, the native process used 161.0 MiB PSS and accounted for the entire 13.33% CPU; WebKitNetworkProcess used 40.6 MiB and WebKitWebProcess 487.1 MiB, each reporting 0.0% CPU. The web process retained 404.1 MiB anonymous PSS. CPU returned to zero in the empty channel, while memory remained elevated. This is strong evidence of native idle projection work scaling with the loaded pane, plus retained WebKit/DOM/allocator memory after deep pagination. It does not establish a monotonically growing leak or identify all retained objects. Actual AT-SPI enumeration was used for pagination and heading verification, which can increase the accessibility tree footprint.

The main native controller also builds the complete Rust view at each 250 ms tick and serializes/parses it before coalescing identical views. The projection also duplicates active message data at the legacy top level and within the active conversation. The measured native-only CPU overhead makes a dirty-state/projection optimization a concrete first investigation target before changing timeline semantics. This is a concrete allocation and CPU-work candidate for a targeted follow-up, especially with a deep history. The timeline currently renders all loaded rows and provides keyboard/accessibility semantics for them. Any proposed bounded rendering or native projection change needs measurement with pagination anchors, unread state, draft preservation, keyboard navigation and assistive technology verified. No runtime behavior has been changed for these test packages.

## Repeat on Fedora

Install and use the exact matching x86-64 AppImage (see platform test package instructions in [TESTER.md](TESTER.md)). Run normally within the graphical session. After the welcome screen has settled, use the actual app process PID:

```sh
pid=$(pgrep -nx squelch-desktop)
python3 desktop/scripts/measure-app-startup.py --pid "$pid" --sample-seconds 60 --details
```

The probe attaches without closing the app. The checked-in GTK and blank WebKit reference script plus attach sampler passed a container smoke, reproducing the default blank WebKit PSS at 296.6 MiB. Repeat signed in on the latest history page, after loading older messages, after repeated channel changes, and after minimizing or idling for several minutes. Record desktop environment, X11/Wayland, GPU/driver, OS/WebKitGTK versions and the candidate SHA-256. PSS is available with access to `/proc/<pid>/smaps_rollup`; JSON reports null when unavailable. Record PSS and CPU without personal message contents.

With PyGObject, GTK3 and WebKitGTK 4.1 introspection available, the reference windows can be measured in the same session. Start one reference at a time and close Squelch first to avoid sharing library PSS with other test trees:

```sh
python3 desktop/scripts/linux-memory-baseline.py webkit &
ref=$!
python3 desktop/scripts/measure-app-startup.py --pid "$ref" --sample-seconds 60 --details
kill "$ref"
```

Repeat with `gtk` as the mode. If a rendering comparison is useful, close Squelch and start a separate test with `WEBKIT_DISABLE_DMABUF_RENDERER=1 ./Squelch_0.1.0_amd64.AppImage`; compare memory, visual behavior, scrolling, keyboard and accessibility with the default run. Never disable the sandbox on the physical target.

## Test candidate delivery

- The local Apple Silicon release build uses `d4b330a` application source (subsequent changes are delivery and diagnostic tooling). `Squelch_0.1.0_aarch64.dmg`, 7,491,389 bytes, SHA-256 `819b266fb8bc3748dbc229fbfdf02f777ff252ded5891b2f67113094f196eeef`. DMG verified and mounted read-only; its app executable matched the copied release app, SHA-256 `6d495432fa513274842da0086ac5545e9361465fb007d207e3b6af865ee098aa`. Verified ARM64 Mach-O, Squelch, `gg.pwm.squelch`, 0.1.0, macOS minimum 15.0, linker ad hoc signing and no Developer ID. Copied release app produced its actual Squelch window in 492 ms; 100.5 MiB sampled RSS and 0.3% idle CPU. Full interactive macOS test still due. Both DMG and app plus hashes are in gitignored `desktop/dist/alpha-test/macos/`.
- Native x86-64 [build and encrypted delivery](https://github.com/paulmooring/squelch/actions/runs/53205704775) passed on Ubuntu 24.04 in 10m46s, commit `7da00da1d8ab2875d5544fe5e42f26c6739386ad`. Local QEMU `rustc --version` reproduced SIGSEGV; CI verified actual x86-64 executable, icon, launcher, checksum and launched window outside checkout. `Squelch_0.1.0_amd64.AppImage`, 86,563,320 bytes, SHA-256 `2897eae56fdb3ac36411ef5d60d0ac402541fa521eff9913179aae623297231c` verified locally and independently against the CI log. AppImage, checksum and build metadata are in gitignored `desktop/dist/alpha-test/fedora-x86_64/`. Public plaintext upload skipped; only the ephemeral-recipient encrypted artifact was uploaded. Downloaded, decrypted locally with networking disabled, verified expected archive members and local checksum, deleted the temporary encrypted artifact and ephemeral identity. Physical Fedora test remains due.

Release remains on HOLD for physical Fedora and local Mac interactive testing, memory follow-up (especially deep-history projection and retention), the actual seven-day three-user trial and license decision. Disposable profiling database and credentials were removed. Both tester package checksums were reverified after cleanup. No public release asset or tag is created.

## Long-history remediation

The post-investigation implementation is based on the concurrent dependency refresh merged through `6673489` (Rust 1.101.0, SolidJS 2.0.6, desktop reqwest 0.13 and keyring 4.2). The fixes preserve the previous Rust core `view()` interface for existing callers while the two production bridges use a compact presentation view without duplicate legacy `messages`/`deliveries` arrays. The native coalescer now constructs one view only when its dirty window is due, rather than constructing and round-tripping JSON after each command, frame or idle timer. Rust timer work continues to run, including offline uncertain-delivery expiration, management outcomes, debounced reads and transport retry. Both bridges skip presentation work on a no-op tick.

The shared timeline renders at most 200 loaded messages with overlapping 100-message navigation steps. Previously loaded history remains available through Show older/newer loaded messages; at the first loaded row, Load older messages requests the next server page as before. Range text identifies the displayed portion of history. Explicit navigation preserves a visible overlapping anchor, Jump to latest reaches the actual latest page, and updates do not mark an intermediate page read. The normal latest 100-row path is unchanged. Rust retains the ordered loaded history, authoritative permission flags and LRU conversation caches. This bounds DOM/row-component work; it does not impose a new maximum on the amount of history cached in Rust. The final navigation regression covers a late older-page response after Jump to latest or an explicit page move.

### Measured results on the first fixed candidate `ce18408`

The same Debian ARM64 WebKitGTK runtime, Xvfb geometry, container-only renderer/sandbox settings, synthetic 1,000-message dataset and sample lengths were used. The final source revision `692b926` adds the two-line explicit-navigation race fix and its regression; it is packaged and retested separately below. Remote dependency refresh is a comparison confound; the native idle CPU improvement is consistent with removing unchanged view projection and is directly visible in the per-process sample.

| Real native workspace stage | Previous PSS (MiB) | Fixed PSS (MiB) | Previous / fixed RSS (MiB) | Previous / fixed CPU (% of one core) |
| --- | ---: | ---: | ---: | ---: |
| Latest 100 messages, 30 s | 303.1 | 298.6 | 475.4 / 470.8 | 0.0 / 0.0 |
| All 1,000 messages loaded, 60 s | 647.7 | 435.1 | 821.1 / 608.3 | 13.33 / 0.0 |
| Empty Projects after leaving deep history, 30 s | 624.5 | 428.0 | 798.5 / 601.9 | 0.0 / 0.0 |
| Returned after 20 verified Projects/General round trips, 60 s | 688.6 | 445.9 | 862.6 / 619.8 | 13.33 / 0.0 |

Long-history PSS fell 32.8% following pagination and 35.2% following repeated navigation. Final per-process PSS was 118.43 MiB app, 40.53 MiB network helper, 286.95 MiB web process; each reported zero sampled CPU. The signed-in latest view was effectively unchanged. The candidate actual native login, isolated Secret Service close/reopen, nine server older-page actions, and 20 verified channel switches passed. The prior renderer floor and some retained allocator/cache memory remain, so the proposed sub-200 MB memory ambition is still open on physical Fedora. No blanket graphics or sandbox changes were made.

### Functional validation

- Updated locked workspace fmt/check/Clippy (`-D warnings`), WASM target, production frontend build, standalone desktop fmt/check/Clippy and 25 default native tests passed. 64 core, 59 server and 2 integration tests passed. First SQLx run with concurrent compilation had 145/146 pass and one test-pool acquisition timeout in group_leave_drops_snapshot_read_states; isolated retry and all 146 with four test threads passed.
- All eleven preview regressions for onboarding, review, read state, shell, timeline, private panes, administration and accounts passed with the updated Solid dependency. Chromium and WebKit accessibility and production CSP/security regressions passed. Timeline fixture verifies all 1,000 rows reachable with at most 200 rendered, no duplicate rendered rows, nine 100-row prepend operations with stable anchors, older-window live append, return to latest, window navigation, saved draft and cross-channel restoration. Native coalescer tests verify no idle projection at the deadline; core test verifies expired offline delivery still signals a change. Existing real 015 and 016 HTTPS browser journeys passed; 019 interrupted ack/server restart recovered exactly once and rejected revoked offline session.
- Real 018 browser/two native device revocation and reset with revised keyring and HTTPS transport passed. Native disposable macOS Keychain set/get/delete/absent probe passed. Native trusted TCP-only proxy established WSS and synchronized/sent successfully; independent untrusted TLS endpoint classified as TLS failure. Candidate slice5 forced WSS passed all stages. WebTransport initial run reached the expected WT connection and failed during the immediate-membership stage (also intermittently observed previously); a fresh retry timed out during owner sign-in. Further WT retest recorded below.
- Bounded production bridge benchmark on the updated stack loaded 1,000 synthetic rows to 200 DOM rows in Chromium/WebKit 45/58 ms; 100-message burst 19/47 ms; 20 channel switches 1,316/1,252 ms; scroll p95 18/9 ms and two window scroll/resize listeners before/after. Rendering all 1,000 rows in the old benchmark used 69/124 ms, with 3,263/3,750 ms for 20 switches. The benchmark now intentionally measures bounded rendering, so it is a functional/performance comparison rather than a same-DOM-size measurement.

### Final source `692b926` retest

Candidate exact ARM64 AppImage SHA-256 `2b6f3d9c8531aa96af6a44d1c6babb9014e4d15982ba5b1fb55e50fc09d8a521` (gitignored `desktop/dist/qualification/692b926/`, Rust 1.101.0, Tauri CLI 2.13.1). Repeated actual native login, Secret Service close/reopen, nine older-page actions and 20 Projects/General round trips on a new disposable instance. All passed.

| Real native workspace stage | Prior PSS (MiB) | Final PSS (MiB) | Prior / final RSS (MiB) | Prior / final CPU (% of one core) |
| --- | ---: | ---: | ---: | ---: |
| Latest 100 messages, 30 s | 303.1 | 299.8 | 475.4 / 473.2 | 0.0 / 0.0 |
| All 1,000 loaded, 60 s | 647.7 | 402.1 | 821.1 / 575.6 | 13.33 / 1.67 |
| Empty Projects, 30 s | 624.5 | 394.7 | 798.5 / 568.1 | 0.0 / 0.0 |
| After 20 channel round trips, 60 s | 688.6 | 420.5 | 862.6 / 594.0 | 13.33 / 0.0 |

Final native process CPU was 0.0% in all four samples; the one 1.67% total was WebKitWebProcess (one CPU second during the 60-second sample). No-op timer work therefore no longer continuously projects large histories. The final sample was 38.9% lower PSS after switching and 37.9% lower after initial pagination than the pre-fix measurements. The web helper still retained memory after long-history use, and the proposed 200 MB total idle target remains open. After switching, the sampled split was 119.49 MiB native, 40.56 MiB network helper and 260.48 MiB web process. No renderer or sandbox configuration changes were shipped.

The real [1,000-message browser regression](../../web/tests/spec020-long-history-browser.mjs) passed separately over WebTransport-only and forced WSS, including all nine anchored server pages, accessible cached-history controls, bounded DOM (200 rows), jump-to-latest and second-device live append. The final native-bridge fixture also passed the in-flight pagination navigation regression.

The broader WT membership journey intermittently timed out at immediate membership/ownership transfer on repeated full runs (forced WSS passed). A same-dependency comparison with the previous WASM bridge passed the full WT membership journey once. The final app also passed the entire WT membership journey with the existing `SQUELCH_TEST_HTTP1=1` diagnostic setting, observing WebTransport only. This does not isolate the cause of the default-run intermittency; prior qualification also recorded a WT immediate-membership timeout. The focused final long-history WT and WSS checks passed with their normal distinct transport settings. Native trusted WSS, invalid TLS rejection, live device-controller/browser reset and revocation, and the full 146 SQLx retest passed. Any remaining WT suite uncertainty is recorded as a qualification gap rather than an unobserved success.

The final Apple Silicon release-mode app/DMG with the same source was verified and mounted read-only. `Squelch_0.1.0_aarch64.dmg`, 7,521,212 bytes, SHA-256 `67e2575dfc1b56bc84c5970776925695ac1259f9c4b1843aa826af983f56f2b2`; executable SHA-256 `1d994dab1f9aca0052d3a8b5c950bc786f205be5d8fbd84e928dbe33c1fa9f4b`. The initial intermediate launch with the existing home did not yield an observed window. An isolated-home recheck succeeded (379 ms); the exact final copied app produced an observable window in 566 ms, 90.8 MiB sampled RSS and 0.2% CPU. Identifier, version, ARM64 architecture and configured minimum macOS 15.0 were verified; Keychain probe on the updated dependency set passed. Local unsigned/ad hoc package only. The final DMG/app/checksums replace the prior ones under `desktop/dist/alpha-test/macos/`. The prior tester artifacts remain in `desktop/dist/qualification/previous-7da00da/`.

Final native x86-64 [CI run 53220359782](https://github.com/paulmooring/squelch/actions/runs/53220359782) succeeded in 9m48s using Rust 1.101.0, Node 26.14.0/npm 11.21.3 and Tauri CLI 2.13.1 on Ubuntu 24.04. The exact `692b926d75cf49fae1ba90fce4f41b6f652277ef` AppImage was checksum-verified, extracted, checked for executable architecture/launcher/icon, and launched to a real Squelch window outside checkout. `Squelch_0.1.0_amd64.AppImage`, 87,636,472 bytes, SHA-256 `d33e0147881671292335728853396cb58b1541df1fe37bbfccd7dc67916ce67a`, verified independently against the CI logs and again after local decryption/move. Final private local artifact and manifests in `desktop/dist/alpha-test/fedora-x86_64/`. The superseded build was canceled with zero artifacts; final plaintext upload skipped, encrypted artifact downloaded/decrypted locally and deleted, ephemeral identity removed. All disposable validation instances, test databases and certificates were removed. No public binary, release tag or license choice was made.

Both final tester packages are ready for the user's physical device checks. The measured long-history native idle CPU regression is eliminated in the final samples and retained PSS is substantially reduced. Remaining risk is the WebKit baseline and residual history memory, plus physical Fedora and interactive Mac qualification. The broader default WebTransport membership intermittency remains documented (complete diagnostic WT and focused default-WT checks passed). The seven-day three-person trial and license decision are still open.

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

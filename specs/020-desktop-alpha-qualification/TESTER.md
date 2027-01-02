# Invited desktop alpha tester guide

You need a Linux graphical session, a private invitation link and the candidate AppImage matching your CPU architecture (`uname -m`). The operator provides the file and its SHA-256 checksum. On macOS the unsigned Apple Silicon exercise is separate and requires local approval.

1. Place the AppImage and its `.sha256` file in the same directory outside the development tree. In a terminal in that directory run `sha256sum -c Squelch_0.1.0_amd64.AppImage.sha256` (substitute the supplied filename). Continue only after `OK`.
2. Run `chmod +x` on the AppImage and launch it by opening the file or running `./Squelch_0.1.0_amd64.AppImage`. If FUSE is unavailable, run `APPIMAGE_EXTRACT_AND_RUN=1 ./Squelch_0.1.0_amd64.AppImage`. See the [platform troubleshooting guide](../../desktop/README.md).
3. Paste your invitation link into the welcome screen, confirm the correct HTTPS instance, register a username and password, and wait for the Owner to approve you. Open #general, send a message and find a reply.
4. Close and reopen the client. If the OS keyring is unavailable, the client explains that you need to sign in again. With an unlocked supported keyring, a valid session should resume.
5. Sign in separately in a browser at the same instance URL. In desktop Account settings, find Devices and revoke the other session. Check that the revoked client must sign in again.

Report any installation or interaction difficulty to the operator, including OS/architecture, app version, approximate time, action, expected result and actual result. Include screenshots only with consent and after removing personal information. Do not include passwords, invitations, tokens, private messages or raw databases. If you suspect lost or duplicated messages or unauthorized access, stop the affected workflow and contact the operator privately.

## Local Apple Silicon test build

The separately qualified unsigned 0.1.0 Apple Silicon candidate requires macOS 15.0 or later (minimum configured version; compatibility below the tested OS version remains unverified). Copy the DMG from the private test package and compare `shasum -a 256 Squelch_0.1.0_aarch64.dmg` to its supplied checksum. Open the DMG, copy Squelch.app to a local application folder and launch that copy. Use the same invitation, sign-in, close/reopen and device-revocation tasks above. For the trusted local unsigned copy, follow the [macOS launch and Keychain instructions](../../desktop/README.md#macos-local-unsigned-build). Do not share the local unsigned binary publicly.

## Pre-trial performance check

On Fedora, follow [the Linux memory reproduction steps](MEMORY.md#repeat-on-fedora) before and after signing in, loading older messages and changing channels. Record CPU architecture, desktop session type, artifact checksum and the PSS/CPU results. Use normal OS rendering and sandbox settings for the primary run. The bounded-history remediation substantially reduced long-history memory and native idle CPU on the installed ARM64 package. Report actual Fedora resource use, visible stalls or navigation issues before the group trial. Once more than 200 messages are loaded, Show older/newer loaded messages navigates the cached history and Jump to latest restores the latest page.

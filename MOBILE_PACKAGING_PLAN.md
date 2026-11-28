# CrossRate: iOS IPA and Android APK Implementation Plan

**Status:** Implementation in progress. Milestones 1–5 implemented; Android APK and a signed iOS development IPA exist, with the IPA installed and verified on the physical iPhone. Milestone 6 still needs Dokploy deployment, physical Android and locked-screen ntfy observation. See the status notes under each milestone.  
**Purpose:** Handoff to a future implementing agent. No application code or dependencies were changed while preparing this document.

## 1. Verdict and agreed architecture

**Verdict:** Extend the existing Tauri v2 application to iOS and Android. Reuse its React interface and Rust market engine. Run background monitoring on Karim's Dokploy VPS and deliver alerts through APNs on iOS and Firebase Cloud Messaging on Android.

**Reject:** Rewriting CrossRate in React Native adds unnecessary work. Packaging the current app without platform changes will fail because it depends on macOS APIs. Continuous background polling inside an iPhone app cannot satisfy the requirement. [Apple background execution guidance](https://developer.apple.com/documentation/xcode/configuring-background-execution-modes)

**Reason:** The existing Rust implementation already handles market parsing, filtering, executable trade sizes, rate calculations, and alert transitions. Extracting this logic permits reuse by the Mac app and the server.

Confirmed requirements:

- Deliver an installable **signed IPA** and **signed APK** for Karim's devices.
- Support alerts while phones are locked or the application is backgrounded.
- Deploy the monitor on the existing **Dokploy VPS**.
- Give each phone an **independent monitor**, including its own pair, threshold, filters, and alert state.
- Use FCM on Android; Karim confirmed Google Play services are available.
- Preserve the existing Mac app's local operation.
- Exclude public store submission, subscriptions, trading execution, and a general-purpose account system.

```text
Existing macOS app → local Rust engine → market APIs

iPhone ── HTTPS ──┐
                 ├── Dokploy service → shared Rust engine → market APIs
Android ─ HTTPS ─┘          │
                           ├── APNs → iPhone notifications
                           └── FCM  → Android notifications
```

## 2. Current state and prerequisites

Verified repository baseline during planning:

- CrossRate version `0.1.2`; Tauri v2, React, TypeScript, Vite, and Rust.
- No generated mobile projects currently exist.
- macOS-specific features include tray handling, hidden popup windows, autostart, vibrancy, system sounds, appearance commands, and browser launching.
- The frontend build passes.
- Rust baseline: **40 tests passed; two live-network tests ignored**.
- Git working tree was clean after inspection, before adding this document.

Baseline verification commands:

```bash
pnpm build
CARGO_HOME="$PWD/.cargo-home" cargo test --manifest-path src-tauri/Cargo.toml --locked --offline
```

Local tooling already present: Xcode, CocoaPods, Rust, pnpm, JDK 21, Android SDK, and Android NDK. Mobile Rust targets remain to be installed.

Release prerequisites to be supplied by Karim:

- Dokploy application access and a hostname for the HTTPS service.
- Apple signing: a Personal Team certificate/profile is available; paid membership is still required for APNs/TestFlight/release-testing.
- Registered iPhone UDID `00008130-0001056C1061401C`; APNs key remains optional/paid.
- Firebase project and Android application configuration.
- Android release keystore, created securely if none exists.

**[Critical]** Treat the signed IPA with working APNs as blocked until Apple membership and provisioning are available. Continue engine, service, Android, and simulator development independently. [Apple membership capabilities](https://developer.apple.com/programs/whats-included/), [Tauri iOS signing](https://v2.tauri.app/distribute/sign/ios/)

Defaults: iOS 16+; Android 10/API 29+; ARM64 physical-device releases. Add Apple Silicon iOS simulator and Android x86_64 targets for development.

## 3. Implementation milestones

These are future implementation instructions. Complete them sequentially once implementation is requested. Record completed checks and blockers in this document after each milestone. Consult the skills in Section 6 only at the milestones where they apply.

### Milestone 1 — Extract the reusable Rust engine

- Create a Cargo workspace with a framework-independent `crossrate-core` library and a separate `crossrate-server` binary.
- Move existing models, Binance parsing, FX resolution, filters, pair selection, snapshot composition, alert-copy generation, and alert-transition logic into the core.
- Keep Tauri handles, filesystem locations, UI events, notifications, and tray updates in host adapters.
- Preserve existing serialized `Settings` and `Snapshot` shapes for desktop compatibility.
- Move existing relevant tests with the implementation; avoid duplicating algorithms.

Preserve these behaviors:

- A new alert requires an attractive rate and an executable trade size.
- Temporary loss of executable size does not repeatedly re-arm an existing crossing.
- Failed polls preserve alert state and mark retained data stale.
- A pair change invalidates the previous snapshot and crossing state.
- Settings changed during a request invalidate that request's results.

**Acceptance:** Existing tests pass, the core builds on Linux without Tauri dependencies, and the Mac app retains its existing behavior.

**Milestone 1 status — complete (2026-11-26).**

- Added root Cargo workspace (`Cargo.toml`, shared `Cargo.lock`) with members `crates/crossrate-core`, `crates/crossrate-server`, and `src-tauri`.
- Moved `model`, `binance`, `fx`, `filters`, formatting/median helpers, pair selection, snapshot composition, stale merging, alert-copy generation (`core::alert`), and alert-transition logic (`core::engine::AlertState`) into `crossrate-core`. The core has no Tauri, filesystem, tray, process or notification dependency.
- Added `core::http::client()` so desktop and server share identical Binance request headers/timeouts, and `core::engine::{fetch_market, finish_poll, summarize}` as the host-agnostic poll cycle. `fetch_market` is split from `finish_poll` so hosts keep their own revision invalidation between network completion and snapshot publication.
- `src-tauri/src/engine.rs` is now only a host adapter: revision check, wake/backoff loop, notification/sound, tray update and `crossrate://snapshot` emission. macOS-only modules are unchanged.
- Moved all existing tests with the implementation. Added coverage for: one-shot crossing transitions, thin size not re-arming a live crossing, failed poll preserving alert state and timestamp, pair change invalidating the previous snapshot, and exact JSON key shapes for `Settings` and `Snapshot`.
- Added a headless `crossrate-server check [FIAT_A FIAT_B]` probe that calls the real Binance P2P and FX paths and prints the shared engine summary.
- Removed the now-redundant `src-tauri/Cargo.lock`; the workspace lock is authoritative. Added `/target/` to `.gitignore`.

Verification evidence:

```text
$ CARGO_HOME="$PWD/.cargo-home" cargo test --workspace --offline
crossrate_core: 45 passed; 0 failed; 2 ignored (live network)
crossrate_lib:   1 passed; 0 failed
workspace:       0 failed

$ CARGO_HOME="$PWD/.cargo-home" cargo tree -p crossrate-core --offline | grep -i tauri
(no matches)

$ docker run --rm -v "$PWD":/src -w /src rust:1.97 cargo check -p crossrate-core
Finished dev profile

$ docker run --rm -v "$PWD":/src -w /src rust:1.97 cargo test -p crossrate-core
test result: ok. 45 passed; 0 failed; 2 ignored
```

Mac regression (debug app against the real providers, saved settings untouched):

```text
AED→MAD j=2.910 R=2.950 buy=3.697(8/37) sell=10.760(6/80) alert=false size=1.4k-2.2kUSDT
window: level=25 canJoinAllSpaces=true fullScreenAuxiliary=true stationary=true
```

Headless service probe against real providers:

```text
$ cargo run -p crossrate-server -- check AED MAD
AED→MAD j=2.913 R=2.750 buy=3.697(14/93) sell=10.770(4/277) alert=true size=1.4k-2.2kUSDT
```

No Milestone 1 blockers. Packaging, signing and deployment prerequisites are unchanged and remain tracked for Milestones 3–6.


### Milestone 2 — Build the private monitoring service

Use **Rust, Tokio, Axum, and SQLite**. Run one service instance with one independent monitoring task per registered device.

- Persist device records, configuration revisions, snapshots, crossing state, and pending push events.
- Provide an administrative CLI to create, list, rotate, and revoke device credentials.
- Generate a separate random 256-bit bearer token per device; store only its hash on the server.
- Scope every authenticated operation to that device's monitor. Do not expose public signup or remote administration.
- Start with existing polling defaults and validation. Bound upstream concurrency, stagger requests, and share rate-limit backoff across monitors.
- Persist state transitions and push events transactionally before dispatch.
- Give each alert a stable event ID; retain it across retries. Expire pending market alerts after 60 seconds.
- Retry transient provider failures within that expiry; disable invalid push tokens until refreshed.
- Make revoked devices stop monitoring and receiving alerts.

First live deployment check: confirm the VPS can retrieve and parse real Binance P2P and FX responses. Report regional restrictions or upstream blocks explicitly; do not substitute fixtures or introduce bypass infrastructure.

**Acceptance:** Two authenticated devices can monitor different configurations; restarting the service preserves their state without creating a new crossing merely because of the restart.

**Milestone 2 status — service complete and locally verified; push transport intentionally deferred to Milestone 5 (2026-11-26).**

Implemented in `crates/crossrate-server`:

- Axum HTTP service on `:8080` (configurable), Tokio, SQLite via `sqlx`, migrations, WAL, foreign keys.
- One independent monitor task per active device. Each has its own settings revision, FX cache, snapshot, crossing state, refresh interval and wake channel. A device only ever reads/writes its own monitor.
- 256-bit `cr_…` bearer tokens, SHA-256 hashes stored, printed once by `crossrate-server device create|rotate`. Revocation sets `revoked_at`, stops the task and fails queued events.
- Administrative CLI (`serve`, `device create|list|rotate|revoke`) is local-only; no remote admin or signup route exists.
- Endpoints: `GET /healthz`, `GET|PUT /v1/settings`, `GET /v1/snapshot`, `POST /v1/refresh`, `GET /v1/pay-methods`, `PUT /v1/push-token`, `POST /v1/test-alert`.
- Settings saves use an explicit revision precondition; stale edits return `409 revision_conflict` with the current revision. Pair changes delete the old snapshot and clear the live crossing, matching desktop behaviour. Remote settings exclude theme, menu-bar badge, autostart and macOS sound name.
- Upstream gate: max 4 concurrent polls, deterministic 0–3 s per-device startup stagger, and a shared 429/418 cooldown of up to 60 s across all monitors.
- A failed poll preserves alert state and stale snapshot with its original timestamp. Settings changed during a poll are discarded by re-reading the revision.
- Push events are inserted in the same SQLite transaction as the snapshot and crossing state. Each event keeps a stable `evt_…` ID across retries, expires 60 s after observation, retries transient failures with bounded backoff, and marks a provider-rejected token invalid until the client re-registers.
- Push transport is behind a `PushSender` trait. In Milestone 2 it was a `DisabledSender`; APNs/FCM/ntfy senders were added in Milestone 5. No alert is queued unless the device has a valid registered token.

Verification evidence:

```text
$ cargo test -p crossrate-server
unit:  4 passed
service integration: 11 passed, 0 failed
  two_devices_keep_independent_configurations_and_monitors
  invalid_and_revoked_tokens_are_rejected
  restart_preserves_state_without_re_alerting
  settings_use_revision_preconditions_and_pair_change_resets_market
  push_retries_keep_the_same_event_id_then_succeed
  expired_market_alert_is_not_delivered
  invalid_token_is_disabled_until_refreshed
  test_alert_requires_a_token_and_is_rate_limited
  health_is_public_and_contains_no_private_data
  monitor_health_reports_freshness_and_errors
  revoked_device_stops_its_monitor_and_queued_events

$ docker run ... rust:1.97 cargo test -p crossrate-server
same 11 integration tests passed on Linux
```

Live service check on this host with real Binance/FX:

```text
GET /healthz                    200 {"status":"ok","database":"ok","devices":2,"monitors":2,"pushConfigured":false}
device A snapshot (AED→MAD)     j=2.913, alert=true, health=ok, 15 buy / 4 sell ads
device B PUT revision 1→2       AED→USD, j=0.2975 (below threshold), independent of A
stale PUT with revision 1       409 {"revision_conflict"} + current revision 2
missing/bad token               401
admin rotate old token          401, new token 200
admin revoke token              401, monitor stopped, queued event failed
service restart                 device A kept alertActive=true, alertCount=1,
                                same alertSince; push_events count remained 0
```

Remaining Milestone 2 blockers/limitations:

- **Dokploy access is unavailable.** The service has not been deployed to the VPS, and the VPS-specific Binance/FX reachability check (regional 451/blocking) is unverified. Local live retrieval works.
- APNs/FCM device delivery was not claimed at Milestone 2; the sender was a placeholder then. Milestone 5 added APNs/FCM/ntfy senders and the ntfy fallback was verified at provider level.
- Alert queuing requires a registered push token; therefore live checks above produced no push events by design.


### Milestone 3 — Enable native mobile builds

- Add the Tauri mobile entrypoint and initialize Android/iOS projects.
- Restrict tray features, autostart, vibrancy, macOS appearance access, system commands, and popup event handlers to macOS.
- Move desktop window and bundle settings into platform-specific configuration. Mobile must open a visible, opaque, normal application surface.
- Scope the existing `LSUIElement` plist entry to macOS.
- Keep separate mobile capabilities; exclude window hiding, dragging, tray, and quit controls.
- Use `com.crossrate.mobile` as the mobile identifier; retain the existing desktop identifier. Register the iOS identifier before provisioning.
- Configure Vite device development using Tauri's mobile host address.
- Commit native project files and integration changes required for reproducible builds. Ignore build outputs, local paths, and credentials; narrow the current blanket exclusion of generated projects accordingly.

Add development and release scripts:

```text
ios:dev       → tauri ios dev
ios:build     → tauri ios build --target aarch64 --export-method release-testing
android:dev   → tauri android dev
android:build → tauri android build --apk --target aarch64
```

The installed CLI supports these release flags. Configure iOS Release Testing export for registered-device distribution and verify the resulting provisioning profile. [Apple device distribution](https://developer.apple.com/documentation/xcode/distributing-apps-to-your-development-devices)

**Milestone 3 status — complete for build infrastructure; signing blocked (2026-11-26).**

- Root workspace now includes the Tauri host, core, server and the local mobile plugin.
- `tauri.conf.json` holds shared settings only. Desktop window/popover/DMG settings moved to `tauri.macos.conf.json`; mobile windows are visible, opaque, non-floating and full-height in `tauri.ios.conf.json` / `tauri.android.conf.json`. `macOSPrivateApi` stays in the base config because Tauri's build-script allowlist validates the `tauri` feature against every platform config; it is inert on iOS/Android.
- Mobile identifiers are `com.crossrate.mobile` (Gradle namespace/applicationId and Xcode `PRODUCT_BUNDLE_IDENTIFIER`); the desktop identifier remains `com.crossrate.desktop`.
- `LSUIElement` moved from `Info.plist` to `Info.macos.plist` and is referenced only by the macOS bundle config. The generated iOS plist contains no `LSUIElement`.
- Capabilities: `default.json` is scoped to macOS with hide/drag/tray-era window permissions; `mobile.json` is scoped to `["iOS","android"]` with only `core:default`, `notification:default` and the local secure-storage plugin permission.
- Tray, autostart, vibrancy, AppKit, `RunEvent::Reopen`, popover auto-hide and macOS process commands are compiled only for desktop/macOS. `main.rs` stays a thin passthrough and `run()` carries `#[cfg_attr(mobile, tauri::mobile_entry_point)]`.
- Vite honors `TAURI_DEV_HOST` (host + HMR 1421) and ignores `src-tauri`; the mobile CSP allows LAN dev origins. `devUrl` is `http://localhost:1420`.
- Scripts match the plan (`ios:dev`, `ios:build`, `android:dev`, `android:build`); CLI 2.12.6 supports `--export-method release-testing`, `--target`, `--apk` and the mobile targets.
- `src-tauri/gen/schemas/` stays ignored; `gen/apple` and `gen/android` are committed, relying on their generated `.gitignore` files plus root ignores for keystores, local properties, `Externals`, Gradle/CocoaPods build output and generated Tauri assets.
- Rust targets installed: `aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`, `aarch64-linux-android`, `x86_64-linux-android`, plus the extra Android ABIs the CLI installed.
- Android also disables reqwest's uninitialized `rustls-platform-verifier` on that platform by installing web PKI roots into a preconfigured rustls config; without this the app would panic when building its HTTP client.

Verification:

```text
pnpm build                                                   passes
cargo check -p crossrate --target aarch64-apple-ios          passes
cargo check -p crossrate --target aarch64-linux-android      passes
pnpm tauri android build --debug --apk --target aarch64     succeeds
  app-universal-debug.apk: package com.crossrate.mobile, minSdk 29,
  arm64-v8a, V2 Android Debug signature
adb install + am start                                      installs and launches
  no FATAL/panic in logcat; visible opaque full-screen surface
  screenshot: dashboard renders with safe-area spacing
pnpm tauri ios build --debug --target aarch64 --no-sign     builds an unsigned archive (historical)
pnpm tauri ios build --target aarch64 --export-method debugging (final, Personal Team)
  com.crossrate.mobile, arm64, Apple Development signature, 7-day profile
```

Blockers: a paid Apple Developer Program membership is required for direct APNs push; the available Personal Team produced a signed development IPA (7-day profile, no push entitlement) and it is installed/verified on Karim’s registered iPhone. **No physical Android was available**; Android verification used an emulator. The iOS simulator runtime was initially missing (27.2 SDK vs 26.5 runtime); it was installed during Milestone 4 and both simulator and device builds run.

### Milestone 4 — Connect the mobile interface

Retain the existing dashboard and settings components with platform-aware behavior.

- Add first-run connection setup: HTTPS server URL and device token issued by the administrative CLI.
- Store credentials in iOS Keychain and Android Keystore-backed encrypted storage.
- Implement mobile remote operations through Rust HTTPS requests, preserving the existing frontend API method names where practical.
- Keep the desktop transport local through Tauri IPC.
- Refresh server snapshots every five seconds while the mobile app is active; stop client refreshes in the background and refresh immediately on return.
- Keep server monitoring independent of application visibility.
- Cache the last snapshot with its original timestamp. Display offline/stale status; never present cached data as newly fetched.
- Save remote configuration only after server acknowledgment. Preserve unsaved edits on connection failure.
- Add connection, notification permission, and monitor-health status.
- Keep theme local; keep market settings and notification preferences associated with that device's server monitor.
- Hide Mac-only controls. Replace Mac sound choices with system notification sound on/off.
- Replace popup sizing and fixed scrolling limits with a full-height mobile layout, safe-area spacing, usable touch targets, and keyboard-aware forms.
- Android Back closes settings or pickers before leaving the main screen.

**Acceptance:** Both native applications display real server data, retain credentials after relaunch, and edit independent monitoring configurations.

**Milestone 4 status — complete on both platforms; notification delivery remains Milestone 5 (2026-11-26).**

Implementation:

- Mobile transport in `src-tauri/src/remote.rs`; the existing frontend API command names (`get_settings`, `get_snapshot`, `save_settings`, `refresh_now`, `discover_pay_methods`, `test_alert`) now dispatch to the server on iOS/Android and to local state on macOS. The bearer token is never returned to JavaScript or written to the settings file.
- Local native plugin `tauri-plugin-crossrate-mobile`: iOS Keychain (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`) and Android Keystore-backed `EncryptedSharedPreferences`. Rust-to-native calls verified at runtime on Android; the Swift implementation is linked into the iOS device/simulator builds.
- First-run `ConnectionScreen`: HTTPS URL (plain HTTP allowed only for localhost / 10.0.2.2 development), device token, connect failure detail, and disconnect.
- Settings remain server-authoritative. Saves carry the revision; the UI keeps unsaved edits when the server rejects or is unreachable. Theme and sound choice remain local; the remote settings type excludes them.
- Mobile refresh runs every 5 s only while the document is visible, stops in the background, and refreshes immediately on return. Cached snapshots keep their original timestamp; an outage shows `Offline`, the cached snapshot time, and the server error.
- `Dashboard`/`SettingsPanel` are platform-aware: Mac menu-bar badge, sound picker, launch-at-login and advertiser links are hidden on mobile; notification sound is a single toggle; a Server section shows URL, monitor state/revision, last data and Disconnect.
- Android Back is intercepted in settings: picker closes first, then settings, then normal platform behaviour on the dashboard.
- Mobile layout: opaque full-height surface, safe-area top/bottom, 44 px form controls, 16 px inputs, touch-sized buttons, scrollable settings with a fixed footer.

Verification (Android arm64 emulator, API 36, real service on the host):

```text
Debug APK: com.crossrate.mobile, minSdk 29, arm64-v8a, debug-signed, installed.
First launch: ConnectionScreen, no crash, Keychain/Keystore plugin secure_get called.
Connected through http://10.0.2.2:18080 with a real device token:
  dashboard showed live AED→MAD data (j=2.911, alert active, real offers)
  server secure_set succeeded; plugin stored an encrypted prefs file
Cold relaunch (force-stop + start): dashboard opened directly, secure_get restored
  credentials; no connection screen and no crash.
Settings screen: Mac-only controls absent; Server section shows URL, polling/rev 1,
  last data and Disconnect.
Save round trip: toggled notification sound → server revision 1→2 and
  alertSound=false; toggled back → revision 3 and alertSound=true.
Android Back in settings: returns to dashboard; app remains resumed.
Server stopped: status "Offline", warning names the cached snapshot time
  ("09:17 AM") and still shows it with its original timestamp.
Server restarted: recovered automatically within the 5 s loop.
```

iOS:

```text
cargo check -p crossrate --target aarch64-apple-ios   passes
tauri ios build --target aarch64 --no-sign             builds CrossRate.ipa
  bundle id com.crossrate.mobile, architectures [arm64], SigningIdentity ""
  binary contains CrossrateMobilePlugin / secure_set / secure_get / secure_delete
```

iOS verification (installed on an iPhone 17 / iOS 27.2 simulator):

```text
pnpm tauri ios build --debug --target aarch64-sim --ci     builds and signs the .app
xcrun simctl install booted CrossRate.app                   installs
Launch with a debug-only credential seed using the real server URL/token:
  dashboard rendered live AED→MAD data (j=2.917, alert active, real offers)
  Keychain read/write succeeded in the signed simulator build
Plain relaunch without the seed (cold start):
  dashboard opened directly from Keychain credentials; j=2.913, live offers
  no connection screen, no Keychain error
Cold start while the server is down:
  cached dashboard + "Offline" banner with the original snapshot time
  (persisted mobile-cache.json), no connect screen
```

The seed hook is `#[cfg(debug_assertions)]` only, reads
`CROSSRATE_E2E_URL`/`CROSSRATE_E2E_TOKEN`, and still goes through the real HTTP
client, server authentication and native secure storage. It is not present in
release builds and replaces only keyboard automation, not the application path.

iOS limitations/blockers:

- A signed development IPA now exists (free Personal Team, 7-day profile, device-specific). It has no `aps-environment` because the Personal Team cannot provision Push Notifications; direct APNs remains blocked. The free ntfy fallback is the working delivery path.
- A physical iPhone install/push observation was completed for installation and
  live dashboard; the settings screen still needs a touch-driven physical check.
- The iOS 27.2 simulator runtime was installed successfully after freeing disk
  space; the signed simulator build runs and persists credentials.
- iOS configuration editing was not exercised end-to-end through touch input
  automation (none was available for this headless simulator). The shared React
  settings path and the identical Rust `save_settings` command were exercised on
  Android; iOS successfully fetched server settings, rendered live data and
  persisted credentials. This gap should be closed by the physical-device test.
- The APNs delegate/swizzling path compiles and links but cannot be exercised
  without an APNs-capable signed build/device.



### Milestone 5 — Implement remote notifications

Create a local Tauri mobile plugin for native push registration, permission state, token updates, notification actions, and secure credential access.

- **iOS:** Swift integration with APNs registration, push entitlement, authorization, foreground presentation, and notification taps.
- **Android:** Kotlin integration with Firebase Messaging, notification channels, runtime permission, token refresh, and notification taps.
- Use direct APNs delivery from the service and FCM HTTP v1 delivery for Android.
- Send visible alert notifications, rather than relying on silent pushes to wake polling code.
- Handle foreground notifications once; avoid adding a second local notification for the same remote event.
- Carry event ID and observation timestamp in notification data. Tapping opens the dashboard and fetches current data.
- Select the APNs environment from the signed build's entitlement.
- Keep provider private keys and service-account credentials on the server.
- Ensure the custom plugin owns mobile notification delegates; avoid conflicts with desktop notification initialization.

**Acceptance:** A server-generated test alert reaches each locked physical device and opens CrossRate correctly. Follow with a controlled crossing through the real engine and provider path. [APNs registration](https://developer.apple.com/documentation/usernotifications/registering-your-app-with-apns), [FCM Android setup](https://firebase.google.com/docs/cloud-messaging/android/get-started)

**Provider parity correction (2026-11-28, supersedes the earlier country-filter attempt).** Capturing Binance’s own P2P web request showed it sends `countries: []`, `filterType: "tradable"`, `classifies: ["mass","profession","fiat_trade"]`, `periods: []`, `additionalKycVerifyFilter: 0`, `tradedWith/followed: false`. Our earlier `countries: [fiat-country]` change was wrong: it is an ad-targeting subset, it made 12 fiats return zero ads, and it reduced depth by ~80%. That change was reverted. The app now mirrors Binance’s web/app request fields; live verification returned `buy total=122`, `sell total=504`, sell top `10.86` — matching the web book before the user’s filters are applied. Remaining differences are the configured completion/order/online/payment-method/amount filters (`passed/total`), one-ad-per-merchant dedupe, 8-row display limit, and Binance account/payment personalization.

Also fixed: clicking **Use ntfy/Refresh topic** deadlocked because an `RwLock` read guard in the `match` scrutinee lived across a write. The guard is now dropped before the write, so enrollment registers immediately rather than only after a cold restart.



**Milestone 5 status — free fallback implemented; native APNs/FCM delivery blocked by paid credentials (2026-11-26/27).**

Given the explicit decision not to pay for Apple/Firebase, the lowest-config path is **ntfy**: no account, one unguessable topic per phone, visible high-priority notification, and a `crossrate://dashboard` click target that opens CrossRate.

Implemented:
- ntfy sender (`crates/crossrate-server/src/ntfy.rs`) publishing JSON to a configurable base URL, optional Bearer token, topic validation, expiry check, transient/permanent error mapping.
- Service routes `platform="ntfy"` tokens; APNs/FCM remain optional and a partial/invalid provider no longer disables ntfy.
- Mobile app: Settings → Alerts → Server → **Use ntfy** creates `cr-…` topic, stores it in Keychain/Keystore, registers `PUT /v1/push-token` as platform ntfy, and supports **Refresh topic** rotation (resubscribe required).
- iOS `crossrate://` URL scheme and Android VIEW intent filter added.
- Docker Compose defaults `CROSSRATE_NTFY_URL=https://ntfy.sh`; set it empty to disable.

Native APNs/FCM remain implemented but cannot be used with a Personal Team / no Firebase project.

Verification:
- Server unit tests cover ntfy topic/error handling; 20 service integration
  tests cover retry/expiry/invalid tokens, concurrent saves, superseded polls,
  duplicate-monitor prevention, registry cleanup and push cancellation.
- **ntfy provider end-to-end** against public ntfy.sh:
  `push-token=204`, test alert enqueued, then a poll of the topic returned a
  message with title `AED → MAD · 2.934`, priority 4, `tags=["moneybag"]`, and
  `click="crossrate://dashboard"`.
- Final APK deep link verified on the emulator:
  `adb shell am start -a VIEW -d crossrate://dashboard` resolves to
  `com.crossrate.mobile/.MainActivity`.
- Android permission prompt observed; missing Firebase configuration handled
  without crash.
- **Device push delivery was not observed**; installing the ntfy app and
  subscribing is required. The signed IPA has no `aps-environment` (Apple strips
  it for a Personal Team).



### Milestone 6 — Deploy and produce release artifacts

- Supply a multi-stage Dockerfile and Dokploy Compose configuration.
- Expose internal port `8080`; route HTTPS through Dokploy's domain configuration.
- Mount persistent SQLite storage at `/data`.
- Run one replica using stop-first updates; prevent overlapping scheduler ownership.
- Add health checks, structured logs, monitor freshness reporting, database backup/restore instructions, and image rollback instructions.
- Inject credentials through Dokploy secrets or protected mounts.
- Document that mobile monitoring settings and push tokens now reside on Karim's VPS. [Dokploy persistence](https://docs.dokploy.com/docs/core/docker-compose), [Dokploy domains](https://docs.dokploy.com/docs/core/docker-compose/domains)

Produce:

```text
artifacts/mobile/CrossRate-<version>-ios.ipa
artifacts/mobile/CrossRate-<version>-android-arm64.apk
artifacts/mobile/SHA256SUMS
artifacts/mobile/BUILD-REPORT.md
```

Sign the APK with a persistent release key and verify its signature. Export and verify the IPA's identity, provisioning, device eligibility, and push entitlement. Never label an unsigned archive as an installable release.

**Milestone 6 status — Android artifact and deployment files ready; iOS and Dokploy blocked (2026-11-26).**

- `Dockerfile`: multi-stage Rust build of only `crossrate-server`, Debian slim runtime,
  non-root uid 10001, `/data` volume, internal `8080`, `curl` healthcheck, JSON logs
  available via `CROSSRATE_LOG_FORMAT=json`.
- `docker-compose.dokploy.yml`: one replica, `stop-first` updates, named `/data`
  volume, healthcheck, protected APNs/FCM secret files, Dokploy HTTPS domain to 8080.
- `docs/DEPLOYMENT.md`: exact deployment, provider setup, device rotation, backup/
  restore, rollback, signing and recovery commands.
- **Signed Android release APK**:
  - `artifacts/mobile/CrossRate-0.1.2-android-arm64.apk`
  - SHA-256 `1fee00908e873015e0bfffc8b97227b03471157c21f9a4f1ef9f8be0f9338a94`
  - certificate `CN=CrossRate, OU=Mobile, O=CrossRate, L=Dubai, C=AE`
  - installed/launched on arm64 emulator.
- **Signed iOS development IPA** (free Personal Team):
  - `artifacts/mobile/CrossRate-0.1.2-ios-signed-dev.ipa`
  - SHA-256 `e62ef36e78649fa55cfbc13f09b678a66914f3c32f6a2f045280dfd778816e9c`
  - signed by `Apple Development: boubouh.karim@gmail.com`, team `7869M78A5Z`
  - profile expires **2026-12-04**, provisioned device `00008130-0001056C1061401C` (“Karim’s iPhone”)
  - **no `aps-environment`**: a Personal Team cannot provision Push Notifications
  - installed and verified on the physical iPhone (live dashboard, Binance
    web-request parity, credentials persisted across relaunch) via a temporary
    HTTPS tunnel; the final rebuilt IPA is installed, pending an unlock/relaunch
- `artifacts/mobile/SHA256SUMS` lists both artifacts; `BUILD-REPORT.md` records details.
- `docker compose -f docker-compose.dokploy.yml config` exits 0 with temporary
  secret files (one replica, `/data` volume, port 8080, stop-first update policy).
  Compose itself warns that `deploy.update_config` is Swarm-only; Dokploy must
  still ensure a single replica and stop-before-start on redeploy.
- Docker image `crossrate-server:dockercheck` was built locally, but Docker
  Desktop/containerd then returned `read-only file system`, so the image could not
  be run/deployed here. Compose config validates.

Not delivered / blockers:

- **Direct APNs push**: paid Apple Developer Program membership and APNs key are
  required. The signed free IPA has no push entitlement; use the ntfy fallback.
- **Direct FCM push**: Firebase project/config/service account are required; ntfy
  needs none.
- **Dokploy deployment**: no host access or domain. The VPS regional Binance/FX
  check remains outstanding.
- **Physical-device verification**: the final iOS IPA is installed and running on
  Karim’s iPhone; Android remains emulator-only. ntfy locked-screen delivery has
  not been observed yet because the ntfy app is not installed/subscribed.
- Docker image was built locally (`crossrate-server:dockercheck`) but Docker
  Desktop storage is corrupted (`read-only file system`), so the image could not
  be run/deployed here.


## 4. Interfaces and validation

### Service API

All `/v1` endpoints require the device bearer token.

| Endpoint | Behavior |
|---|---|
| `GET /healthz` | Process/database health; no private data |
| `GET /v1/settings` | Device monitor settings and revision |
| `PUT /v1/settings` | Validate, persist, increment revision, and wake monitor |
| `GET /v1/snapshot` | Snapshot plus monitor health and configuration revision |
| `POST /v1/refresh` | Queue a refresh; coalesce repeated requests |
| `GET /v1/pay-methods` | Validated fiat/side lookup with caching |
| `PUT /v1/push-token` | Register or replace token, platform, and APNs environment |
| `POST /v1/test-alert` | Rate-limited test push for this device only |

Use revision preconditions for settings saves; reject conflicts instead of silently overwriting newer configuration. Exclude local theme and desktop-only controls from the remote settings type.

### Required checks

- Core regression tests: pair selection, size feasibility, stale data, threshold crossing, configuration changes, and alert copy.
- Service integration tests: device isolation, invalid/revoked credentials, persistence, restart behavior, push retries, expiry, and invalid tokens.
- Network tests: upstream timeout, throttling, malformed responses, VPS regional blocks, and recovery.
- Native tests: clean install, credential persistence, denied permissions, token rotation, offline recovery, and notification taps from cold start.
- Physical-device tests: foreground, background, locked screen, and Android force-stop/reopen behavior.
- Mac regression check: popup, tray, settings persistence, alerts, and release build.
- Installation checks: install the exact signed APK and IPA delivered, then verify live data and push delivery.

Report provider acceptance separately from observed device delivery. Push timing and delivery are subject to OS, network, and user settings; do not claim guaranteed or exactly-once delivery.

## 5. Handoff and completion criteria

The implementing agent must:

1. Read this document and applicable repository instructions before changing code.
2. Complete milestones sequentially and record evidence after each.
3. Keep credentials out of Git, logs, screenshots, and artifact reports.
4. Document exact build commands, tool versions, installation steps, Dokploy deployment, credential rotation, and recovery.
5. Distinguish implemented code, generated artifacts, installed builds, and verified background notifications.

The task is complete when both signed artifacts install on Karim's devices, each device controls an independent monitor on Dokploy, and background alerts have been observed on both locked phones.

**Handoff assessment (2026-11-28): both signed artifacts exist and the iOS IPA is installed on the physical phone.** The core, service, native projects, remote client, secure storage, Binance web-request parity and ntfy fallback are implemented. Remaining: unlock/relaunch the final iPhone build, install the APK on a physical Android, install/subscribe in ntfy and observe a locked-screen alert, deploy on Dokploy (credentials/domain still needed), and optionally enroll in the paid Apple program for direct APNs.


Missing Apple membership, signing material, deployment access, or physical-device access must be recorded as a concrete release blocker; builds and mocked push tests alone do not establish completion.

## 6. Relevant skills to use or install

Load skills only when their milestone begins. Do not install entire skill collections or introduce another application framework to follow a skill. Local paths below were verified in Karim's environment; another agent should locate the equivalent `SKILL.md` if its skill roots differ.

### Primary skill — `tauri-v2` (already available)

**Use for:** Milestones 1, 3, and 5, and release configuration in Milestone 6. Read before changing Cargo features, the Tauri entrypoint, IPC commands, capability files, native plugins, or platform build configuration.

**Read:** `/Users/karimboubouh/.agents/skills/tauri-v2/SKILL.md`

Apply its guidance on the mobile entrypoint, platform-specific dependencies, plugin support, command registration, and explicit permissions. Verify Swift/Kotlin integration against [Tauri mobile plugin documentation](https://v2.tauri.app/develop/plugins/develop-mobile/). The existing local notification plugin is not a substitute for implementing APNs/FCM registration and remote delivery.

### Recommended addition — `rust-async-patterns` (install if missing)

**Use for:** Milestones 1 and 2: Tokio monitoring tasks, bounded concurrency, cancellation, graceful shutdown, timeouts, channels, and avoiding locks held across network awaits.

**Verified source:** [wshobson/agents — rust-async-patterns](https://skills.sh/wshobson/agents/rust-async-patterns). The directory reported approximately 22.5K installs and 42.9K repository stars when checked during planning. This is a community skill, not an official Rust/Tokio skill; popularity is not a correctness guarantee.

Install only this skill, after reading its source:

```bash
npx skills add https://github.com/wshobson/agents --skill rust-async-patterns
```

No skill was installed while preparing this plan. Do not copy example code without checking the installed Tokio/Rust versions. SQLite transactions, alert-state persistence, authorization, and APNs/FCM behavior still require their own implementation and tests.

### Mobile UI adaptation — `impeccable` (already available)

**Use for:** Milestone 4 only. Apply its `adapt` workflow and native adaptation reference to safe areas, keyboard behavior, scrolling, touch targets, accessible forms, and offline/permission states. Preserve CrossRate's current identity and information hierarchy; this is a platform adaptation, not a redesign.

**Read:** `/Users/karimboubouh/.agents/skills/impeccable/SKILL.md`

Follow the skill's context-loading and adaptation instructions before UI edits. Perform bounded visual checks on the actual iOS/Android surfaces.

### React implementation — `vercel-react-best-practices` (already available)

**Use for:** React changes in Milestone 4: effect cleanup, listener lifetime, avoiding overlapping refresh requests, stale-response handling, and controlling rerenders.

**Read:** `/Users/karimboubouh/.agents/skills/vercel-react-best-practices/SKILL.md`

Apply only relevant React/client rules. CrossRate uses Vite, not Next.js; do not add Next.js, server components, SWR, or another data layer just to match examples.

### Supplemental UI verification — `playwright` (already available)

**Use for:** Browser-based checks of the shared React UI: viewport layouts, connection forms, validation, and stale/error states. Keep these checks supplemental to native device verification.

**Read:** `/Users/karimboubouh/.codex/skills/playwright/SKILL.md`

Playwright cannot establish that a signed IPA/APK installs, native secure storage works, Android Back behaves correctly, or background push reaches a locked device. Those remain physical-device acceptance checks.

### Deployment and platform sources

Use [official Dokploy documentation](https://docs.dokploy.com/docs/core/docker-compose) for deployment and persistence, and official Apple/Firebase documentation for push and signing. No additional generic Docker/DevOps skill is required for this single-service deployment.

Do not load Expo/EAS, React Native, Next.js, or Kubernetes skills for this architecture. The planned deliverable remains Tauri + Rust + React, with one Docker service on Dokploy.

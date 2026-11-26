# CrossRate mobile build report

Generated: 2026-11-26T05:45:29Z  
Source commit: `108eb78` plus the Milestone 5/6 working-tree changes described below  
Version: `0.1.2`

## Artifacts

| Artifact | Status | Notes |
|---|---|---|
| `CrossRate-0.1.2-android-arm64.apk` | **Signed release APK** | arm64-v8a, minSdk 29, targetSdk 37, release keystore |
| `SHA256SUMS` | Present | SHA-256 of the APK above |
| `CrossRate-0.1.2-ios.ipa` | **Not produced** | Apple membership/provisioning/APNs credentials unavailable |

Android APK SHA-256:

```text
abdff98c2f39973312617154c468d6f42f0379ae4f5186246b7d92932764e751  CrossRate-0.1.2-android-arm64.apk
```

APK signature (public certificate material only):

```text
V2 Signer: DN: CN=CrossRate, OU=Mobile, O=CrossRate, L=Dubai, C=AE
SHA-256: 418ddc5a2f1134a106e3bb8af5ea94adc45b58085ed960cbe1034484b17c4d0a
SHA-1:   2de5ad1a436d0f2058792fd934de9709e90d7243
```

The release keystore and passwords are stored outside Git under
`~/.crossrate/release/`; `src-tauri/gen/android/keystore.properties` is ignored.
Losing that keystore changes the update identity.

## Verification performed

- `pnpm build`: TypeScript + Vite production build passes.
- `cargo test --workspace`: core 47 passed (2 live tests ignored), service unit
  6 passed, service integration 12 passed, Tauri host tests pass.
- Package: `com.crossrate.mobile`, versionName `0.1.2`, minSdk 29, arm64-v8a.
- APK installed on an arm64 API 36 emulator with no crash; connection screen
  rendered after a clean install. The same signed artifact is the final build in
  this report.
- Earlier debug build (same app code) was used for the full Milestone 4 run:
  real server data, Keychain/Keystore persistence, settings save, offline cache
  and recovery, Android Back handling.
- Signed iOS simulator build (`aarch64-sim`) installed on iPhone 17 / iOS 27.2:
  - real server data rendered (AED→MAD, alert active, live offers)
  - credentials stored through the Keychain plugin
  - cold relaunch without a seed opened the dashboard from Keychain
  - this is a simulator install, not a signed device IPA

- `pnpm tauri ios build --debug --target aarch64 --no-sign` produced an unsigned
  device archive at `src-tauri/gen/apple/build/arm64/CrossRate.ipa`
  (`SigningIdentity` empty). It contains the Swift `CrossrateMobilePlugin` and
  push methods, but it is **not installable** and is not listed as a release
  artifact.
- `pnpm tauri ios build --debug --target aarch64-sim` (signed simulator build)
  and the iOS simulator run are described above.
- Android notification permission prompt was observed on the emulator.
- No push delivery was verified: no APNs key, Apple team, Firebase
  `google-services.json`, or FCM service account was available.

## Build commands

```bash
pnpm install
pnpm build
cargo test --workspace
pnpm android:build                 # signed arm64 release APK
pnpm ios:build                     # would require Apple signing; currently blocked
```

Toolchain: Rust 1.97.1, Node 25.9.0, pnpm 11.12.0, Tauri CLI 2.12.6,
Xcode 27.2 (27B52), CocoaPods 1.16.2, JDK 21.0.11, Android NDK 27.1.12297006.

## Not claimed

- A signed iOS IPA, TestFlight/App Store build, or physical-device install.
- APNs or FCM delivery, including locked-screen/background delivery.
- Dokploy deployment or the VPS regional provider check (Docker Desktop could
  not start/build in this environment).
- Android release installation on a physical phone (emulator only).

See `docs/DEPLOYMENT.md` for deployment, signing, rotation, backup and rollback.

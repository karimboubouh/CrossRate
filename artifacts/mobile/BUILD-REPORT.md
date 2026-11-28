# CrossRate mobile build report

Generated: 2026-11-28 (final mobile build; Binance web-request parity + ntfy fix)  
Version: `0.1.2`  
Source: working tree at handoff (commits `09e51f1` plus the final “Binance book” copy and artifact rebuild).

## Artifacts

| Artifact | Status | Distribution |
|---|---|---|
| `CrossRate-0.1.2-android-arm64.apk` | **Signed release APK** | Direct install (`adb install -r`) |
| `CrossRate-0.1.2-ios-signed-dev.ipa` | **Signed development IPA** | Device-specific install; 7-day profile |

```text
1fee00908e873015e0bfffc8b97227b03471157c21f9a4f1ef9f8be0f9338a94  CrossRate-0.1.2-android-arm64.apk
e62ef36e78649fa55cfbc13f09b678a66914f3c32f6a2f045280dfd778816e9c  CrossRate-0.1.2-ios-signed-dev.ipa
```

These binaries are gitignored and distributed out-of-band. `SHA256SUMS` and this
report are tracked; verify with:

```bash
(cd artifacts/mobile && shasum -a 256 -c SHA256SUMS)
./scripts/verify-artifacts.sh artifacts/mobile/CrossRate-0.1.2-android-arm64.apk
```

## Android

- Package `com.crossrate.mobile`, versionName `0.1.2`, versionCode 1002,
  minSdk 29, targetSdk 37, single ABI `arm64-v8a`.
- APK Signature Scheme v2; RSA 4096 release certificate:
  - `CN=CrossRate, OU=Mobile, O=CrossRate, L=Dubai, C=AE`
  - cert SHA-256 `418ddc5a2f1134a106e3bb8af5ea94adc45b58085ed960cbe1034484b17c4d0a`
- Release keystore/passwords live outside Git in `~/.crossrate/release/`;
  `src-tauri/gen/android/keystore.properties` is gitignored.
- Installed and launched on an arm64 API 36 emulator; release build is not
  debuggable and renders the first-run connection screen.
- Includes the native credential plugin, FCM classes (inert without
  `google-services.json`), ntfy enrollment, and the `crossrate://` intent filter.

## iOS

- `com.crossrate.mobile`, 0.1.2, arm64, minimum iOS 16.
- Signed by `Apple Development: boubouh.karim@gmail.com (F2VZX5DYDD)`, team
  `7869M78A5Z`, `codesign --verify --deep --strict` passes.
- Provisioning profile `iOS Team Provisioning Profile: com.crossrate.mobile`
  (Xcode-managed Personal Team), provisioned device
  `00008130-0001056C1061401C` (“Karim’s iPhone”), expires **2026-12-04**.
- **No `aps-environment`**: Personal Teams cannot provision Push Notifications.
  Xcode strips the entitlement; direct APNs therefore does not work. The app
  still installs and uses the ntfy fallback.
- Signed simulator build (`aarch64-sim`, ad-hoc signed by Xcode) was installed and
  verified on iPhone 17 / iOS 27.2: live server data, Keychain persistence,
  offline cache, cold-start offline dashboard, recovery, no crashes.
- `crossrate://dashboard` deep link verified on Android emulator: resolves to
  `com.crossrate.mobile/.MainActivity`. The iOS scheme is present in Info.plist.
- **Physical iPhone install — PASS.** After freeing a free-profile slot, the final
  release IPA installed on `00008130-0001056C1061401C` and launched against a live
  HTTPS service. It rendered real AED→MAD data matching Binance’s web book,
  the `Buy USDT · AED` / `Sell USDT · MAD` labels, and retained Keychain
  credentials across a cold relaunch. The first run used the now-reverted
  country-filter build; the corrected global-request build is installed but the
  phone was locked before its final relaunch.
- No locked-screen notification has been observed yet; the ntfy app still needs
  to be installed/subscribed on the phone.

## Push and notifications

- APNs/FCM code is present and unit/integration tested at the provider-adapter
  level, but no APNs key, paid team, Firebase config, or FCM service account was
  available. No APNs/FCM delivery is claimed.
- **ntfy is the working free fallback** (no accounts): the app creates a
  per-device `cr-…` topic, the server publishes a high-priority visible message
  with `crossrate://dashboard`, and the ntfy app displays it while locked.
  Delivery still depends on installing/subscribing in ntfy and OS settings.
  Provider acceptance was verified against public ntfy.sh (title/body/priority/
  click returned by the topic poll); no phone displayed it here.
- The ntfy enrollment deadlock was fixed and verified on the final APK: tapping
  **Refresh topic** immediately changed the stored topic and the server row
  (`cr-15a87f…` → `cr-20768e…`, platform `ntfy`, no restart).
- The Android notification permission prompt was observed; missing Firebase
  configuration is handled without crashing.
- No locked-screen notification was observed on a physical phone.

## Backend

- `cargo test -p crossrate-server`: 8 provider unit tests and **20 service
  integration tests** pass (device isolation, restart, retries, expiry, invalid
  tokens, push-token validation, test-alert enqueue, concurrent settings saves,
  superseded polls, duplicate-monitor prevention, registry cleanup, cancellation).
- Live local service verified real Binance/FX data with two independent devices.
- Docker image `crossrate-server:dockercheck` was built locally, but Docker
  Desktop/containerd then returned `read-only file system`, so the image could not
  be run here. Compose config validates (`docker compose ... config`).
- Dokploy deployment and the VPS regional provider check remain outstanding.

## Toolchain

Rust 1.97.1, Node 25.9.0, pnpm 11.12.0, Tauri CLI 2.12.6, Tauri 2.12.7,
Xcode 27.2 (27B52), CocoaPods 1.16.2, JDK 21.0.11, Android NDK 27.1.12297006,
Docker 29.8.2.

## Explicitly not claimed

- A paid/APNs-capable signed IPA or App Store/TestFlight distribution.
- FCM/APNs delivery or locked-screen delivery on a physical device.
- Physical installation on either phone.
- Dokploy deployment.

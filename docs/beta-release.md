# Halo beta: building, installing and TestFlight

Version **0.9.0** (`MARKETING_VERSION` in `app/project.yml`). `scripts/archive.sh` sets the build number to the commit count (`git rev-list --count HEAD`), so it goes up with every commit. Set `BUILD_NUMBER=` to override it.

What's still missing for the beta: `docs/beta-readiness.md`.

## Before you trust it with real data

1. Write the Recovery Key down when you create the vault. It's the only way in if you forget the passphrase.
2. After importing your connections, choose **Settings ▸ Backups ▸ Export Backup…** and save the file somewhere off this Mac, such as iCloud Drive or another disk. The backup is encrypted: it opens with the passphrase or Recovery Key it was made with.
3. Export again after big changes. Halo also keeps a snapshot each day you unlock it, for 7 days (Settings ▸ Backups).

## Mac: a signed build for daily use (tonight)

This Mac already has both signing identities for team `Z4JCFHY88D`: **Developer ID Application** and **Apple Development**.

```bash
scripts/archive.sh
```

This builds the Rust xcframework, generates the project, archives a Release build with the real entitlements (`Halo-macOS.entitlements`: sandbox, network, user-picked files and the Keychain group, not `-adhoc`), and exports it signed with Developer ID to `build/export/mac/Halo.app`. Then:

1. Quit Halo if it's running, and drag `build/export/mac/Halo.app` into `/Applications`, replacing the old copy.
2. Open it. It was built on this Mac, so it carries no quarantine flag and Gatekeeper doesn't ask for notarization.

**If the export fails with a provisioning error:** the Keychain group needs a provisioning profile, which Xcode makes automatically (`-allowProvisioningUpdates`) when it's signed in. Open Xcode ▸ Settings ▸ Accounts, check that your Apple ID is there with team Z4JCFHY88D, and run the script again.

**A development-signed build instead** (runs only on Macs registered to the team; Xcode registers this one):

```bash
scripts/archive.sh --development
```

**Notarizing**, which you only need for copying the app to another Mac. Do this once in Terminal yourself. It asks for an app-specific password from appleid.apple.com, so don't paste it anywhere else:

```bash
xcrun notarytool store-credentials halo-notary --apple-id YOUR_APPLE_ID --team-id Z4JCFHY88D
```

```bash
scripts/archive.sh --notarize halo-notary
```

### Upgrades and the vault's location

The vault is one SQLite file, `halo.sqlite`. In a sandboxed Mac build it lives at:

```
~/Library/Containers/com.spencermcguire.halord/Data/Library/Application Support/Halo/
```

On iPhone and iPad it's in the app's own container (`Library/Application Support/Halo/`). The vault key is cached in the data-protection Keychain under the access group `Z4JCFHY88D.com.spencermcguire.halord`, service `com.spencermcguire.halord.vault`, account `vault-key`.

- **A newer build over an older one keeps the vault**, as long as the bundle ID (`com.spencermcguire.halord`), the team and sandboxing stay the same. Every build path here (Xcode Run, Developer ID, development, TestFlight) uses the same bundle ID and the same sandbox container.
- **Switching how a Mac build is signed** (for example Developer ID to TestFlight) can show a one-time macOS prompt asking whether Halo may access its data. Choose Allow.
- **If the Keychain item is lost** (another signing team, or a restored device), Face ID or Touch ID simply isn't offered. Unlock once with the passphrase and it's saved again. The vault itself isn't affected.
- **Deleting the app on iPhone or iPad deletes its vault.** Export a backup first.
- A database from a **newer** Halo refuses to open in an older one ("needs a newer version") instead of being changed. Schema migrations copy the file to `halo.pre-vN.bak` first.

Never change `PRODUCT_BUNDLE_IDENTIFIER`, `DEVELOPMENT_TEAM`, the sandbox entitlement, `LaunchConfig`'s data folder or `KeychainVault.service`. Any of these would leave existing vaults behind.

## iPhone and iPad from Xcode

1. Build the Rust side and the project:

   ```bash
   scripts/build-xcframework.sh && xcodegen generate --spec app/project.yml
   ```

   ```bash
   open app/Halo.xcodeproj
   ```
2. Connect the device by cable, or pair it over Wi-Fi in Window ▸ Devices and Simulators. On the device, turn on **Settings ▸ Privacy & Security ▸ Developer Mode** (it restarts).
3. In Xcode, choose the Halo scheme and your device as the destination. Signing is automatic with team Z4JCFHY88D, and the first run registers the device.
4. For a fast build like daily use: Product ▸ Scheme ▸ Edit Scheme ▸ Run ▸ Build Configuration ▸ **Release**. Then Product ▸ Run (⌘R).
5. The profile lasts a year on the paid team. Reinstalling from Xcode over the existing app keeps its vault.

**Until sync lands**, each device has its own vault. To start one with the Mac's data, export a backup on the Mac into iCloud Drive. Then on the iPhone or iPad, choose **Restore from Backup…** on the Welcome screen, pick the file in Files, and unlock with the Mac vault's passphrase. Changes after that don't sync, so pick one device to edit on. When sync arrives, the "Join vault" flow replaces this.

An `.ipa` for registered devices without opening Xcode:

```bash
scripts/archive.sh --ios --development
```

## TestFlight

These are Apple account steps that only you can do.

### One time, in App Store Connect (appstoreconnect.apple.com)

1. **Identifiers:** on developer.apple.com ▸ Certificates, Identifiers & Profiles ▸ Identifiers, check that `com.spencermcguire.halord` exists. Xcode's automatic signing usually registers it. Its capabilities should match the entitlements. The iCloud work adds iCloud (CloudKit) with the container `iCloud.com.spencermcguire.halord`.
2. **App record:** Apps ▸ **+** ▸ New App.
   - Platforms: iOS and macOS. One record with a universal purchase covers iPhone, iPad and Mac.
   - Name: "Halo". If that's taken, try "Halo Remote Desktop".
   - Primary language: English (U.S.).
   - Bundle ID: `com.spencermcguire.halord`.
   - SKU: `halord`.
   - User Access: Full.
3. **TestFlight ▸ Internal Testing:** create a group, for example "Me", and add yourself. Internal testers need no Beta App Review.

### Each build

1. Commit, then archive and export for App Store Connect:

   ```bash
   scripts/archive.sh --ios
   ```

   ```bash
   scripts/archive.sh --app-store
   ```

   The second command is for the Mac. Each one archives a single platform.
2. Upload: open Xcode ▸ Window ▸ Organizer, select the archive (`build/archive/Halo-ios.xcarchive` or `Halo-mac.xcarchive`, which Organizer also lists) and choose **Distribute App ▸ App Store Connect ▸ Upload**. Or drag the exported file into Transporter.
3. **Version and build:** every upload of 0.9.0 needs a higher build number than the one before. The commit count does this, as long as you commit between uploads. For the release after the beta, raise `MARKETING_VERSION`.
4. **Export compliance**, asked on each build until the Info.plist answers it:
   - Halo implements standard algorithms itself (XChaCha20-Poly1305 and Argon2id for the vault; TLS, SSH and VNC/RDP security through Rust libraries), in addition to Apple's.
   - Answer: uses encryption, **Yes**. Proprietary or non-standard algorithms, **No**. Standard algorithms instead of, or in addition to, Apple's operating system, **Yes**. Then answer the distribution-in-France question.
   - This is mass-market encryption (category 5D992.c). Apple's documentation says such apps don't need an export-compliance code, but the US may require a yearly self-classification report once the app is distributed. Check Apple's current "Complying with Encryption Export Regulations" page; this isn't legal advice.
   - Once you've answered, you can skip the question on later builds by adding `INFOPLIST_KEY_ITSAppUsesNonExemptEncryption: YES` to `app/project.yml`, plus any `ITSEncryptionExportComplianceCode` Apple gives you.
5. **App icon check:** the asset catalog has the iOS 1024 × 1024 icon (no alpha, which App Store Connect requires) and every Mac size from 16 pt to 512 pt @2x. Validation in Organizer catches anything missing before upload.
6. When processing finishes (about 10–30 minutes), add the build to the internal group, then install it with the **TestFlight** app on the iPhone, iPad and Mac.

### After sync lands: CloudKit Production schema

TestFlight and App Store builds, and Developer ID Mac builds, all use CloudKit's **Production** environment. Builds run from Xcode use **Development**. Before the first TestFlight build with sync:

1. Run a development build that creates every record type and field the sync code uses (the iCloud sync work's checklist names them).
2. In CloudKit Console (icloud.developer.apple.com) ▸ `iCloud.com.spencermcguire.halord` ▸ Schema, choose **Deploy Schema Changes…** and deploy to Production.
3. Production schemas can only be added to, never changed or removed, so deploy only once the record types are final.
4. Data in the Development environment doesn't carry over to Production. TestFlight installs start with an empty iCloud vault and upload the local one, as the sync design describes.

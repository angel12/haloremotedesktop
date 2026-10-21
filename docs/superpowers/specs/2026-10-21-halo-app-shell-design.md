# Halo App Shell — Design

**Status:** Design approved, 2026-10-21
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This document is step 3 of its build order and refines §2, §4, §7 and §8 of it for this milestone.
**Inputs:** `docs/superpowers/2026-10-20-core-foundation-followups.md` (the "before the App Shell" items) and `docs/superpowers/spikes/2026-10-20-cksyncengine-uniffi.md` (UniFFI and threading lessons).

## 1. Goal and scope

The goal is a native Halo app for macOS, iPadOS and iOS, built on the Rust core, that works as a **local** connection manager. You can create a vault, lock and unlock it with Face ID or Touch ID, and build your tree of folders, computers, connections and inherited credentials. It does not connect to anything and does not sync.

**In scope**
- Vault hardening in the core crates (§3).
- The `halo-ffi` crate (§4).
- The XCFramework build and the XcodeGen project (§2).
- The vault flows (§5).
- The tree with search, Favorites, Trash and Unfiled; the data-driven inspector; the credentials manager; Settings; banners; app icons (§6).
- A macOS CI job (§8).

**Out of scope:** sessions and protocols, so the centre column is a placeholder; sync, so "Join existing vault" stays disabled; Recents; import and export of connection files; revealing stored secrets.

**Decisions**

| Topic | Decision |
|---|---|
| Platforms | iOS 26, iPadOS 26 and macOS 26 minimum. Built with Xcode 27. |
| Bundle ID | `com.spencermcguire.halord` |
| Team | `Z4JCFHY88D` |
| iCloud container | `iCloud.com.spencermcguire.halord`. Reserved in entitlements now; unused until sync. |
| Project | XcodeGen `app/project.yml`. The `.xcodeproj` is generated and not committed. |
| Core ↔ UI | One coarse UniFFI object, `HaloCore`, with view-shaped queries and commands. All logic stays in Rust. |
| Secrets across the FFI | Write-only, except the vault key handed to Swift for the Keychain (`KeyHandoff`). |
| CI | The existing Linux job, plus a new `apple` job on the self-hosted runner labelled `macos`. |
| Delivery | Two plans: **A** (foundations for the app) and **B** (working connection manager). See §9. |

## 2. Repository layout

```
crates/ffi/                   halo-ffi: UniFFI proc-macros over core-model/vault/store
  src/lib.rs                  uniffi::setup_scaffolding!(), re-exports
  src/core.rs                 HaloCore object (lifecycle, locking, listener)
  src/tree.rs                 tree queries + commands (Plan B)
  src/inspector.rs            InspectorModel + settings schema (Plan B)
  src/credentials.rs          credential queries + commands (Plan B)
  src/error.rs                HaloError
  src/bin/uniffi-bindgen.rs   bindgen entry point
scripts/build-xcframework.sh  builds target/HaloCore.xcframework + app/Generated/*.swift
scripts/make-icons.sh         renders app icons from design/icon/halo-icon.png (Plan B)
app/project.yml               XcodeGen: target "Halo" (iOS/iPadOS/macOS), HaloTests, HaloUITests
app/Halo/                     SwiftUI sources (see §6)
app/Halo/Resources/           Assets.xcassets, Halo.entitlements, Info.plist
app/Generated/                UniFFI Swift output (generated, git-ignored)
.gitea/workflows/ci.yml       + `apple` job
```

- **Rust deployment targets:** the XCFramework is built with `IPHONEOS_DEPLOYMENT_TARGET=26.0` and `MACOSX_DEPLOYMENT_TARGET=26.0`.
- **Slices:** `aarch64-apple-ios`, `aarch64-apple-ios-sim`, and a fat `aarch64` + `x86_64-apple-darwin` macOS slice.
- **Toolchain:** rustup at `/opt/homebrew/opt/rustup/bin` locally. CI installs rustup when it's missing.

## 3. Vault hardening (core crates)

### 3.1 Header key check (MAC)

- **Field:** `VaultHeader` gains `key_check: Vec<u8>`. It is an `Envelope` sealed with the **vault key**, with `record_type = "vault-header/check"` and `record_id = vault_id`.
- **AAD:** a canonical serialization of every other header field, in this fixed order: `version`, `vault_id`, `key_id`, `passphrase_kdf`, `recovery_kdf`, `passphrase_salt`, `recovery_salt`, `wrapped_by_passphrase`, `wrapped_by_recovery`. Each field is length-prefixed and big-endian.
- **Plaintext:** the constant `b"halo-vault-v1"`.
- **New function:** `VaultHeader::verify_key(&self, key: &VaultKey) -> Result<(), VaultError>`. It returns `WrongVaultKey` when the key doesn't open the check, and `Malformed` when the plaintext is wrong.
- **When it's written:** by `create_vault` and `change_passphrase`.
- **When it's checked:**
  - after every unwrap inside `unlock_with_passphrase` and `unlock_with_recovery`;
  - by `HaloCore` on a Keychain unlock, before anything is loaded.
- **What it catches:** tampering with the KDF settings, salts or version, a header taken from another vault, and a Keychain key from a different vault.
- **New error:** `VaultError::WrongVaultKey`.

### 3.2 Verified keys and quarantine

- **New `Repository` constructors:** `Repository::new_verified(store, key, key_id)`, used after a successful `verify_key`, and `new_unverified(...)`. The existing `new` is renamed to `new_unverified`.
- **Verified:** decrypt failures are corruption, so `load_tree` quarantines them, even if every row fails.
- **Unverified:** the existing guard applies. Zero successes and at least one `Decrypt` failure returns `WrongVaultKey` and quarantines nothing.
- **Parse failures:** count as successful decrypts for the guard, because the authenticated decryption itself succeeded.

### 3.3 KDF minimum for new vaults

- `KdfParams::MIN_CREATE = { m_cost_kib: 19_456, t_cost: 2, p_cost: 1 }`.
- `create_vault` and `change_passphrase` reject weaker parameters with `VaultError::WeakKdf`. "Weaker" means any field is below the minimum.
- Unlocking still accepts the read bounds (8 KiB–256 MiB, t 1–10, p 1–4).
- `KdfParams::INSECURE_FOR_TESTS` and a `create_vault_insecure_for_tests` path are compiled only under `cfg(test)` or the `test-support` cargo feature. `halo-ffi` enables that feature only for its tests and for UI-test builds (§7).

### 3.4 Recovery Key with checksum

- **Code format:** `key[16] ‖ SHA-256(key)[..2]` is base32-encoded (no padding) into 29 characters, shown as `XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX`.
- **Parsing:**
  - uppercase the input and drop anything that isn't alphanumeric;
  - map look-alikes: `0→O`, `1→I`, `8→B`;
  - then decode and verify the checksum.
- **Errors:**
  - `BadRecoveryKeyFormat`: wrong length or bad characters.
  - `RecoveryKeyTypo`: the checksum doesn't match. This is detected before the KDF runs.
  - `BadSecret`: the code is well-formed but unwraps nothing.
- **Compatibility:** none needed. No vault exists yet, so the 26-character format is simply replaced.

### 3.5 Store

- **Open:** `Store::open` sets `PRAGMA journal_mode=WAL` (via `pragma_update_and_check`) and `busy_timeout = 5000` ms.
- **New:** `Store::export_quarantine(&self, path: &Path) -> Result<usize, StoreError>`. It writes JSON Lines, one row per entry: `{qid, id, rtype, schema, deleted, remote_version, reason, at_ms, envelope_b64}`. Envelopes stay encrypted. It returns the number of rows written.
- **New:** `Store::quarantine_count()`.

### 3.6 Model

- `Node` gains `favorite: bool`. It is synced and defaults to `false` with `#[serde(default)]`. The schema stays v1, since nothing has shipped.
- `Tree::favorites() -> Vec<&Node>` returns live nodes with `favorite`, sorted by name.

## 4. `halo-ffi`: the `HaloCore` API

- **Crate:** `halo-ffi`, type `cdylib` + `staticlib` + `lib`, with UniFFI 0.32 proc-macros.
- **Interior:** `HaloCore` is `#[derive(uniffi::Object)]` and holds `Mutex<Inner>`. `Inner` holds:
  - the data directory;
  - the `Store`, or the `Repository` while unlocked;
  - the `VaultHeader`, kept in the store's `meta` under `vault_header`;
  - the in-memory `Tree` and credential index while unlocked;
  - the listener.
- **Listener rule:** release the lock before calling the listener. A test re-enters from the listener.

### 4.1 Lifecycle (Plan A)

```rust
#[uniffi::constructor] fn open(data_dir: String) -> Result<Arc<HaloCore>, HaloError>;
fn state(&self) -> VaultState;                       // NoVault | Locked | Unlocked
fn create_vault(&self, passphrase: String) -> Result<NewVaultInfo, HaloError>; // { recovery_code: String, key: KeyHandoff }
fn unlock_with_key(&self, key: Vec<u8>) -> Result<(), HaloError>;            // verify_key, then load
fn unlock_with_passphrase(&self, passphrase: String) -> Result<KeyHandoff, HaloError>;
fn unlock_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError>;
fn change_passphrase(&self, old: String, new: String) -> Result<(), HaloError>;
fn lock(&self);                                      // drops Repository/Tree, zeroizes key
fn status(&self) -> CoreStatus;                      // { quarantined: u32, unreadable: u32, newer_schema: u32 }
fn export_quarantine(&self, path: String) -> Result<u32, HaloError>;
fn set_listener(&self, listener: Option<Arc<dyn CoreListener>>);
// Plan B (Settings):
fn regenerate_recovery_key(&self, passphrase: String) -> Result<String, HaloError>; // async; new code, re-wraps the vault key, rewrites key_check

#[derive(uniffi::Record)] struct KeyHandoff { bytes: Vec<u8> }   // 32 bytes; Swift stores then drops it
#[uniffi::export(with_foreign)] trait CoreListener: Send + Sync { fn changed(&self, change: ChangeSet); }
#[derive(uniffi::Record)] struct ChangeSet { nodes: Vec<String>, structure: bool, credentials: bool, vault: bool }
```

- Argon2 makes `create_vault`, `unlock_with_passphrase`, `unlock_with_recovery` and `change_passphrase` slow, so they are exported as `async`. This uses UniFFI's async support; Swift sees `async throws`.
- **Errors:** `HaloError { kind: ErrorKind, message: String, retryable: bool }`, where `ErrorKind` is one of: `WrongPassphrase`, `RecoveryKeyTypo`, `RecoveryKeyFormat`, `WrongVaultKey`, `WeakPassphrase` (empty), `WeakKdf`, `Locked`, `NotFound`, `InUse`, `Invalid`, `Storage`, `Corrupt`, `Internal`. Panics surface as `Internal`.
- **Tests:** `open` and `create_vault` accept test KDF settings only when `halo-ffi` is built with `test-support`. UI tests use that through a launch argument (§7).

### 4.2 Tree (Plan B)

Ids are `String`s holding UUIDs.

```rust
fn children(&self, parent: Option<String>) -> Result<Vec<NodeRow>, HaloError>;
fn orphans(&self) -> Result<Vec<NodeRow>, HaloError>;
fn favorites(&self) -> Result<Vec<NodeRow>, HaloError>;
fn trash(&self) -> Result<Vec<NodeRow>, HaloError>;
fn search(&self, text: String) -> Result<Vec<SearchHit>, HaloError>;   // name/address/tag/notes, case-insensitive
fn path(&self, id: String) -> Result<Vec<String>, HaloError>;          // ancestor names, root first

struct NodeRow { id, parent_id: Option<String>, kind: NodeKindTag /* Folder|Host */, name, icon: Option<String>,
                 color: Option<String>, address: Option<String>, protocols: Vec<ProtocolTag>,
                 has_children: bool, favorite: bool, deleted: bool }
struct SearchHit { row: NodeRow, path: Vec<String> }

fn create_folder(&self, parent: Option<String>, name: String, position: Position) -> Result<String, HaloError>;
fn create_host(&self, parent: Option<String>, name: String, address: String,
               protocols: Vec<ProtocolTag>, position: Position) -> Result<String, HaloError>;
fn add_endpoint(&self, host: String, protocol: ProtocolTag) -> Result<String, HaloError>;
fn remove_endpoint(&self, host: String, endpoint: String) -> Result<(), HaloError>;
fn set_default_endpoint(&self, host: String, endpoint: String) -> Result<(), HaloError>;
fn rename(&self, id: String, name: String) -> Result<(), HaloError>;
fn move_nodes(&self, ids: Vec<String>, parent: Option<String>, position: Position) -> Result<(), HaloError>;
fn set_favorite(&self, ids: Vec<String>, favorite: bool) -> Result<(), HaloError>;
fn trash_nodes(&self, ids: Vec<String>) -> Result<(), HaloError>;     // soft delete, cascades in UI
fn restore_nodes(&self, ids: Vec<String>) -> Result<(), HaloError>;
fn empty_trash(&self) -> Result<u32, HaloError>;                      // local hard delete (sync later)

enum Position { Start, End, Before { id: String }, After { id: String } }
```

- **`move_nodes`:**
  - computes fractional keys in Rust, so siblings keep their relative order;
  - refuses cycles and non-folder parents with `Invalid`;
  - persists every moved node in one store transaction.
- **`empty_trash`:** removes trashed records locally. With no sync yet, that is a plain delete.
- **Notifications:** every command sends a `ChangeSet` naming the touched ids, with `structure = true` when parents or ordering changed.

### 4.3 Inspector (Plan B)

```rust
fn inspector(&self, target: Target) -> Result<InspectorModel, HaloError>;
fn set_field(&self, target: Target, key: String, value: FieldInput) -> Result<(), HaloError>;
fn set_credential(&self, target: Target, choice: CredChoice) -> Result<(), HaloError>;

enum Target { Node { id: String }, Endpoint { host: String, endpoint: String },
              FolderProtocol { id: String, protocol: ProtocolTag } }
struct InspectorModel { title: String, sections: Vec<Section> }
struct Section { id: String, title: String, fields: Vec<FieldModel> }
struct FieldModel { key: String, label: String, kind: FieldKind, value: FieldValue,
                    origin: OriginModel /* Own|Host|Folder{name,id}|BuiltIn */, inheritable: bool, overridden: bool }
enum FieldKind { Text { multiline: bool, placeholder: String }, Integer { min: i64, max: i64 }, Toggle,
                 Choice { options: Vec<ChoiceOption> }, Resolution, Color, Icon, Tags }
enum FieldValue { Text(String), Integer(i64), Bool(bool), Choice(String), Resolution { w: u32, h: u32 },
                  Tags(Vec<String>), None }
enum FieldInput { Set(FieldValue), Inherit }
enum CredChoice { Inherit, Saved { id: String }, Prompt, None }
```

**Settings schema**
- The schema lives in Rust, in `inspector.rs`. It is one table per protocol, mapping a `key` such as `rdp.display.resolution` to the label, kind, options, getter and setter on the `*Settings` structs from `core-model`.
- It also lists the General fields (`name`, `address`, `icon`, `color`, `notes`, `tags`) and the Credential field.
- `Resolution` is a combined control covering FitWindow, MatchDisplay and Fixed, with presets and a custom value.

**Sections by target**

| Target | Sections |
|---|---|
| Node | General, Credential, Connections (hosts only), Defaults (folders: one section per protocol) |
| Endpoint | the protocol settings plus port, address override and credential |
| FolderProtocol | that protocol's defaults on a folder |

**Values and origins**
- Each value and origin comes from `Tree::resolve`, or from the folder's own `Defaults` for folder targets.
- `overridden` is true when the target sets its own value, so the UI shows a reset-to-inherit button.

### 4.4 Credentials (Plan B)

```rust
fn credentials(&self) -> Result<Vec<CredentialRow>, HaloError>;
fn create_credential(&self, input: CredentialInput) -> Result<String, HaloError>;
fn update_credential(&self, id: String, input: CredentialUpdate) -> Result<(), HaloError>;
fn delete_credential(&self, id: String) -> Result<(), HaloError>;   // InUse if referenced; message lists names
fn credential_users(&self, id: String) -> Result<Vec<NodeRow>, HaloError>;

struct CredentialRow { id, name, username, domain: Option<String>, kind: CredKindTag /* Password|SshKey */, used_by: u32 }
struct CredentialInput { name, username, domain: Option<String>, secret: SecretInput }
struct CredentialUpdate { name: Option<String>, username: Option<String>, domain: Option<Option<String>>,
                          secret: Option<SecretInput> }                      // None = keep existing secret
enum SecretInput { Password { password: String }, SshKey { private_key: String, passphrase: Option<String> } }
```

- No query returns secret material.
- `used_by` counts references from any `CredRef::Saved`: host credentials, endpoint credentials and folder defaults (generic and per protocol).
- SSH private keys are validated with a light check: a PEM or OpenSSH header must be present.

## 5. Vault flows (Plan A)

1. **First run** (`NoVault`):
   - Welcome offers **Create vault** and **Join existing vault**. Join is disabled, captioned "Available when sync arrives".
   - Create: a passphrase field, then confirm. Empty is rejected, and a strength hint is shown. Rust derives the key while a progress view covers the screen.
2. **Recovery Key:**
   - The 6-group code is shown with Copy and Print / Save as PDF.
   - The user re-types the last group to continue, then confirms "I've saved it".
   - Swift stores `KeyHandoff.bytes` in the Keychain and the main window opens.
3. **Unlock** (`Locked`):
   - Face ID or Touch ID is prompted automatically when the lock screen appears.
   - The Keychain read returns the key, then `unlock_with_key`.
   - If biometrics are cancelled or fail, or the item is missing: "Use passphrase", then "Use Recovery Key".
   - A successful passphrase or Recovery Key unlock rewrites the Keychain item.
   - `WrongVaultKey` from a Keychain key means a stale item. Delete it and fall back to the passphrase.
4. **Auto-lock:**
   - Default is 5 minutes in the background. Choices: immediately, 1, 5, 15 or 60 minutes, and "never" (macOS only).
   - Locking calls `lock()` and shows `LockView`.
   - The app-switcher snapshot is always blurred, using a privacy overlay while the scene is inactive.
   - The setting is per device, in `UserDefaults`.
5. **Change passphrase** (Settings, Plan B): old passphrase, new passphrase twice, `change_passphrase`. The vault key and the Keychain item don't change.

**Keychain:**
- `kSecClassGenericPassword`, service `com.spencermcguire.halord.vault`, account `vault_id`.
- Access control: `SecAccessControlCreateWithFlags(.whenUnlockedThisDeviceOnly, .userPresence)`.
- Not synchronizable.
- On macOS it uses the data-protection keychain (`kSecUseDataProtectionKeychain`).

## 6. Swift app

### 6.1 Modules (`app/Halo/`)

| Folder | Responsibility |
|---|---|
| `Core/` | `CoreStore` (`@MainActor @Observable`) wraps `HaloCore`, holds the cached rows, the selection and the inspector model, and refreshes on `ChangeSet`. `CoreBridge` turns listener callbacks into `Task { @MainActor … }`. `KeychainVault`, behind the `VaultKeyStore` protocol. `AutoLock`. `ErrorPresenter` maps `HaloError` to user text. |
| `Vault/` | `WelcomeView`, `CreateVaultFlow`, `RecoveryKeyView`, `LockView`, `PassphraseUnlockView`, `RecoveryUnlockView` |
| `Tree/` | `SidebarView` (outline, search, Favorites, Unfiled, Trash), `NodeRow`, drag-and-drop (`Transferable` node ids), context menus |
| `Inspector/` | `InspectorView` (generic), `FieldRow` (one control per `FieldKind`), `OriginLabel`, `EndpointsSection`, `CredentialPicker` |
| `Credentials/` | `CredentialsView`, `CredentialEditor` (write-only secrets, SSH key import from a file) |
| `Settings/` | Auto-lock, change passphrase, **Regenerate Recovery Key** (the old code can't be shown again; this asks for the passphrase, creates a new code and shows the same confirmation gate as setup), quarantine export, diagnostics export |
| `Platform/` | Mac and iPad `NavigationSplitView` (sidebar · detail placeholder · inspector), iPhone `NavigationStack` drill-down with a full-screen inspector form, Mac `Commands` and keyboard shortcuts |

**Scope notes:**
- Snapshot restore and prune in Settings are deferred, because they need app-level scheduling. The Settings item says so.
- The diagnostics export is a zip with the app version, the `CoreStatus` counts and the last 500 log lines, with no secrets and no addresses.

### 6.2 Main window (Plan B)

- **Centre column:** a placeholder detail showing the selected computer's summary (address, connections, effective credential name) with **disabled** Connect buttons and the caption "Sessions arrive in the next milestone".
- **Sidebar:** Favorites at the top, then the tree. Unfiled appears only when there are orphans; Trash is at the bottom.
  - **Search** replaces the outline with hits and their paths.
  - **Context menu:** New Folder, New Computer, Add Connection, Rename, Favorite, Move to Trash; Restore and Empty Trash in Trash.
  - **Drag and drop:** multi-select on Mac and iPad. iPhone uses Edit mode plus "Move to…".
- **Shortcuts:** ⌘N new computer, ⇧⌘N new folder, ⌫ move to Trash, ⌥⌘I toggle the inspector, ⌘F search.
- **Banners** at the top of the sidebar:
  - "N items couldn't be read" with an Export button;
  - "N items need a newer version of Halo";
  - transient errors, with Retry when `retryable`.

### 6.3 Icons (Plan B)

`scripts/make-icons.sh` uses `sips` plus a small Swift or Core Image script, run locally and committed:
- **macOS:** the transparent artwork on a light rounded tile, following Apple's macOS grid (an 824×824 tile with corner radius ≈185, centred on a 1024 canvas, artwork at about 80% of the tile), exported as an `AppIcon` with every macOS size.
- **iOS / iPadOS:** a 1024×1024 opaque image with the artwork centred at about 80% on a solid light background, with no rounded corners because iOS applies the mask.
- **Liquid Glass:** if Icon Composer's `.icon` format can be produced from separate halo and monitor layers, use it for the iOS 26 / macOS 26 dynamic styles. Otherwise ship the asset catalog icons. The finding goes in the plan's report.

## 7. Testing

| Layer | Coverage |
|---|---|
| Vault hardening (Rust) | Tampering with the KDF settings, salts or version fails `verify_key`. A key from another vault gives `WrongVaultKey`. A verified key plus a corrupt row quarantines, while an unverified key with all rows failing gives `WrongVaultKey`. `MIN_CREATE` is enforced on create and change, not on unlock. Recovery codes round-trip; a one-character typo gives `RecoveryKeyTypo`; look-alikes map. The export contains no plaintext. WAL is active. |
| `halo-ffi` (Rust) | Lifecycle (create, lock, unlock with key, passphrase and Recovery Key, change passphrase, stale-key path). Tree commands and queries. Inspector values, origins and overrides across folder, host and endpoint. Credential usage counts and the `InUse` refusal. Search, Favorites, Trash. Correct `ChangeSet`s. Listener re-entrancy with no deadlock. No query returns secret bytes. |
| Bindings (XCTest) | A smoke test through the generated Swift API: create, lock, unlock, CRUD, error mapping. |
| `CoreStore` (XCTest) | Refresh on a `ChangeSet`. Auto-lock with an injected clock. The unlock fallback chain with a fake `VaultKeyStore`. |
| UI (XCUITest, macOS + iOS Simulator) | (1) Create a vault, the Recovery Key gate, the main window. (2) Add a folder and a computer; set a folder default and see "↳ from" on the child. (3) Lock, then unlock with the passphrase. (4) Trash and restore. (5) Search. Launch arguments `-HaloTestDataDir <tmp>` and `-HaloTestKdf 1` (only honoured in builds with `test-support`). |
| Manual | Face ID on the iPhone, Touch ID on the Mac, auto-lock and blur, the icons on the Home Screen, Dock and Finder, iPad Split View. |

## 8. CI

- **Existing `rust` job (Linux):** unchanged.
- **New `apple` job:** `runs-on: macos`, with `needs: rust`. Steps:
  1. Check out.
  2. Install rustup and the targets `aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-darwin` when they're missing.
  3. `brew install xcodegen` when it's missing.
  4. `scripts/build-xcframework.sh`.
  5. `xcodegen generate --spec app/project.yml`.
  6. `xcodebuild test` for `-destination 'platform=macOS'` and for an iOS 26 simulator, with `CODE_SIGNING_ALLOWED=NO` for macOS unit tests and simulator signing.
  7. Upload `*.xcresult` on failure.
- **Caching:** cache `~/.cargo/registry` and `target/` keyed on `Cargo.lock`.

## 9. Plans

**Plan A — Foundations for the app**
1. §3 vault hardening.
2. `halo-ffi` lifecycle and errors (§4.1).
3. `build-xcframework.sh`, `project.yml`, entitlements and Info.plist.
4. Swift `Core/` and `Vault/` with a placeholder main window.
5. The CI `apple` job.

Done when: the app installs on the Mac and the iPhone; you can create a vault, confirm the Recovery Key, and lock and unlock with Face ID or Touch ID and with the passphrase; the Rust, XCTest and the UI tests for flows (1) and (3) pass; CI is green.

**Plan B — Working local connection manager**
1. §4.2–4.4.
2. The `favorite` field.
3. §6.2 sidebar, inspector and credentials UI.
4. Settings (change passphrase, Recovery Key, quarantine and diagnostics export).
5. Banners.
6. Icons (§6.3).
7. iPhone layouts.
8. UI tests (2), (4) and (5).

Done when: you can build a real tree with inherited credentials and settings on all three platforms, and CI is green.

**Execution:** both plans run subagent-driven, using the tool-restricted `rust-implementer` and `rust-reviewer` agents, from a fresh session so those agents load.

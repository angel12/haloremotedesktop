# Halo Remote Desktop Privacy Policy

*Effective December 10, 2026*

Halo Remote Desktop ("Halo") is an app for iPhone, iPad and Mac that connects to your own computers over SSH, VNC, RDP and similar protocols. This policy explains what happens to your information when you use it.

**In short: Halo doesn't collect any information about you. The developer has no servers that receive your data, and the app contains no analytics, advertising or tracking.**

## What Halo stores, and where

Halo keeps your connections, folders and credentials in an encrypted vault. The vault is encrypted with a key derived from your passphrase, and you choose where it lives:

- **On your device only.** The vault is stored in the app's private storage on your iPhone, iPad or Mac.
- **In your iCloud account.** If you turn on iCloud sync, the encrypted vault is stored in your own private iCloud database (CloudKit) so your devices can share it. Apple stores this data under its own [privacy policy](https://www.apple.com/legal/privacy/). The developer can't access your iCloud data.
- **On a Halo server you choose.** If you sign in to a Halo server, your vault syncs with that server. Halo servers are run by you or your organization, not by the developer. Your vault is encrypted on your device before it's sent, so the server stores only encrypted data, and vaults shared with a team are end-to-end encrypted too. Whoever runs the server controls its accounts and logs.

Your passphrase is never stored or sent anywhere. If you turn on Face ID or Touch ID, the vault key is saved in your device's Keychain, protected by the device and usable only on that device.

## Connections to your computers

When you open a connection, Halo connects directly from your device to the computer you entered, without passing through the developer. Halo sends that computer your keyboard, mouse or touch input and the credentials you saved for it. The remote computer sends back its screen, sound and terminal output. All of this goes only to the computer you chose.

With clipboard sharing enabled, Halo can exchange text with the remote computer. RDP also supports formatted text, images and files. On Mac, a focused remote desktop can receive copied text and images automatically. Halo reads local files for transfer only when you paste. Files copied from the remote computer are staged in a private temporary directory on your device so you can paste them into other apps. Halo removes those temporary copies after the clipboard changes or on the next app launch.

## Permissions

Halo asks for these permissions only when it needs them:

- **Local network:** to connect to computers on your home or office network.
- **Face ID or Touch ID:** to unlock your vault without typing the passphrase. Apple handles the biometric check, and Halo never receives your face or fingerprint data.
- **Camera (iPhone and iPad):** to scan another member's fingerprint code when you share a vault. Images aren't saved or sent anywhere.

## Data you choose to share

Halo can export encrypted backups and diagnostic reports to files. They're saved only where you choose, and they leave your device only if you share them yourself.

## What the developer collects

Nothing. Halo has no analytics, crash reporting, advertising or tracking, and doesn't share data with third parties. If you email the developer or open an issue on GitHub, the developer sees only what you send.

If you share crash reports with app developers in your Apple device settings, Apple may pass anonymous crash reports from Halo to the developer, as with any app.

## Children

Halo isn't directed at children and doesn't knowingly collect any information from anyone.

## Deleting your data

Your data is in places you control. To delete it:

- **On your device:** delete the app.
- **In iCloud:** Settings › [your name] › iCloud › Manage Storage on iPhone or iPad, or System Settings › [your name] › iCloud › Manage on a Mac.
- **On a Halo server:** ask whoever runs that server.

## Changes to this policy

If this policy changes, the new version will be posted here with a new effective date.

## Contact

If you have questions about this policy, please [open an issue](https://github.com/angel12/haloremotedesktop/issues) on GitHub.

import Foundation
#if os(macOS)
import Carbon
#else
import UIKit
#endif

/// The keyboard layout an RDP session tells Windows about: the connection's
/// `rdp.keyboard_layout`, or for "auto" the hardware keyboard's, as a BCP-47
/// tag. Rust maps tags to Windows layout ids (unknown ones are US English).
enum KeyboardLayout {
    /// The setting, unless it's "auto" (or empty).
    static func tag(setting: String, hardware: () -> String) -> String {
        let setting = setting.trimmingCharacters(in: .whitespaces)
        return setting.isEmpty || setting == "auto" ? hardware() : setting
    }

    /// Mac layouts whose language alone would pick the wrong Windows layout
    /// (British is "en", as US is), as tags in Rust's table, with the layout
    /// each becomes. Other layouts go by their language: Canadian English is
    /// US-like, so "en" (0x0409) is right for it.
    static let macRegions: [String: String] = [
        "British": "en-GB", "British-PC": "en-GB", // 0x0809 United Kingdom
        "Irish": "en-IE", "IrishExtended": "en-IE", // 0x1809 Irish
        "SwissFrench": "fr-CH", // 0x100c Swiss French
        "SwissGerman": "de-CH", // 0x0807 Swiss German
        "Belgian": "fr-BE", // 0x080c Belgian French
        "Brazilian-ABNT2": "pt-BR", // 0x0416 Portuguese (Brazil ABNT)
        // "Brazilian" (id Brazilian-Pro) is US keys with dead accents, as US International – PC is.
        "Brazilian-Pro": "en-US-x-intl", "USInternational-PC": "en-US-x-intl", // 0x20409 US-International
        "Brazilian": "en-US", // "Brazilian – Legacy": US keys, 0x0409
        "CanadianFrench-PC": "fr-CA", // 0x1009 Canadian French
        "Canadian-CSA": "fr-CA-x-csa", // 0x11009 Canadian Multilingual Standard
        "LatinAmerican": "es-MX", // 0x080a Latin American
    ]

    /// A Mac input source ("com.apple.keylayout.British") and its languages,
    /// most likely first, as a tag.
    static func tag(macSource id: String, languages: [String]) -> String {
        let name = id.split(separator: ".").last.map(String.init) ?? id
        return macRegions[name] ?? languages.first ?? "en-US"
    }

    /// The hardware keyboard's layout. The Mac reads the current keyboard
    /// layout; iOS doesn't expose one, so it takes the first keyboard
    /// language, whose hardware layout the user picks in Settings.
    @MainActor static var hardware: String {
        #if os(macOS)
        let source = TISCopyCurrentKeyboardLayoutInputSource().takeRetainedValue()
        let id = TISGetInputSourceProperty(source, kTISPropertyInputSourceID)
            .map { Unmanaged<CFString>.fromOpaque($0).takeUnretainedValue() as String } ?? ""
        let languages = TISGetInputSourceProperty(source, kTISPropertyInputSourceLanguages)
            .flatMap { Unmanaged<CFArray>.fromOpaque($0).takeUnretainedValue() as? [String] } ?? []
        return tag(macSource: id, languages: languages)
        #else
        let languages = UITextInputMode.activeInputModes.compactMap(\.primaryLanguage)
        return languages.first { $0 != "emoji" && $0 != "dictation" } ?? Locale.preferredLanguages.first ?? "en-US"
        #endif
    }
}

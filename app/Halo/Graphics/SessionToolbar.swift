import SwiftUI
#if os(macOS)
import AppKit
#endif

/// The graphical session's controls: display mode (with Save as Connection
/// Default), full screen and the view-only lock. Send keys, Paste to remote,
/// and the keyboard and trackpad buttons join them in Plan D3.
struct SessionToolbarItems: View {
    let tab: SessionTab

    var body: some View {
        DisplayModeMenu(tab: tab)
        FullScreenButton()
        if tab.viewOnly {
            Image(systemName: "lock.fill")
                .foregroundStyle(.secondary)
                .help("View only: Halo sends no input or clipboard")
                .accessibilityLabel("View only")
                .accessibilityIdentifier("viewOnly")
        }
    }
}

struct DisplayModeMenu: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    @Bindable var tab: SessionTab

    var body: some View {
        Menu {
            Picker("Display", selection: $tab.displayMode) {
                ForEach(DisplayMode.allCases) { mode in
                    Text(mode.title).tag(mode)
                }
            }
            .pickerStyle(.inline)
            Divider()
            Button("Save as Connection Default") { sessions.saveDisplayModeAsDefault(tab, library: library) }
                .accessibilityIdentifier("saveDisplayDefault")
        } label: {
            Label("Display", systemImage: tab.displayMode == .smartSizing
                  ? "arrow.down.right.and.arrow.up.left" : "1.magnifyingglass")
        }
        .accessibilityIdentifier("displayMode")
    }
}

struct FullScreenButton: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        Button {
            #if os(macOS)
            NSApp.keyWindow?.toggleFullScreen(nil)
            #else
            withAnimation { sessions.fullScreen.toggle() }
            #endif
        } label: {
            Label("Full Screen", systemImage: sessions.fullScreen
                  ? "arrow.down.right.and.arrow.up.left.rectangle" : "arrow.up.left.and.arrow.down.right.rectangle")
        }
        .accessibilityIdentifier("fullScreen")
    }
}

/// iPhone: the toolbar floats over the remote screen, and can be dragged
/// out of the way.
struct FloatingSessionToolbar: View {
    let tab: SessionTab
    @State private var offset: CGSize = .zero
    @GestureState private var drag: CGSize = .zero

    var body: some View {
        HStack(spacing: 16) {
            Image(systemName: "line.3.horizontal")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            SessionToolbarItems(tab: tab)
                .labelStyle(.iconOnly)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(.regularMaterial, in: Capsule())
        .offset(x: offset.width + drag.width, y: offset.height + drag.height)
        .gesture(
            DragGesture()
                .updating($drag) { value, state, _ in state = value.translation }
                .onEnded { value in
                    offset.width += value.translation.width
                    offset.height += value.translation.height
                }
        )
        .padding(.bottom, 12)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sessionToolbar")
    }
}

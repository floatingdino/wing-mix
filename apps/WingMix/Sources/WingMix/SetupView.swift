import AppKit
import SwiftUI
import WingMixCore

/// Screen 5 (M075): setup feedback. The reference's stem tree, one card per measured channel (what to change at
/// the source, on the strip and in the FX, with the reference's numbers next to yours) and an FX section.
struct SetupView: View {
    @Bindable var model: AppModel

    var report: SetupReport? { model.setup?.report }

    var body: some View {
        Scroller {
            VStack(alignment: .leading, spacing: 18) {
                Text("Setup").font(.largeTitle.bold())
                Text("Compare each of your channels with the matching instrument of the reference: tuning and damping, gain staging, channel strip, drive and FX. Apply what the assistant may change; the rest is advice for the stage.")
                    .font(.callout).foregroundStyle(.secondary)
                controls
                if let e = model.setup?.error {
                    Label(e, systemImage: "exclamationmark.triangle.fill").foregroundStyle(.orange).font(.callout)
                }
                if let tree = model.setup?.stemTree { StemTreeBox(tree: tree, report: report) }
                if let r = report {
                    reportHeader(r)
                    ForEach(r.channels) { c in ChannelCard(model: model, channel: c) }
                    if !r.fx.isEmpty { fxSection(r) }
                    if !r.notes.isEmpty { notesBox(r) }
                } else if model.setup?.isRunning != true {
                    Box {
                        Text("No report yet. Load a reference (with stems for per-instrument advice), connect a console with an input that carries per-channel taps, then press Measure my channels.")
                            .font(.callout).foregroundStyle(.secondary).padding(4)
                    }
                }
            }
            .padding(20)
        }
        .task { await model.refreshSetup() }
        .alert("Apply with confirmation?", isPresented: Binding(
            get: { !model.pendingSetupApply.isEmpty }, set: { if !$0 { model.pendingSetupApply = [] } })
        ) {
            Button("Confirm and apply", role: .destructive) {
                let ids = model.pendingSetupApply
                Task { await model.applySetup(ids, confirm: true) }
            }
            Button("Cancel", role: .cancel) { model.pendingSetupApply = [] }
        } message: {
            Text("The remit asks for your confirmation first: \(model.pendingSetupKeys.joined(separator: ", ")).")
        }
    }

    var controls: some View {
        Box("Measure") {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 12) {
                    Button {
                        Task { await model.computeSetup() }
                    } label: {
                        Label(report == nil ? "Measure my channels" : "Measure again", systemImage: "waveform.badge.magnifyingglass")
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(!model.isConnectedToConsole || model.setup?.isRunning == true)
                    HStack(spacing: 4) {
                        Text("Capture").font(.callout)
                        TextBox(placeholder: "8", text: Binding(get: { String(Int(model.captureSeconds)) },
                                                              set: { model.captureSeconds = min(30, max(2, Double($0) ?? 8)) }))
                            .frame(width: 44)
                        Text("s").font(.callout)
                    }
                    Spacer()
                    Button {
                        Task { await model.separateFinely() }
                    } label: {
                        Label("Separate finely", systemImage: "scissors")
                    }
                    .disabled(model.status?.target?.kind != "reference" || model.loading != nil)
                    .help("Re-load the reference with per-instrument stem separation (kick, snare, toms, cymbals, lead/backing vocals, guitar, piano)")
                }
                if let s = model.setup, s.isRunning {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("\((s.stage ?? "working").capitalized)...").font(.callout)
                        Bar(value: s.progress ?? 0)
                    }
                }
                if let l = model.loading {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("\(l.what ?? "Loading"): \(l.stage ?? "")").font(.callout)
                        Bar(value: l.progress ?? 0)
                    }
                }
                if model.showSeparateHelp || model.setup?.stems.map({ !$0.fine }) == true, case .install(let cmd, let text, _) = model.separateAdvice {
                    InstallHelp(text: text, command: cmd)
                }
                if let a = SetupLogic.staleAdvice(model.setup?.stems ?? model.status?.setup?.stems) {
                    InstallHelp(text: a.text, command: a.command)
                }
                if model.setup?.stale == true {
                    Label("The reference changed since this report: measure again.", systemImage: "arrow.triangle.2.circlepath")
                        .font(.callout).foregroundStyle(.orange)
                }
                if model.setup?.rolesStale == true {
                    Label("A channel role changed in a way that needs a new measurement: measure again.", systemImage: "arrow.triangle.2.circlepath")
                        .font(.callout).foregroundStyle(.orange)
                }
                if !model.lastSetupApply.isEmpty { Text(model.lastSetupApply).font(.callout).foregroundStyle(.green) }
                Text("Each channel needs its own tap (an input with input.N taps: the embedded simulator has them). With the loop in autopilot, applied items run through the closed loop and are kept only if the mix does not get worse; otherwise each item is one ramped move that Undo reverts.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            .padding(6)
        }
    }

    func reportHeader(_ r: SetupReport) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(SetupLogic.summary(r.counts)).font(.headline)
                Spacer()
                FlagToggle(title: "Only items I can apply", isOn: $model.setupFilter.onlyActuatable)
                FlagToggle(title: "Show dismissed", isOn: $model.setupFilter.showDismissed)
            }
            Text(r.depthText).font(.caption).foregroundStyle(.secondary)
            if let ref = r.reference {
                Text("Reference: \(URL(filePath: ref).lastPathComponent)").font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    func fxSection(_ r: SetupReport) -> some View {
        Box("FX") {
            VStack(alignment: .leading, spacing: 12) {
                ForEach(r.fx) { f in
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Image(systemName: SetupGroup.fx.symbol)
                            Text("\(model.names.label(f.slot))  ·  \(f.model)  ·  \(f.kind)").font(.headline)
                            Spacer()
                            Text("from " + f.channels.map { model.names.label($0) }.joined(separator: ", "))
                                .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        ForEach(f.items.filter(model.setupFilter.shows)) { i in ItemRow(model: model, item: i) }
                    }
                }
            }
            .padding(6)
        }
    }

    func notesBox(_ r: SetupReport) -> some View {
        Box("Notes") {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(r.notes, id: \.self) { Text("• \($0)").font(.callout).foregroundStyle(.secondary) }
            }
            .padding(6)
        }
    }
}

/// The install command with a copy button.
struct InstallHelp: View {
    var text: String
    var command: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(text).font(.callout)
            HStack {
                Text(command).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                    .padding(6).background(RoundedRectangle(cornerRadius: 6).fill(.quaternary))
                Button("Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(command, forType: .string)
                }
            }
            Text("Nothing is downloaded until you run it.").font(.caption).foregroundStyle(.secondary)
        }
        .padding(8)
        .background(RoundedRectangle(cornerRadius: 8).fill(.orange.opacity(0.12)))
    }
}

/// Which stems the reference separation produced, how trustworthy each is and which of your channels use it.
struct StemTreeBox: View {
    var tree: StemTree
    var report: SetupReport?

    var body: some View {
        Box("Reference stems") {
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    Text(tree.depth == "fine" ? "Fine separation" : "Coarse separation (drums, bass, vocals, other)")
                        .font(.callout.bold())
                    if let m = tree.model { Text(m).font(.caption).foregroundStyle(.secondary) }
                }
                ForEach(Array(tree.rows.enumerated()), id: \.offset) { _, row in
                    HStack(spacing: 8) {
                        Text(row.node.title).font(.callout)
                            .padding(.leading, CGFloat(row.depth) * 22)
                            .frame(width: 170, alignment: .leading)
                        Bar(value: row.node.confidence ?? 0, tint: confidenceColor(row.node.confidence ?? 0)).frame(width: 90)
                        Text("\(Int(((row.node.confidence ?? 0) * 100).rounded()))%").monospacedDigit().font(.caption)
                            .frame(width: 38, alignment: .trailing)
                        if let b = row.node.bleedDb {
                            Text(String(format: "bleed %.0f dB", b)).font(.caption).foregroundStyle(.secondary)
                                .frame(width: 80, alignment: .leading)
                        }
                        Text(tree.channels(for: row.node.stem, in: report).joined(separator: ", "))
                            .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        Spacer()
                    }
                }
                if let f = tree.failed, !f.isEmpty {
                    Text("Not separated: " + f.keys.sorted().joined(separator: ", ") + " (their parent stem is used instead)")
                        .font(.caption).foregroundStyle(.orange)
                }
            }
            .padding(6)
        }
    }

    func confidenceColor(_ c: Double) -> Color { c >= 0.6 ? .green : (c >= 0.3 ? .yellow : .red) }
}

/// One measured channel: role, matched stem and its items by group.
struct ChannelCard: View {
    @Bindable var model: AppModel
    var channel: SetupChannel

    var body: some View {
        let groups = channel.grouped(model.setupFilter)
        let applicable = SetupLogic.appliable(channel)
        Box {
            VStack(alignment: .leading, spacing: 8) {
                HStack(alignment: .firstTextBaseline) {
                    Text(channel.name).font(.title3.bold())
                    let measured = model.setup?.report?.measured(channel.strip)
                    Menu(SetupLogic.roleLabel(channel, measured)) {
                        Button("Detect automatically") { Task { await model.setSetupRole(channel.strip, nil) } }
                        Divider()
                        ForEach(SetupLogic.roleChoices, id: \.self) { r in
                            Button(r.replacingOccurrences(of: "_", with: " ")) {
                                Task { await model.setSetupRole(channel.strip, r) }
                            }
                        }
                    }
                    .menuStyle(.borderlessButton).fixedSize().font(.callout)
                    .foregroundStyle(measured?.confident == false ? Color.orange : Color.secondary)
                    .help("The role picks the reference stem this channel is compared with. Set it if it is wrong.")
                    Spacer()
                    if let m = channel.stem {
                        Label("\(m.label)  \(Int((m.stemConfidence * 100).rounded()))%", systemImage: "scissors")
                            .font(.caption).foregroundStyle(m.fine ? Color.green : Color.orange)
                    } else {
                        Label("no matching stem", systemImage: "questionmark.circle").font(.caption).foregroundStyle(.secondary)
                    }
                    if applicable.count > 1 {
                        Button("Apply all (\(applicable.count))") {
                            Task { await model.applySetup(applicable.map(\.id)) }
                        }
                        .controlSize(.small)
                    }
                }
                ForEach(channel.notes, id: \.self) { Text($0).font(.caption).italic().foregroundStyle(.secondary) }
                if groups.isEmpty {
                    Label(channel.items.isEmpty ? "Nothing to change" : "Everything dismissed", systemImage: "checkmark.circle")
                        .font(.callout).foregroundStyle(.secondary)
                }
                ForEach(groups, id: \.group) { g in
                    VStack(alignment: .leading, spacing: 6) {
                        Label(g.group.title, systemImage: g.group.symbol).font(.subheadline.bold())
                            .foregroundStyle(.secondary)
                        ForEach(g.items) { i in ItemRow(model: model, item: i) }
                    }
                }
            }
            .padding(6)
        }
    }
}

/// One advice item: the one-liner, the numbers, and Apply / Dismiss (or an Advisory badge).
struct ItemRow: View {
    @Bindable var model: AppModel
    var item: SetupItem

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(item.title).font(.callout.weight(.medium)).fixedSize(horizontal: false, vertical: true)
                    .opacity(item.dismissed ? 0.5 : 1)
                Spacer(minLength: 8)
                Text("\(item.confidencePercent)%").font(.caption).monospacedDigit().foregroundStyle(.secondary)
                    .help("Confidence: both measurements and the stem match")
                badge
                actions
            }
            if !item.detail.isEmpty {
                Text(item.detail).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            if !item.evidence.isEmpty {
                VStack(alignment: .leading, spacing: 1) {
                    ForEach(item.evidence) { e in
                        Text(e.line).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                    }
                }
            }
            if let l = item.limited {
                Text("Limited: \(l)").font(.caption).foregroundStyle(.orange)
            }
        }
        .padding(8)
        .background(RoundedRectangle(cornerRadius: 6).fill(.background.opacity(0.6)))
    }

    @ViewBuilder var badge: some View {
        if item.applied {
            Label("Applied", systemImage: "checkmark.circle.fill").font(.caption.bold()).foregroundStyle(.green)
        } else if let why = item.advisoryReason {
            Text("Advisory").font(.caption.bold()).padding(.horizontal, 7).padding(.vertical, 2)
                .background(Capsule().fill(.blue.opacity(0.18))).help(why)
        } else if !item.needsConfirmation.isEmpty {
            Text("Needs confirmation").font(.caption.bold()).padding(.horizontal, 7).padding(.vertical, 2)
                .background(Capsule().fill(.orange.opacity(0.2)))
                .help(item.needsConfirmation.joined(separator: ", "))
        }
    }

    @ViewBuilder var actions: some View {
        if item.dismissed {
            Button("Restore") { Task { await model.dismissSetup(item.id, false) } }.controlSize(.small)
        } else {
            if item.isActuatable && !item.applied {
                Button("Apply") { Task { await model.applySetup([item.id]) } }
                    .controlSize(.small).buttonStyle(.borderedProminent)
                    .disabled(!model.sessionOrConsoleReady)
            }
            Button("Dismiss") { Task { await model.dismissSetup(item.id) } }.controlSize(.small)
        }
    }
}

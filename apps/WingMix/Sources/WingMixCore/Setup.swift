import Foundation

// Setup feedback (M074/M075): `setup_get` / `setup_compute` / `setup_apply` replies and the Setup screen's
// UI-free logic (grouping, filtering, what Apply sends, the "Separate finely" advice).

/// One number behind an advice item: the reference's value against yours.
public struct SetupEvidence: Decodable, Sendable, Equatable, Identifiable {
    public var what: String
    public var reference: Double?
    public var yours: Double?
    public var unit: String
    public var text: String?
    public var id: String { what }

    /// "reference 52 Hz (G#1)  yours 61 Hz" (numbers trimmed; "-" where one side was not measured).
    public var line: String {
        func f(_ v: Double?) -> String {
            guard let v else { return "-" }
            return abs(v) >= 100 ? String(format: "%.0f", v) : String(format: "%.1f", v)
        }
        let r = text ?? (reference == nil ? "-" : "\(f(reference)) \(unit)")
        return "\(what): reference \(r), yours \(f(yours)) \(unit)"
    }
}

/// Whether an item can be applied on the console.
public enum SetupActuation: Decodable, Sendable, Equatable {
    case actuatable(phase: String, needsConfirmation: [String], limited: String?)
    case advisory(reason: String)

    enum Keys: String, CodingKey { case type, phase, needsConfirmation, limited, reason }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "actuatable":
            self = .actuatable(phase: try c.decodeIfPresent(String.self, forKey: .phase) ?? "",
                               needsConfirmation: try c.decodeIfPresent([String].self, forKey: .needsConfirmation) ?? [],
                               limited: try c.decodeIfPresent(String.self, forKey: .limited))
        default:
            self = .advisory(reason: try c.decodeIfPresent(String.self, forKey: .reason) ?? "")
        }
    }
}

/// Item groups on a channel card.
public enum SetupGroup: String, CaseIterable, Sendable, Identifiable {
    case tuning, gain, strip, drive, fx
    public var id: String { rawValue }
    public var title: String {
        switch self {
        case .tuning: "Tuning & damping"
        case .gain: "Gain staging"
        case .strip: "Channel strip"
        case .drive: "Drive"
        case .fx: "FX"
        }
    }
    public var symbol: String {
        switch self {
        case .tuning: "tuningfork"
        case .gain: "dial.medium"
        case .strip: "slider.horizontal.3"
        case .drive: "bolt.fill"
        case .fx: "waveform.path"
        }
    }

    /// The group of an item kind (`drum_tuning`, `trim`, `eq`, ...).
    public static func of(kind: String) -> SetupGroup {
        switch kind {
        case "drum_tuning", "drum_damping": .tuning
        case "trim": .gain
        case "drive": .drive
        case "reverb", "delay": .fx
        default: .strip  // low_cut, eq, compressor, gate
        }
    }
}

public struct SetupItem: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    public var kind: String
    public var strip: String
    public var title: String
    public var detail: String
    public var evidence: [SetupEvidence]
    public var confidence: Double
    public var actuation: SetupActuation
    public var section: String?
    public var dismissed: Bool
    public var applied: Bool

    public init(from d: Decoder) throws {
        enum K: String, CodingKey { case id, kind, strip, title, detail, evidence, confidence, actuation, section, dismissed, applied }
        let c = try d.container(keyedBy: K.self)
        id = try c.decode(String.self, forKey: .id)
        kind = try c.decode(String.self, forKey: .kind)
        strip = try c.decodeIfPresent(String.self, forKey: .strip) ?? ""
        title = try c.decode(String.self, forKey: .title)
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
        evidence = try c.decodeIfPresent([SetupEvidence].self, forKey: .evidence) ?? []
        confidence = try c.decodeIfPresent(Double.self, forKey: .confidence) ?? 0
        actuation = try c.decode(SetupActuation.self, forKey: .actuation)
        section = try c.decodeIfPresent(String.self, forKey: .section)
        dismissed = try c.decodeIfPresent(Bool.self, forKey: .dismissed) ?? false
        applied = try c.decodeIfPresent(Bool.self, forKey: .applied) ?? false
    }

    public var group: SetupGroup { SetupGroup.of(kind: kind) }
    public var isActuatable: Bool { if case .actuatable = actuation { true } else { false } }
    public var needsConfirmation: [String] {
        if case .actuatable(_, let n, _) = actuation { n } else { [] }
    }
    /// "limited: ..." when the remit envelope stops this step short of the recommendation.
    public var limited: String? { if case .actuatable(_, _, let l) = actuation { l } else { nil } }
    public var advisoryReason: String? { if case .advisory(let r) = actuation { r } else { nil } }
    public var confidencePercent: Int { Int((confidence * 100).rounded()) }
}

/// How a channel was matched to a reference stem.
public struct SetupStemMatch: Decodable, Sendable, Equatable {
    public var stem: String
    public var fine: Bool
    public var factor: Double
    public var stemConfidence: Double

    /// "Kick" / "Drums (coarse parent)".
    public var label: String { fine ? Self.pretty(stem) : "\(Self.pretty(stem)) (coarse parent)" }

    /// `LeadVocal` -> "Lead vocal", `HiHat` -> "Hi-hat", `OtherRest` -> "Other (rest)".
    public static func pretty(_ stem: String) -> String {
        switch stem {
        case "HiHat": return "Hi-hat"
        case "OtherRest": return "Other (rest)"
        default:
            var out = ""
            for (i, ch) in stem.enumerated() {
                if ch.isUppercase, i > 0 { out += " " + ch.lowercased() } else { out.append(ch) }
            }
            return out
        }
    }
}

public struct SetupChannel: Decodable, Sendable, Equatable, Identifiable {
    public var strip: String
    public var name: String
    public var source: String?
    public var stem: SetupStemMatch?
    public var notes: [String]
    public var items: [SetupItem]
    public var id: String { strip }

    public init(from d: Decoder) throws {
        enum K: String, CodingKey { case strip, name, source, stem, notes, items }
        let c = try d.container(keyedBy: K.self)
        strip = try c.decode(String.self, forKey: .strip)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? strip
        source = try c.decodeIfPresent(String.self, forKey: .source)
        stem = try c.decodeIfPresent(SetupStemMatch.self, forKey: .stem)
        notes = try c.decodeIfPresent([String].self, forKey: .notes) ?? []
        items = try c.decodeIfPresent([SetupItem].self, forKey: .items) ?? []
    }

    /// The role as people say it: `lead_vocal` -> "lead vocal".
    public var roleText: String { (source ?? "unclassified").replacingOccurrences(of: "_", with: " ") }

    /// Items grouped for the card (groups in display order, empty groups left out).
    public func grouped(_ filter: SetupFilter) -> [(group: SetupGroup, items: [SetupItem])] {
        let shown = items.filter(filter.shows)
        return SetupGroup.allCases.compactMap { g in
            let it = shown.filter { $0.group == g }
            return it.isEmpty ? nil : (g, it)
        }
    }
}

public struct SetupFx: Decodable, Sendable, Equatable, Identifiable {
    public var slot: String
    public var model: String
    public var kind: String
    public var channels: [String]
    public var items: [SetupItem]
    public var id: String { slot }
}

public struct SetupCounts: Decodable, Sendable, Equatable {
    public var items = 0
    public var open = 0
    public var actuatable = 0
    public var advisory = 0
    public var dismissed = 0
    public var channels = 0
    public var fx = 0
}

public struct SetupReport: Decodable, Sendable, Equatable {
    /// A measured strip's role (M079): mix-sources role id, its confidence, whether the user set it, and why
    /// (lead/backing split).
    public struct Measured: Decodable, Sendable, Equatable {
        public var strip: String
        public var role: String?
        public var confidence: Double?
        public var confident: Bool?
        public var overridden: Bool?
        public var notes: [String]?
    }

    /// `fine`, `coarse` or `none`: how deep the reference separation was.
    public var depth: String
    public var channels: [SetupChannel]
    public var fx: [SetupFx]
    public var notes: [String]
    public var counts: SetupCounts?
    public var computedUnix: Double?
    public var reference: String?
    public var measured: [Measured]?

    public var allItems: [SetupItem] { channels.flatMap(\.items) + fx.flatMap(\.items) }
    public func measured(_ strip: String) -> Measured? { measured?.first { $0.strip == strip } }
    public func item(_ id: String) -> SetupItem? { allItems.first { $0.id == id } }

    /// One line for the header: what the report is built from.
    public var depthText: String {
        switch depth {
        case "fine": "Fine stems: kick, snare, toms, hi-hat, cymbals, lead and backing vocals, guitar, piano"
        case "coarse": "Coarse stems only (drums, bass, vocals, other): fewer and less certain items"
        default: "No stems: gain staging only"
        }
    }
}

/// A node of the reference's stem tree.
public struct StemNode: Decodable, Sendable, Equatable, Identifiable {
    public var stem: String
    public var path: String
    public var parent: String?
    public var fine: Bool
    public var confidence: Double?
    public var bleedDb: Double?
    public var measured: Bool
    public var id: String { stem }
    public var title: String { SetupStemMatch.pretty(stem) }
}

public struct StemTree: Decodable, Sendable, Equatable {
    public var model: String?
    public var depth: String
    public var stems: [StemNode]
    public var failed: [String: String]?

    /// Stems without a parent (the coarse layer), then each one's children, in display order.
    public var rows: [(node: StemNode, depth: Int)] {
        var out: [(StemNode, Int)] = []
        for root in stems where root.parent == nil {
            out.append((root, 0))
            for c in stems where c.parent == root.stem { out.append((c, 1)) }
        }
        return out
    }

    /// Channels of `report` matched to `stem` (names, for the tree).
    public func channels(for stem: String, in report: SetupReport?) -> [String] {
        (report?.channels ?? []).filter { $0.stem?.stem == stem }.map(\.name)
    }
}

/// What stem separation the machine has (`stems` in `setup_get`).
public struct StemsInfo: Decodable, Sendable, Equatable {
    public var installed: Bool
    public var profile: String?
    public var fine: Bool
    public var model: String?
    public var install: String?
    public var hint: String?
    public var mock: Bool?
    /// M085: the installed sidecar code is older than the daemon's (re-run `update`; absent from older daemons).
    public var stale: Bool? = nil
    /// The install.sh command that refreshes the sidecar code when `stale`.
    public var update: String? = nil
}

/// `setup_get` reply.
public struct SetupState: Decodable, Sendable, Equatable {
    public struct Target: Decodable, Sendable, Equatable { public var kind: String?; public var label: String? }
    /// `idle`, `running`, `done`, `failed`.
    public var state: String
    public var stage: String?
    public var progress: Double?
    public var error: String?
    /// The reference changed since the report was computed.
    public var stale: Bool?
    /// A role was set since the report was computed that needs a new measurement (M079).
    public var rolesStale: Bool?
    public var target: Target?
    public var stems: StemsInfo?
    public var stemTree: StemTree?
    public var report: SetupReport?

    public var isRunning: Bool { state == "running" }
}

/// The `setup` block of `status` / status.json.
public struct SetupStatus: Decodable, Sendable, Equatable {
    public var state: String?
    public var stage: String?
    public var progress: Double?
    public var depth: String?
    public var counts: SetupCounts?
    public var stale: Bool?
    public var stems: StemsInfo?
}

/// What the Setup screen shows.
public struct SetupFilter: Sendable, Equatable {
    public var showDismissed = false
    public var onlyActuatable = false
    public init(showDismissed: Bool = false, onlyActuatable: Bool = false) {
        self.showDismissed = showDismissed
        self.onlyActuatable = onlyActuatable
    }

    public func shows(_ i: SetupItem) -> Bool {
        (showDismissed || !i.dismissed) && (!onlyActuatable || i.isActuatable)
    }
}

/// What the "Separate finely" button does.
public enum SeparateAdvice: Equatable, Sendable {
    /// The fine profile is installed: re-load the reference with stems.
    case run
    /// Only the coarse profile (or none) is installed: explain the install; running would give coarse stems.
    case install(command: String, text: String, canRunCoarse: Bool)
}

public enum SetupLogic {
    /// Roles offered by the channel card's role picker (M079; mix-sources ids, the common ones first).
    public static let roleChoices: [String] = [
        "kick", "snare_top", "snare_bottom", "tom_rack", "tom_floor", "hihat", "overheads", "room", "percussion",
        "bass_di", "bass_amp", "electric_guitar", "acoustic_guitar", "piano", "keys_synth",
        "lead_vocal", "backing_vocal", "speech", "brass", "strings", "playback",
    ]

    /// How the card names a channel's role: "lead vocal", "lead vocal (40% sure)" below the trusted confidence,
    /// "lead vocal (set)" for an override.
    public static func roleLabel(_ channel: SetupChannel, _ m: SetupReport.Measured?) -> String {
        let text = channel.roleText
        if m?.overridden == true { return text + " (set)" }
        if let c = m?.confidence, m?.confident == false { return text + " (\(Int((c * 100).rounded()))% sure)" }
        return text
    }

    /// `setup_set_role` arguments (`nil` = back to detection).
    public static func setRoleArgs(strip: String, role: String?) -> [String: JSONValue] {
        ["strip": .string(strip), "role": role.map { .string($0) } ?? .null]
    }

    /// M085: the "refresh the stem sidecar" advice when the installed sidecar is older than the daemon (command, text).
    public static func staleAdvice(_ stems: StemsInfo?) -> (command: String, text: String)? {
        guard let s = stems, s.installed, s.stale == true else { return nil }
        let command = s.update ?? "tools/stems/install.sh --profile \(s.profile ?? "fine") --approved"
        return (command, "The installed stem sidecar is older than this app, so separation may run old, slower code. "
            + "Refresh it with this command in the Wing Mix repository (no downloads are needed when the weights are present):")
    }

    /// What "Separate finely" does for the stem availability the daemon reports.
    public static func separateAdvice(_ stems: StemsInfo?) -> SeparateAdvice {
        let command = stems?.install ?? "tools/stems/install.sh --profile fine --approved"
        guard let s = stems, s.installed else {
            return .install(command: command,
                            text: "No stem separation is installed, so the reference cannot be split into instruments. "
                                + "The fine profile downloads about 1.3 GB of model weights (see docs/research/stems-fine.md). "
                                + "Run this in the Wing Mix repository, then press the button again:",
                            canRunCoarse: false)
        }
        if s.fine { return .run }
        return .install(command: command,
                        text: "Only the coarse 4-stem profile is installed: drums are not split into kick, snare, toms and "
                            + "cymbals, and vocals not into lead and backing. Install the fine profile (about 1.3 GB, see "
                            + "docs/research/stems-fine.md) with:",
                        canRunCoarse: true)
    }

    /// `setup_apply` arguments for the ids (only actuatable, not dismissed ones are sent).
    public static func applyArgs(_ ids: [String], in report: SetupReport?, confirm: Bool = false) -> [String: JSONValue] {
        let ok = ids.filter { id in report?.item(id).map { $0.isActuatable && !$0.dismissed } ?? false }
        return ["ids": .array(ok.map { .string($0) }), "confirm": .bool(confirm)]
    }

    /// Every actuatable, open, not yet applied item of a channel.
    public static func appliable(_ c: SetupChannel) -> [SetupItem] {
        c.items.filter { $0.isActuatable && !$0.dismissed && !$0.applied }
    }

    /// Confirmation keys the items need (for the confirm dialog).
    public static func confirmationKeys(_ items: [SetupItem]) -> [String] {
        Array(Set(items.flatMap(\.needsConfirmation))).sorted()
    }

    /// Header line for the report: "12 items: 9 can be applied, 3 advisory (2 dismissed)".
    public static func summary(_ c: SetupCounts?) -> String {
        guard let c else { return "No report yet" }
        var s = "\(c.open) item\(c.open == 1 ? "" : "s"): \(c.actuatable) can be applied, \(c.advisory) advisory"
        if c.dismissed > 0 { s += " (\(c.dismissed) dismissed)" }
        return s
    }
}

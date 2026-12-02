import Charts
import SwiftUI
import UIKit

extension StatsPeriodKind {
    var noun: String {
        switch self {
        case .week: "week"
        case .month: "month"
        case .year: "year"
        }
    }
}

extension StatsSelection {
    var title: String {
        switch offset {
        case 0: "This \(kind.noun)"
        case 1: "Last \(kind.noun)"
        default: "\(offset) \(kind.noun)s ago"
        }
    }

    /// The period every number is compared with, as in "vs last week"; the core compares each period with the one before it.
    var previousName: String { "\(offset == 0 ? "last" : "previous") \(kind.noun)" }
    var previousTitle: String { "\(offset == 0 ? "Last" : "Previous") \(kind.noun)" }
    var thisName: String { offset == 0 ? "this \(kind.noun)" : "that \(kind.noun)" }
}

extension FingerprintKind {
    var label: String {
        switch self {
        case .consistency: "Consistency"
        case .discoveryRate: "Discovery rate"
        case .variance: "Variance"
        case .concentration: "Concentration"
        case .replayRate: "Replay rate"
        }
    }

    func note(_ period: StatsPeriodKind) -> String {
        switch self {
        case .consistency: "How evenly you listen across the \(period.noun)"
        case .discoveryRate: "Share of scrobbles from artists new to you"
        case .variance: period == .year ? "How much your months differ from each other" : "How much your days differ from each other"
        case .concentration: "How much your top artists dominate"
        case .replayRate: "How often you play the same track again"
        }
    }
}

enum StatsFmt {
    /// A plausible day of listening, for the Connect screen's clock.
    static let sampleHours: [UInt32] = [8, 3, 1, 0, 0, 0, 2, 6, 14, 20, 22, 24, 28, 14, 19, 31, 52, 48, 45, 63, 57, 41, 30, 17]

    static func date(_ secs: Int64) -> Date { Date(timeIntervalSince1970: TimeInterval(secs)) }

    /// "23 – 29 Nov 2026", "1 – 30 Nov 2026" or "2026".
    static func range(_ r: StatsRange, _ kind: StatsPeriodKind) -> String {
        let from = date(r.from)
        switch kind {
        case .year: return from.formatted(.dateTime.year())
        case .week, .month:
            let last = date(max(r.to - 1, r.from))
            return (from..<last).formatted(.interval.day().month(.abbreviated).year())
        }
    }

    static func scrobbles(_ n: UInt32) -> String { "\(n.formatted()) \(n == 1 ? "scrobble" : "scrobbles")" }

    /// "3 d 3 h", "5 h 12 min", "42 min".
    static func duration(_ secs: UInt64) -> String {
        let mins = Int(secs / 60)
        let d = mins / 1440, h = mins % 1440 / 60, m = mins % 60
        if d > 0 { return "\(d) d \(h) h" }
        if h > 0 { return "\(h) h \(m) min" }
        return "\(m) min"
    }

    private static func hourDate(_ h: Int) -> Date? {
        Calendar.current.date(bySettingHour: h, minute: 0, second: 0, of: Date())
    }

    /// "7 PM", in the device's clock style.
    static func hour(_ h: Int) -> String {
        hourDate(h)?.formatted(.dateTime.hour()) ?? "\(h):00"
    }

    /// "7 – 8 PM".
    static func hourSpan(_ h: Int) -> String {
        guard let a = hourDate(h) else { return hour(h) }
        return (a..<a.addingTimeInterval(3600)).formatted(.interval.hour())
    }

    /// The busiest hour, `nil` when nothing was played.
    static func peak(_ hours: [UInt32]) -> Int? {
        guard let top = hours.max(), top > 0 else { return nil }
        return hours.firstIndex(of: top)
    }

    /// A 0 to 1 share as "18%".
    static func share(_ s: Float) -> String { "\(Int((s * 100).rounded()))%" }

    /// A 0 to 100 score as "47%".
    static func score(_ s: Float) -> String { "\(Int(s.rounded()))%" }

    /// Percent change from the previous period, `nil` when there is nothing to compare with.
    static func change(_ c: StatsCount) -> Int? {
        guard c.previous > 0 else { return nil }
        return Int(((Double(c.value) - Double(c.previous)) / Double(c.previous) * 100).rounded())
    }

    static func ordinal(_ n: Int) -> String {
        let f = NumberFormatter()
        f.numberStyle = .ordinal
        return f.string(from: NSNumber(value: n)) ?? "\(n)"
    }

    /// Days of the range up to now, at least 1, so the current period's average counts only the days so far.
    static func days(_ r: StatsRange, now: Date = Date()) -> Int {
        let end = min(r.to, Int64(now.timeIntervalSince1970))
        return max(1, Int((Double(end - r.from) / 86400).rounded(.up)))
    }
}

/// Chart series colours, checked for colour-blind separation on black and white.
enum StatsPalette {
    static let series: [Color] = [Color(rgb: 0x0A84FF), Color(rgb: 0xDE7C08), Color(rgb: 0xBF5AF2),
                                  Color(rgb: 0x13A3B8), Color(rgb: 0xE0306A)]

    /// A stable colour per name, for avatars without a picture.
    static func tone(_ name: String) -> Color {
        let sum = name.unicodeScalars.reduce(UInt32(0)) { $0 &+ $1.value }
        return series[Int(sum % UInt32(series.count))]
    }
}

private extension Color {
    init(rgb: UInt32) {
        self.init(red: Double((rgb >> 16) & 0xFF) / 255, green: Double((rgb >> 8) & 0xFF) / 255, blue: Double(rgb & 0xFF) / 255)
    }
}

/// Rounded card on the grouped background.
struct StatsCard<Content: View>: View {
    var spacing: CGFloat
    let content: Content

    init(spacing: CGFloat = 12, @ViewBuilder content: () -> Content) {
        self.spacing = spacing
        self.content = content()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: spacing) { content }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(.secondarySystemGroupedBackground), in: .rect(cornerRadius: 26))
            .padding(.horizontal, 16)
    }
}

struct CardHeader: View {
    let title: String
    var detail: String? = nil

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(title).font(.headline)
            Spacer(minLength: 8)
            if let detail { Text(detail).font(.footnote).foregroundStyle(.secondary).lineLimit(1) }
        }
    }
}

/// A card fed by one section: a placeholder while it loads, its error with Retry, or `content`.
struct LoadCard<Value, Content: View>: View {
    let title: String
    let state: Load<Value>
    var height: CGFloat = 120
    let retry: () -> Void
    @ViewBuilder let content: (Value) -> Content

    var body: some View {
        switch state {
        case .loaded(let value):
            content(value)
        case .loading:
            StatsCard {
                CardHeader(title: title)
                Skeleton(height: height, radius: 12)
            }
        case .failed(let message):
            StatsCard {
                CardHeader(title: title)
                ErrorBanner(text: message)
                Button("Retry", action: retry).buttonStyle(.glass)
            }
        }
    }
}

/// Horizontal bar for a 0 to 1 value, with an optional marker for the comparison.
struct ShareBar: View {
    let value: Double
    var marker: Double? = nil
    var height: CGFloat = 6
    var radius: CGFloat = 3
    var minWidth: CGFloat = 0
    var track = true
    var color = Color.blue

    var body: some View {
        GeometryReader { g in
            let w = g.size.width
            ZStack(alignment: .leading) {
                if track { RoundedRectangle(cornerRadius: radius).fill(Color(.systemFill)) }
                RoundedRectangle(cornerRadius: radius).fill(color)
                    .frame(width: max(minWidth, w * Self.clamp(value)))
                if let marker {
                    Rectangle().fill(Color.primary)
                        .frame(width: 2, height: height + 8)
                        .offset(x: w * Self.clamp(marker) - 1)
                }
            }
            .frame(height: height)
        }
        .frame(height: height)
    }

    static func clamp(_ x: Double) -> Double { min(max(x, 0), 1) }
}

/// A label, its bar and its number, read out as one.
struct BarRow: View {
    let label: Text
    let labelWidth: CGFloat
    var labelLines: Int? = nil
    let value: Double
    let number: Text
    let numberWidth: CGFloat
    var color = Color.blue

    var body: some View {
        HStack(spacing: 10) {
            label.font(.footnote).lineLimit(labelLines).frame(width: labelWidth, alignment: .leading)
            ShareBar(value: value, height: 14, radius: 4, minWidth: 4, track: false, color: color)
            number.font(.footnote).monospacedDigit().frame(width: numberWidth, alignment: .trailing)
        }
        .accessibilityElement(children: .combine)
    }
}

/// Upward or downward arrow with a percent change, empty without a previous value.
struct Trend: View {
    let count: StatsCount
    var suffix = ""

    var body: some View {
        if let pct = StatsFmt.change(count) {
            HStack(spacing: 3) {
                Image(systemName: pct >= 0 ? "arrow.up.right" : "arrow.down.right")
                Text("\(abs(pct))%" + suffix).monospacedDigit()
            }
            .foregroundStyle(.secondary)
            .accessibilityElement(children: .combine)
            .accessibilityLabel(Self.spoken(pct, suffix))
        }
    }

    private static func spoken(_ pct: Int, _ suffix: String) -> String {
        "\(pct >= 0 ? "Up" : "Down") \(abs(pct)) percent\(suffix)"
    }
}

/// Scrobbles per local hour as 24 wedges around a clock, midnight at the top.
struct ClockWedges: Shape {
    let hours: [UInt32]
    let peak: Int?
    /// Draws only the peak wedge, or every wedge but the peak, so each can take its own colour.
    let peakOnly: Bool

    func path(in rect: CGRect) -> Path {
        let s = min(rect.width, rect.height) / 300
        let c = CGPoint(x: rect.midX, y: rect.midY)
        let r0 = 46 * s, rMax = 124 * s
        let top = CGFloat(max(hours.max() ?? 0, 1))
        var p = Path()
        for (h, v) in hours.enumerated() where (h == peak) == peakOnly {
            let a0 = Angle.degrees(Double(h) * 15 + 1.5 - 90)
            let a1 = Angle.degrees(Double(h + 1) * 15 - 1.5 - 90)
            let r1 = r0 + 3 * s + (rMax - r0 - 3 * s) * CGFloat(v) / top
            p.move(to: CGPoint(x: c.x + r0 * CGFloat(cos(a0.radians)), y: c.y + r0 * CGFloat(sin(a0.radians))))
            p.addArc(center: c, radius: r1, startAngle: a0, endAngle: a1, clockwise: false)
            p.addArc(center: c, radius: r0, startAngle: a1, endAngle: a0, clockwise: true)
            p.closeSubpath()
        }
        return p
    }
}

struct ClockFace: View {
    let hours: [UInt32]
    var size: CGFloat = 270
    /// The Connect screen's decorative clock: grey wedges, the peak in blue, no labels.
    var dimmed = false

    var body: some View {
        let peak = StatsFmt.peak(hours)
        let s = size / 300
        ZStack {
            if !dimmed { ring(85 * s) }
            ring(124 * s)
            ClockWedges(hours: hours, peak: peak, peakOnly: false).fill(dimmed ? Color(.systemFill) : Color.blue)
            ClockWedges(hours: hours, peak: peak, peakOnly: true).fill(dimmed ? Color.blue : Color.primary)
            if !dimmed, let peak {
                VStack(spacing: 0) {
                    Text(StatsFmt.hour(peak)).font(.title3.bold())
                    Text("busiest hour").font(.caption2).foregroundStyle(.secondary)
                }
            }
        }
        .frame(width: size, height: size)
        .overlay(alignment: .top) { axis(0) }
        .overlay(alignment: .trailing) { axis(6) }
        .overlay(alignment: .bottom) { axis(12) }
        .overlay(alignment: .leading) { axis(18) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Self.spoken(peak))
    }

    private static func spoken(_ peak: Int?) -> String {
        guard let peak else { return "Listening clock" }
        return "Listening clock, busiest between \(StatsFmt.hourSpan(peak))"
    }

    @ViewBuilder private func axis(_ h: Int) -> some View {
        if !dimmed { Text(StatsFmt.hour(h)).font(.caption2).foregroundStyle(.secondary) }
    }

    private func ring(_ r: CGFloat) -> some View {
        Circle().stroke(Color(.separator), style: StrokeStyle(lineWidth: 1, dash: [2, 4]))
            .frame(width: r * 2, height: r * 2)
    }
}

/// Scrobbles per day (week, month) or per month (year), the busiest bar labelled.
struct BucketChart: View {
    let buckets: [StatsBucket]
    let kind: StatsPeriodKind

    var body: some View {
        let peak = buckets.max { $0.scrobbles < $1.scrobbles }
        Chart(buckets, id: \.from) { b in
            BarMark(x: .value("Date", StatsFmt.date(b.from), unit: unit),
                    y: .value("Scrobbles", Int(b.scrobbles)))
                .foregroundStyle(Color.blue)
                .cornerRadius(4)
                .annotation(position: .top, spacing: 4) {
                    if b.from == peak?.from, b.scrobbles > 0 {
                        Text(b.scrobbles.formatted()).font(.caption.weight(.semibold)).monospacedDigit()
                    }
                }
        }
        .chartYAxis(.hidden)
        .chartXAxis {
            AxisMarks(values: .stride(by: unit, count: kind == .month ? 7 : 1)) { _ in
                AxisValueLabel(format: labelFormat, centered: true)
            }
        }
        .frame(height: 150)
    }

    private var unit: Calendar.Component { kind == .year ? .month : .day }

    private var labelFormat: Date.FormatStyle {
        switch kind {
        case .week: .dateTime.weekday(.abbreviated)
        case .month: .dateTime.day()
        case .year: .dateTime.month(.narrow)
        }
    }
}

/// Each genre's share over the last points, one line per genre.
struct GenreChart: View {
    let points: [Int64]
    let genres: [GenreSeries]

    var body: some View {
        let top = Double(max(genres.flatMap(\.shares).max() ?? 1, 0.01))
        Chart {
            ForEach(genres.indices, id: \.self) { i in
                let g = genres[i]
                ForEach(0..<min(points.count, g.shares.count), id: \.self) { j in
                    LineMark(x: .value("Period", StatsFmt.date(points[j])),
                             y: .value("Share", Double(g.shares[j])),
                             series: .value("Genre", g.name))
                        .foregroundStyle(StatsPalette.series[i % StatsPalette.series.count])
                        .interpolationMethod(.catmullRom)
                        .lineStyle(StrokeStyle(lineWidth: 2, lineCap: .round))
                }
            }
        }
        .chartXAxis(.hidden)
        .chartYAxis { AxisMarks(values: .automatic(desiredCount: 3)) { _ in AxisGridLine() } }
        .chartYScale(domain: 0...top)
        .frame(height: 120)
    }
}

/// A friend's Last.fm picture, or their initial on a colour of their own.
struct FriendAvatar: View {
    let name: String
    let url: String?
    var size: CGFloat = 36

    var body: some View {
        Group {
            if let url {
                CachedImage(url: url, kind: .profile)
            } else {
                StatsPalette.tone(name)
                    .overlay {
                        Text(name.prefix(1).uppercased())
                            .font(.system(size: size * 0.42, weight: .semibold)).foregroundStyle(.white)
                    }
            }
        }
        .frame(width: size, height: size)
        .clipShape(.circle)
        .accessibilityHidden(true)
    }
}

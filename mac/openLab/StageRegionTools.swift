// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// openLab's own test grid for a region, as the stage editor's canvas and the exported image draw
/// it and as the stage host draws it on a display (`grid_bars` in the video crate): the region's
/// outline, the stage's centre lines and a line every 128 stage pixels from them (spaced wider on a
/// stage over 4096 pixels so a side has at most 32), a few pixels thick.
enum StageGrid {
    /// The most pixels an exported image may have (a 16384 x 16384 stage would need 1 GB).
    static let maxExportPixels = 100_000_000

    /// The grid's bars in stage pixels, cut to `region`.
    static func bars(stageWidth: Int, stageHeight: Int, region: RegionBounds) -> [NSRect] {
        let w = Double(stageWidth)
        let h = Double(stageHeight)
        let left = Double(region.x)
        let top = Double(region.y)
        let right = left + Double(region.width)
        let bottom = top + Double(region.height)
        let thick = (min(w, h) / 360).rounded().clamped(2, 8)
        let step = 128 * max(1, (max(w, h) / 4096).rounded(.up))
        var out: [NSRect] = []
        func rect(_ l: Double, _ t: Double, _ r: Double, _ b: Double) {
            let (l, t, r, b) = (max(l, left), max(t, top), min(r, right), min(b, bottom))
            if r > l, b > t { out.append(NSRect(x: l, y: t, width: r - l, height: b - t)) }
        }
        rect(left, top, right, top + thick)
        rect(left, bottom - thick, right, bottom)
        rect(left, top, left + thick, bottom)
        rect(right - thick, top, right, bottom)
        for x in lines(centre: (w / 2).rounded(.down), extent: w, step: step) {
            rect(x - thick / 2, top, x + thick / 2, bottom)
        }
        for y in lines(centre: (h / 2).rounded(.down), extent: h, step: step) {
            rect(left, y - thick / 2, right, y + thick / 2)
        }
        return out
    }

    private static func lines(centre: Double, extent: Double, step: Double) -> [Double] {
        var at = [centre]
        var d = step
        while centre - d >= 0 || centre + d <= extent {
            at.append(contentsOf: [centre - d, centre + d].filter { (0...extent).contains($0) })
            d += step
        }
        return at
    }

    /// The whole stage's grid as a grey PNG: white lines on black (dark) or black lines on white
    /// (light). Nil when the stage is too large to draw in memory.
    static func png(stageWidth: Int, stageHeight: Int, light: Bool) -> Data? {
        guard stageWidth >= 1, stageHeight >= 1, stageWidth <= MaxStagePixels.side, stageHeight <= MaxStagePixels.side,
            stageWidth * stageHeight <= maxExportPixels,
            let image = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: stageWidth, pixelsHigh: stageHeight, bitsPerSample: 8,
                samplesPerPixel: 1, hasAlpha: false, isPlanar: false, colorSpaceName: .deviceWhite,
                bytesPerRow: stageWidth, bitsPerPixel: 8),
            let pixels = image.bitmapData
        else { return nil }
        let background: UInt8 = light ? 255 : 0
        pixels.initialize(repeating: background, count: stageWidth * stageHeight)
        let ink: UInt8 = light ? 0 : 255
        let whole = RegionBounds(x: 0, y: 0, width: stageWidth, height: stageHeight)
        for bar in bars(stageWidth: stageWidth, stageHeight: stageHeight, region: whole) {
            let x0 = max(0, Int(bar.minX.rounded()))
            let x1 = min(stageWidth, Int(bar.maxX.rounded()))
            let y0 = max(0, Int(bar.minY.rounded()))
            let y1 = min(stageHeight, Int(bar.maxY.rounded()))
            guard x1 > x0, y1 > y0 else { continue }
            for y in y0..<y1 { (pixels + y * stageWidth + x0).initialize(repeating: ink, count: x1 - x0) }
        }
        return image.representation(using: .png, properties: [:])
    }
}

extension Double {
    fileprivate func clamped(_ lo: Double, _ hi: Double) -> Double { Swift.min(Swift.max(self, lo), hi) }
}

/// The arithmetic of the canvas's gestures on regions, in stage pixels: move and resize with
/// snapping to the stage's sides and centre lines and the other regions' edges, drawing a new
/// region, and the arrow keys' steps. All results lie wholly inside the stage.
enum RegionGesture {
    struct Edges: OptionSet {
        let rawValue: Int
        static let left = Edges(rawValue: 1)
        static let right = Edges(rawValue: 2)
        static let top = Edges(rawValue: 4)
        static let bottom = Edges(rawValue: 8)
        static let all: Edges = [.left, .right, .top, .bottom]
    }

    /// Where an edge or centre snaps to: the stage's sides and centre lines, and the other
    /// regions' edges.
    static func targets(stageWidth: Int, stageHeight: Int, others: [RegionBounds]) -> (xs: [Int], ys: [Int]) {
        var xs = [0, stageWidth / 2, stageWidth]
        var ys = [0, stageHeight / 2, stageHeight]
        for o in others {
            xs += [o.x, o.x + o.width]
            ys += [o.y, o.y + o.height]
        }
        return (xs, ys)
    }

    /// `values` moved by the least shift that puts one of them on a target within `within` pixels
    /// (0 when none is).
    private static func shift(_ values: [Double], _ targets: [Int], within: Double) -> Double {
        var best: Double?
        for v in values {
            for t in targets {
                let d = Double(t) - v
                if abs(d) <= within, best.map({ abs(d) < abs($0) }) ?? true { best = d }
            }
        }
        return best ?? 0
    }

    /// The region `start` dragged by (`dx`, `dy`) stage pixels: its sides and centre snap to the
    /// targets unless `snapping` is off; it never leaves the stage or changes size.
    static func move(
        _ start: RegionBounds, dx: Double, dy: Double, stageWidth: Int, stageHeight: Int, others: [RegionBounds],
        within: Double, snapping: Bool
    ) -> RegionBounds {
        var x = Double(start.x) + dx
        var y = Double(start.y) + dy
        if snapping {
            let t = targets(stageWidth: stageWidth, stageHeight: stageHeight, others: others)
            let w = Double(start.width)
            let h = Double(start.height)
            x += shift([x, x + w / 2, x + w], t.xs, within: within)
            y += shift([y, y + h / 2, y + h], t.ys, within: within)
        }
        var out = start
        out.x = min(max(0, Int(x.rounded())), stageWidth - start.width)
        out.y = min(max(0, Int(y.rounded())), stageHeight - start.height)
        return out
    }

    /// The region `start` with `edges` dragged by (`dx`, `dy`): each snaps like a moved side, none
    /// passes the opposite side, none leaves the stage.
    static func resize(
        _ start: RegionBounds, edges: Edges, dx: Double, dy: Double, stageWidth: Int, stageHeight: Int,
        others: [RegionBounds], within: Double, snapping: Bool
    ) -> RegionBounds {
        let t = targets(stageWidth: stageWidth, stageHeight: stageHeight, others: others)
        var l = Double(start.x)
        var r = Double(start.x + start.width)
        var u = Double(start.y)
        var d = Double(start.y + start.height)
        func moved(_ v: Double, _ targets: [Int]) -> Double {
            snapping ? v + shift([v], targets, within: within) : v
        }
        if edges.contains(.left) { l = moved(l + dx, t.xs) }
        if edges.contains(.right) { r = moved(r + dx, t.xs) }
        if edges.contains(.top) { u = moved(u + dy, t.ys) }
        if edges.contains(.bottom) { d = moved(d + dy, t.ys) }
        var li = min(max(0, Int(l.rounded())), stageWidth - 1)
        var ri = min(max(1, Int(r.rounded())), stageWidth)
        var ui = min(max(0, Int(u.rounded())), stageHeight - 1)
        var di = min(max(1, Int(d.rounded())), stageHeight)
        // An edge cannot pass the one it is not dragging; two dragged keep their order.
        if ri - li < 1 {
            if edges.contains(.left), !edges.contains(.right) { li = ri - 1 } else { ri = li + 1 }
        }
        if di - ui < 1 {
            if edges.contains(.top), !edges.contains(.bottom) { ui = di - 1 } else { di = ui + 1 }
        }
        return RegionBounds(x: li, y: ui, width: ri - li, height: di - ui)
    }

    /// The rectangle drawn from stage point `a` to `b`, cut to the stage; nil when it is under a
    /// pixel each way.
    static func drawn(from a: (x: Double, y: Double), to b: (x: Double, y: Double), stageWidth: Int, stageHeight: Int)
        -> RegionBounds?
    {
        func cut(_ v: Double, _ limit: Int) -> Int { min(max(0, Int(v.rounded())), limit) }
        let x0 = cut(min(a.x, b.x), stageWidth)
        let x1 = cut(max(a.x, b.x), stageWidth)
        let y0 = cut(min(a.y, b.y), stageHeight)
        let y1 = cut(max(a.y, b.y), stageHeight)
        guard x1 - x0 >= 1, y1 - y0 >= 1 else { return nil }
        return RegionBounds(x: x0, y: y0, width: x1 - x0, height: y1 - y0)
    }

    /// An arrow key's step: the region moved (`resize` off) or its right and bottom sides moved
    /// (on, so right and down grow it), by (`dx`, `dy`) pixels, held inside the stage.
    static func nudge(
        _ b: RegionBounds, dx: Int, dy: Int, resize: Bool, stageWidth: Int, stageHeight: Int
    ) -> RegionBounds {
        var out = b
        if resize {
            out.width = min(max(1, b.width + dx), stageWidth - b.x)
            out.height = min(max(1, b.height + dy), stageHeight - b.y)
        } else {
            out.x = min(max(0, b.x + dx), stageWidth - b.width)
            out.y = min(max(0, b.y + dy), stageHeight - b.height)
        }
        return out
    }
}

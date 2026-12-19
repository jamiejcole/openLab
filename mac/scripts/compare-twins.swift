// SPDX-License-Identifier: GPL-3.0-or-later
//
// Lays two sets of pictures with the same names side by side, with their difference, and scores
// each pair: `swift mac/scripts/compare-twins.swift MAC_DIR OTHER_DIR OUT.png [FILTER]`.
// For each name in MAC_DIR (containing FILTER, if given) that OTHER_DIR also has, a row shows
// the Mac's picture, the other one and where they differ (brighter is more different), and
// prints the mean difference per channel (0 is the same picture; pictures of different sizes
// are compared over the area they share). Used with appkit-twins.swift and the Windows app's
// `controls` and `twins` examples.

import AppKit

let args = CommandLine.arguments
guard args.count >= 4 else {
    print("usage: compare-twins.swift MAC_DIR OTHER_DIR OUT.png [FILTER]")
    exit(2)
}
let macDir = URL(fileURLWithPath: args[1])
let otherDir = URL(fileURLWithPath: args[2])
let filter = args.count > 4 ? args[4] : ""
let names = ((try? FileManager.default.contentsOfDirectory(atPath: macDir.path)) ?? [])
    .filter { $0.hasSuffix(".png") && (filter.isEmpty || $0.contains(filter)) }
    .filter { FileManager.default.fileExists(atPath: otherDir.appendingPathComponent($0).path) }
    .sorted()
guard !names.isEmpty else {
    print("no pictures in both folders")
    exit(1)
}

func load(_ url: URL) -> NSBitmapImageRep? {
    guard let data = try? Data(contentsOf: url), let rep = NSBitmapImageRep(data: data) else { return nil }
    return rep
}

func pixel(_ rep: NSBitmapImageRep, _ x: Int, _ y: Int) -> (Double, Double, Double) {
    guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { return (0, 0, 0) }
    return (Double(c.redComponent) * 255, Double(c.greenComponent) * 255, Double(c.blueComponent) * 255)
}

var rows: [(String, NSBitmapImageRep, NSBitmapImageRep, NSBitmapImageRep, Double)] = []
for name in names {
    guard let a = load(macDir.appendingPathComponent(name)), let b = load(otherDir.appendingPathComponent(name)) else {
        print("\(name): unreadable")
        continue
    }
    let w = min(a.pixelsWide, b.pixelsWide)
    let h = min(a.pixelsHigh, b.pixelsHigh)
    guard w > 0, h > 0,
        let diff = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
    else { continue }
    var total = 0.0
    for y in 0..<h {
        for x in 0..<w {
            let p = pixel(a, x, y)
            let q = pixel(b, x, y)
            let d = (abs(p.0 - q.0) + abs(p.1 - q.1) + abs(p.2 - q.2)) / 3
            total += d
            let v = CGFloat(min(255, d * 3)) / 255
            diff.setColor(NSColor(deviceRed: v, green: v, blue: v, alpha: 1), atX: x, y: y)
        }
    }
    let score = total / Double(w * h)
    let sizeNote =
        (a.pixelsWide, a.pixelsHigh) == (b.pixelsWide, b.pixelsHigh)
        ? "" : " (sizes \(a.pixelsWide)x\(a.pixelsHigh) and \(b.pixelsWide)x\(b.pixelsHigh))"
    print(String(format: "%7.2f  %@%@", score, name, sizeNote))
    rows.append((name, a, b, diff, score))
}

let gap = 8
let label = 14
let colWidth = rows.map { max($0.1.pixelsWide, $0.2.pixelsWide) }.max() ?? 0
let height = rows.reduce(0) { $0 + max($1.1.pixelsHigh, $1.2.pixelsHigh) + label + gap }
let width = colWidth * 3 + gap * 4
let sheet = NSImage(size: NSSize(width: width, height: height))
sheet.lockFocus()
NSColor(white: 0.5, alpha: 1).setFill()
NSRect(x: 0, y: 0, width: width, height: height).fill()
var top = height
for (name, a, b, d, score) in rows {
    let h = max(a.pixelsHigh, b.pixelsHigh)
    top -= label
    (String(format: "%@  %.2f", name, score) as NSString).draw(
        at: NSPoint(x: gap, y: top + 1),
        withAttributes: [.font: NSFont.systemFont(ofSize: 10), .foregroundColor: NSColor.black])
    top -= h
    for (i, rep) in [a, b, d].enumerated() {
        rep.draw(
            in: NSRect(
                x: gap + i * (colWidth + gap), y: top + h - rep.pixelsHigh,
                width: rep.pixelsWide, height: rep.pixelsHigh))
    }
    top -= gap
}
sheet.unlockFocus()
guard let tiff = sheet.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff),
    let png = rep.representation(using: .png, properties: [:])
else { exit(1) }
try png.write(to: URL(fileURLWithPath: args[3]))
print("wrote \(args[3]) with \(rows.count) pairs")

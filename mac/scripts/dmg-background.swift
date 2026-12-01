// SPDX-License-Identifier: GPL-3.0-or-later
// Draws the release disk image's background: a mid-tone panel with an arrow from the app (left) to the
// Applications link (right) and a short hint. Mid-tone so Finder's black (light) and white (dark) icon labels
// both stay readable. Writes <out dir>/background.png (600x400) and background@2x.png (1200x800); make-dmg.sh joins
// them into one TIFF Finder picks the right size from.
// usage: swift dmg-background.swift <out dir>
import AppKit

func draw(scale: Int, to path: String) {
    let w = 600 * scale
    let h = 400 * scale
    guard
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
        let ctx = NSGraphicsContext(bitmapImageRep: rep)
    else { fatalError("no bitmap") }
    // 72 dpi at 1x, 144 at 2x, so Finder treats the pair as one picture at two densities.
    rep.size = NSSize(width: 600, height: 400)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = ctx
    let s = CGFloat(scale)
    ctx.cgContext.scaleBy(x: s, y: s)

    let top = NSColor(deviceWhite: 0.60, alpha: 1)
    let bottom = NSColor(deviceWhite: 0.48, alpha: 1)
    NSGradient(starting: top, ending: bottom)!.draw(in: NSRect(x: 0, y: 0, width: 600, height: 400), angle: -90)

    // Arrow between the two icon centres (y = 190 from the top, so 210 from the bottom).
    let y: CGFloat = 210
    let arrow = NSBezierPath()
    arrow.lineWidth = 10
    arrow.lineCapStyle = .round
    arrow.move(to: NSPoint(x: 245, y: y))
    arrow.line(to: NSPoint(x: 345, y: y))
    NSColor.white.withAlphaComponent(0.9).setStroke()
    arrow.stroke()
    let head = NSBezierPath()
    head.move(to: NSPoint(x: 330, y: y + 26))
    head.line(to: NSPoint(x: 358, y: y))
    head.line(to: NSPoint(x: 330, y: y - 26))
    head.lineWidth = 10
    head.lineCapStyle = .round
    head.lineJoinStyle = .round
    head.stroke()

    let style = NSMutableParagraphStyle()
    style.alignment = .center
    let attrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 16, weight: .medium),
        .foregroundColor: NSColor.white,
        .paragraphStyle: style,
    ]
    ("Drag to Applications" as NSString).draw(in: NSRect(x: 0, y: 330, width: 600, height: 24), withAttributes: attrs)

    NSGraphicsContext.restoreGraphicsState()
    guard let png = rep.representation(using: .png, properties: [:]) else { fatalError("no png") }
    do { try png.write(to: URL(fileURLWithPath: path)) } catch { fatalError("\(error)") }
}

guard CommandLine.arguments.count == 2 else {
    FileHandle.standardError.write(Data("usage: dmg-background.swift <out dir>\n".utf8))
    exit(2)
}
let dir = CommandLine.arguments[1]
draw(scale: 1, to: dir + "/background.png")
draw(scale: 2, to: dir + "/background@2x.png")

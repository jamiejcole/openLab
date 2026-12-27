// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// openLab's own icon for a show folder: a folder drawn here, in the app icon's dark red, with the
/// app icon's flask on its front. Plain Core Graphics, so it can be drawn on any thread and uses no
/// system picture.
enum ShowFolderIcon {
    /// The icon as pixels, 1024 square.
    static func image() -> CGImage? {
        guard
            let space = CGColorSpace(name: CGColorSpace.sRGB),
            let c = CGContext(
                data: nil, width: 1024, height: 1024, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return nil }
        func colour(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
            CGColor(colorSpace: space, components: [r, g, b, a]) ?? CGColor(gray: 0.5, alpha: a)
        }
        func fill(_ path: CGPath, from top: CGColor, to bottom: CGColor) {
            guard let shade = CGGradient(colorsSpace: space, colors: [top, bottom] as CFArray, locations: nil)
            else { return }
            let box = path.boundingBox
            c.saveGState()
            c.addPath(path)
            c.clip()
            c.drawLinearGradient(
                shade, start: CGPoint(x: box.midX, y: box.maxY), end: CGPoint(x: box.midX, y: box.minY), options: [])
            c.restoreGState()
        }

        // The back, with its tab at the top left; the origin is the lower left.
        let back = CGMutablePath()
        back.move(to: CGPoint(x: 72, y: 200))
        back.addArc(tangent1End: CGPoint(x: 72, y: 880), tangent2End: CGPoint(x: 400, y: 880), radius: 56)
        back.addArc(tangent1End: CGPoint(x: 400, y: 880), tangent2End: CGPoint(x: 476, y: 790), radius: 36)
        back.addArc(tangent1End: CGPoint(x: 476, y: 790), tangent2End: CGPoint(x: 952, y: 790), radius: 36)
        back.addArc(tangent1End: CGPoint(x: 952, y: 790), tangent2End: CGPoint(x: 952, y: 200), radius: 56)
        back.addLine(to: CGPoint(x: 952, y: 200))
        back.closeSubpath()
        fill(back, from: colour(0.36, 0.05, 0.07), to: colour(0.22, 0.03, 0.04))

        let front = CGPath(
            roundedRect: CGRect(x: 72, y: 128, width: 880, height: 592), cornerWidth: 60, cornerHeight: 60,
            transform: nil)
        fill(front, from: colour(0.71, 0.09, 0.11), to: colour(0.45, 0.03, 0.06))

        // The flask: its body with the liquid in it, then the glass's outline and its rim.
        let glass = CGMutablePath()
        glass.move(to: CGPoint(x: 462, y: 620))
        glass.addLine(to: CGPoint(x: 462, y: 500))
        glass.addLine(to: CGPoint(x: 352, y: 300))
        glass.addArc(tangent1End: CGPoint(x: 310, y: 222), tangent2End: CGPoint(x: 512, y: 222), radius: 44)
        glass.addArc(tangent1End: CGPoint(x: 714, y: 222), tangent2End: CGPoint(x: 672, y: 300), radius: 44)
        glass.addLine(to: CGPoint(x: 562, y: 500))
        glass.addLine(to: CGPoint(x: 562, y: 620))
        let pale = colour(1, 0.88, 0.86)

        c.saveGState()
        c.addPath(glass)
        c.clip()
        let liquid = CGMutablePath()
        liquid.move(to: CGPoint(x: 280, y: 380))
        liquid.addCurve(
            to: CGPoint(x: 750, y: 410), control1: CGPoint(x: 430, y: 450), control2: CGPoint(x: 590, y: 340))
        liquid.addLine(to: CGPoint(x: 750, y: 200))
        liquid.addLine(to: CGPoint(x: 280, y: 200))
        liquid.closeSubpath()
        c.addPath(liquid)
        c.setFillColor(colour(1, 0.36, 0.3))
        c.fillPath()
        c.setFillColor(pale)
        c.fillEllipse(in: CGRect(x: 520, y: 300, width: 46, height: 46))
        c.fillEllipse(in: CGRect(x: 590, y: 352, width: 22, height: 22))
        c.restoreGState()

        c.setStrokeColor(pale)
        c.setLineWidth(30)
        c.setLineJoin(.round)
        c.setLineCap(.round)
        c.addPath(glass)
        c.strokePath()
        c.addPath(
            CGPath(
                roundedRect: CGRect(x: 424, y: 612, width: 176, height: 46), cornerWidth: 23, cornerHeight: 23,
                transform: nil))
        c.setFillColor(pale)
        c.fillPath()
        return c.makeImage()
    }
}

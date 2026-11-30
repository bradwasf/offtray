// Generates the app icon (an AppIcon.appiconset) from code.
//
//   swift apps/macos/Design/make-icon.swift apps/macos/App/Resources/Assets.xcassets/AppIcon.appiconset
//
// The mark is original work for this project, licensed under the repository
// license (Apache-2.0). It is deliberately not an envelope: a host node (the
// solid core) with a sync orbit (the faint ring and the bright arc), on the
// UI's dark background (#0B0C0E) in the accent colour (#8A9EFF).

import AppKit
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let accent = CGColor(srgbRed: 0x8A / 255.0, green: 0x9E / 255.0, blue: 0xFF / 255.0, alpha: 1)
let backgroundTop = CGColor(srgbRed: 0x17 / 255.0, green: 0x19 / 255.0, blue: 0x1F / 255.0, alpha: 1)
let backgroundBottom = CGColor(srgbRed: 0x0B / 255.0, green: 0x0C / 255.0, blue: 0x0E / 255.0, alpha: 1)

/// Draws the icon on a 1024-point canvas scaled to `pixels`.
func render(pixels: Int) -> CGImage {
    let space = CGColorSpace(name: CGColorSpace.sRGB)!
    let ctx = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0, space: space,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    let s = CGFloat(pixels) / 1024
    ctx.scaleBy(x: s, y: s)
    ctx.setShouldAntialias(true)
    ctx.interpolationQuality = .high

    // macOS icon grid: 824 x 824 body centred on the 1024 canvas.
    let body = CGRect(x: 100, y: 100, width: 824, height: 824)
    let shape = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)

    // Soft drop shadow, as system icons have.
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: CGColor(gray: 0, alpha: 0.45))
    ctx.addPath(shape)
    ctx.setFillColor(backgroundBottom)
    ctx.fillPath()
    ctx.restoreGState()

    // Body gradient.
    ctx.saveGState()
    ctx.addPath(shape)
    ctx.clip()
    let gradient = CGGradient(colorsSpace: space, colors: [backgroundTop, backgroundBottom] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(gradient, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])

    // Faint accent glow behind the core.
    let glow = CGGradient(
        colorsSpace: space, colors: [accent.copy(alpha: 0.20)!, accent.copy(alpha: 0)!] as CFArray, locations: [0, 1])!
    ctx.drawRadialGradient(glow, startCenter: CGPoint(x: 512, y: 512), startRadius: 0, endCenter: CGPoint(x: 512, y: 512), endRadius: 330, options: [])
    ctx.restoreGState()

    // Hairline inner edge.
    ctx.saveGState()
    ctx.addPath(CGPath(roundedRect: body.insetBy(dx: 1.5, dy: 1.5), cornerWidth: 183, cornerHeight: 183, transform: nil))
    ctx.setStrokeColor(CGColor(gray: 1, alpha: 0.07))
    ctx.setLineWidth(3)
    ctx.strokePath()
    ctx.restoreGState()

    let center = CGPoint(x: 512, y: 512)
    let radius: CGFloat = 250
    let stroke: CGFloat = 44

    // Orbit ring.
    ctx.setStrokeColor(accent.copy(alpha: 0.22)!)
    ctx.setLineWidth(stroke)
    ctx.addArc(center: center, radius: radius, startAngle: 0, endAngle: .pi * 2, clockwise: false)
    ctx.strokePath()

    // Bright sync arc, round caps (about 130 degrees, upper left to right).
    ctx.setStrokeColor(accent)
    ctx.setLineCap(.round)
    ctx.addArc(center: center, radius: radius, startAngle: .pi * 0.95, endAngle: .pi * 0.23, clockwise: true)
    ctx.strokePath()

    // Host core.
    ctx.setFillColor(accent)
    ctx.fillEllipse(in: CGRect(x: center.x - 92, y: center.y - 92, width: 184, height: 184))

    return ctx.makeImage()!
}

func writePNG(_ image: CGImage, to url: URL) throws {
    guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else {
        throw CocoaError(.fileWriteUnknown)
    }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { throw CocoaError(.fileWriteUnknown) }
}

let arguments = CommandLine.arguments
guard arguments.count == 2 else {
    print("usage: swift make-icon.swift <AppIcon.appiconset directory>")
    exit(64)
}
let out = URL(fileURLWithPath: arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

var images: [[String: String]] = []
for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let pixels = points * scale
        let name = "icon_\(points)x\(points)\(scale == 2 ? "@2x" : "").png"
        try writePNG(render(pixels: pixels), to: out.appendingPathComponent(name))
        images.append(["idiom": "mac", "size": "\(points)x\(points)", "scale": "\(scale)x", "filename": name])
    }
}
let contents: [String: Any] = ["images": images, "info": ["author": "make-icon.swift", "version": 1]]
let json = try JSONSerialization.data(withJSONObject: contents, options: [.prettyPrinted, .sortedKeys])
try json.write(to: out.appendingPathComponent("Contents.json"))
print("wrote \(images.count) icon images to \(out.lastPathComponent)")

// Draws the menu-bar (tray) template icon: the app icon's mark (host core,
// faint orbit ring, sync arc) as a monochrome template image, 18 pt at 1x
// and 2x. macOS tints template images for light and dark menu bars.
//
//   swift apps/desktop/design/make-tray-icon.swift apps/desktop/src-tauri/icons
//
// Original work for this project (Apache-2.0), derived from the icon script
// of the former Swift shell (removed; see git history).

import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

func render(pixels: Int, stopped: Bool) -> CGImage {
    let space = CGColorSpace(name: CGColorSpace.sRGB)!
    let ctx = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0, space: space,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    let s = CGFloat(pixels) / 18
    ctx.scaleBy(x: s, y: s)
    let center = CGPoint(x: 9, y: 9)
    let radius: CGFloat = 6.4
    ctx.setStrokeColor(CGColor(gray: 0, alpha: stopped ? 0.35 : 0.4))
    ctx.setLineWidth(1.6)
    ctx.addArc(center: center, radius: radius, startAngle: 0, endAngle: .pi * 2, clockwise: false)
    ctx.strokePath()
    if !stopped {
        ctx.setStrokeColor(CGColor(gray: 0, alpha: 1))
        ctx.setLineCap(.round)
        ctx.addArc(center: center, radius: radius, startAngle: .pi * 0.95, endAngle: .pi * 0.23, clockwise: true)
        ctx.strokePath()
    }
    ctx.setFillColor(CGColor(gray: 0, alpha: stopped ? 0.55 : 1))
    ctx.fillEllipse(in: CGRect(x: center.x - 2.6, y: center.y - 2.6, width: 5.2, height: 5.2))
    return ctx.makeImage()!
}

func writePNG(_ image: CGImage, to url: URL) throws {
    guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else {
        throw CocoaError(.fileWriteUnknown)
    }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { throw CocoaError(.fileWriteUnknown) }
}

let args = CommandLine.arguments
guard args.count == 2 else {
    print("usage: swift make-tray-icon.swift <icons directory>")
    exit(64)
}
let out = URL(fileURLWithPath: args[1], isDirectory: true)
// 36 px images, shown at 18 pt on Retina menu bars.
try writePNG(render(pixels: 36, stopped: false), to: out.appendingPathComponent("tray-template.png"))
try writePNG(render(pixels: 36, stopped: true), to: out.appendingPathComponent("tray-template-stopped.png"))
print("wrote tray icons to \(out.path)")
